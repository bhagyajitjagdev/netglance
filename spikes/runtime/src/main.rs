//! Throwaway proof for task 0.7, deleted when Phase 0 ends.
//!
//! Holds in one process the four things the recorder needs: a GLib main
//! loop, a zbus 5 service that sends a dummy `Tick` once a second, a
//! settings change listener, and a logind sleep delay inhibitor. Ends on
//! SIGTERM or SIGINT after releasing the inhibitor.
//!
//! Prints one line per event, each with a wall-clock time in milliseconds,
//! so a script can measure how quickly each event arrived.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use gio::glib;
use gio::prelude::*;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::OwnedFd;

const BUS_NAME: &str = "io.github.bhagyajitjagdev.Netglance.Devel.Spike";
const PATH: &str = "/io/github/bhagyajitjagdev/Netglance/Devel/Spike";
const SCHEMA: &str = "io.github.bhagyajitjagdev.Netglance.Devel";
// Linux signal numbers.
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

struct Panel;

#[zbus::interface(name = "io.github.bhagyajitjagdev.Netglance.Panel1")]
impl Panel {
    #[zbus(property)]
    fn api_version(&self) -> u32 {
        1
    }

    #[zbus(signal)]
    async fn tick(
        emitter: &SignalEmitter<'_>,
        rx_bps: u64,
        tx_bps: u64,
        rx_text: &str,
        tx_text: &str,
    ) -> zbus::Result<()>;
}

fn now_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

type Inhibitor = Rc<RefCell<Option<OwnedFd>>>;

/// Takes a delay inhibitor: logind then waits (at most InhibitDelayMaxSec)
/// for the descriptor to be closed before the machine sleeps or shuts down.
async fn take_inhibitor(system: &zbus::Connection) -> zbus::Result<OwnedFd> {
    let reply = system
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "Inhibit",
            &(
                "sleep:shutdown",
                "Netglance (proof)",
                "Save network usage before sleep",
                "delay",
            ),
        )
        .await?;
    reply.body().deserialize::<OwnedFd>()
}

/// Releases the inhibitor before sleep and takes it again after resume.
async fn watch_sleep(system: zbus::Connection, inhibitor: Inhibitor) {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender("org.freedesktop.login1")
        .and_then(|b| b.interface("org.freedesktop.login1.Manager"))
        .and_then(|b| b.member("PrepareForSleep"))
        .map(|b| b.build());
    let rule = match rule {
        Ok(rule) => rule,
        Err(err) => return eprintln!("spike: bad match rule: {err}"),
    };
    let mut stream = match zbus::MessageStream::for_match_rule(rule, &system, None).await {
        Ok(stream) => stream,
        Err(err) => return eprintln!("spike: cannot watch PrepareForSleep: {err}"),
    };
    while let Some(message) = stream.next().await {
        let Ok(message) = message else { continue };
        let Ok(going_to_sleep) = message.body().deserialize::<bool>() else {
            continue;
        };
        if going_to_sleep {
            inhibitor.borrow_mut().take();
            println!("spike: before sleep, flushed and released at {}", now_ms());
        } else {
            match take_inhibitor(&system).await {
                Ok(fd) => *inhibitor.borrow_mut() = Some(fd),
                Err(err) => eprintln!("spike: cannot take the inhibitor again: {err}"),
            }
            println!("spike: resumed at {}", now_ms());
        }
    }
}

fn main() -> glib::ExitCode {
    let context = glib::MainContext::default();
    let main_loop = glib::MainLoop::new(Some(&context), false);

    // 1. The service, on the session bus.
    let session = context.block_on(async {
        zbus::connection::Builder::session()?
            .name(BUS_NAME)?
            .serve_at(PATH, Panel)?
            .build()
            .await
    });
    let session = match session {
        Ok(session) => session,
        Err(err) => {
            eprintln!("spike: cannot serve on the session bus: {err}");
            return glib::ExitCode::FAILURE;
        }
    };
    let emitter = match SignalEmitter::new(&session, PATH) {
        Ok(emitter) => emitter,
        Err(err) => {
            eprintln!("spike: bad object path: {err}");
            return glib::ExitCode::FAILURE;
        }
    };
    println!("spike: owns {BUS_NAME} at {}", now_ms());

    // A Tick every second, sent from the GLib main loop.
    let sent = Rc::new(Cell::new(0u64));
    let _tick = glib::timeout_add_local(Duration::from_secs(1), {
        let sent = sent.clone();
        move || {
            let emitter = emitter.clone();
            let sent = sent.clone();
            glib::spawn_future_local(async move {
                match Panel::tick(&emitter, 12_300_000, 456_000, "12.3 MB/s", "456 kB/s").await {
                    Ok(()) => sent.set(sent.get() + 1),
                    Err(err) => eprintln!("spike: Tick failed: {err}"),
                }
            });
            glib::ControlFlow::Continue
        }
    });

    // 2. Settings, read and watched on the main loop.
    let settings = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(SCHEMA, true))
        .map(|schema| gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None));
    match &settings {
        Some(settings) => {
            settings.connect_changed(None, |settings, key| {
                println!(
                    "spike: setting {key} = {} at {}",
                    settings.value(key),
                    now_ms()
                );
            });
        }
        None => eprintln!("spike: schema {SCHEMA} is not installed; run make dev-install"),
    }

    // 3. The sleep inhibitor, on the system bus.
    let inhibitor: Inhibitor = Rc::new(RefCell::new(None));
    match context.block_on(zbus::Connection::system()) {
        Ok(system) => {
            match context.block_on(take_inhibitor(&system)) {
                Ok(fd) => {
                    *inhibitor.borrow_mut() = Some(fd);
                    println!("spike: holds a sleep delay inhibitor at {}", now_ms());
                }
                Err(err) => eprintln!("spike: cannot take a sleep inhibitor: {err}"),
            }
            glib::spawn_future_local(watch_sleep(system, inhibitor.clone()));
        }
        Err(err) => eprintln!("spike: no system bus: {err}"),
    }

    // 4. A clean stop.
    for (signum, name) in [(SIGTERM, "SIGTERM"), (SIGINT, "SIGINT")] {
        let main_loop = main_loop.clone();
        let inhibitor = inhibitor.clone();
        let sent = sent.clone();
        glib_unix::unix_signal_add_local_once(signum, move || {
            inhibitor.borrow_mut().take();
            println!(
                "spike: {name} at {}, released the inhibitor after {} ticks",
                now_ms(),
                sent.get()
            );
            main_loop.quit();
        });
    }

    main_loop.run();
    drop(settings);
    glib::ExitCode::SUCCESS
}
