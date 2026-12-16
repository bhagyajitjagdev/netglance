//! Throwaway proof for task 0.7, deleted when Phase 0 ends.
//!
//! Holds in one process the four things the recorder needs: a GLib main
//! loop, a zbus 5 service that sends a dummy `Tick` once a second, a
//! settings change listener, and a logind sleep delay inhibitor. Ends on
//! SIGTERM or SIGINT after releasing the inhibitor.
//!
//! Prints one line per event, each with a wall-clock time in milliseconds,
//! so a script can measure how quickly each event arrived.
//!
//! For the extension proofs (tasks 0.8 to 0.10) it also feeds a top bar:
//! `--sequence si|iec|bit` replays the mockup's width test in one unit
//! family instead of sending a constant, and `--interval-ms N` changes the
//! tick interval. The properties `NumberSamples` and `UnitSamples` tell the
//! extension which strings its slots must fit, so it needs no unit logic.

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

struct Panel {
    units: [&'static str; 3],
}

#[zbus::interface(name = "io.github.bhagyajitjagdev.Netglance.Panel1")]
impl Panel {
    #[zbus(property)]
    fn api_version(&self) -> u32 {
        1
    }

    /// The widest numbers the text can hold (three significant digits).
    #[zbus(property)]
    fn number_samples(&self) -> Vec<String> {
        ["8.88", "88.8", "888"].map(String::from).to_vec()
    }

    /// Every rate unit of the current family.
    #[zbus(property)]
    fn unit_samples(&self) -> Vec<String> {
        self.units.map(String::from).to_vec()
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

/// The mockup's width test: every digit and unit edge, as (download, upload).
const STEPS: [(&str, u8, &str, u8); 11] = [
    ("0.00", 0, "0.00", 0),
    ("9.99", 0, "9.99", 0),
    ("10.0", 0, "10.0", 0),
    ("99.9", 0, "99.9", 0),
    ("100", 0, "100", 0),
    ("999", 0, "999", 0),
    ("1.00", 1, "1.00", 1),
    ("9.99", 1, "12.3", 1),
    ("99.9", 1, "123", 1),
    ("999", 1, "999", 1),
    ("1.00", 2, "1.00", 2),
];

fn family_units(family: &str) -> Option<[&'static str; 3]> {
    match family {
        "si" => Some(["kB/s", "MB/s", "GB/s"]),
        "iec" => Some(["KiB/s", "MiB/s", "GiB/s"]),
        "bit" => Some(["kbit/s", "Mbit/s", "Gbit/s"]),
        _ => None,
    }
}

struct Options {
    sequence: Option<[&'static str; 3]>,
    interval: Duration,
}

fn options() -> Result<Options, String> {
    let mut options = Options {
        sequence: None,
        interval: Duration::from_secs(1),
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = args.next().ok_or(format!("{arg} needs a value"))?;
        match arg.as_str() {
            "--sequence" => {
                options.sequence =
                    Some(family_units(&value).ok_or(format!("unknown family {value}"))?);
            }
            "--interval-ms" => {
                let ms: u64 = value.parse().map_err(|_| format!("bad interval {value}"))?;
                options.interval = Duration::from_millis(ms.max(50));
            }
            _ => return Err(format!("unknown option {arg}")),
        }
    }
    Ok(options)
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
    let options = match options() {
        Ok(options) => options,
        Err(err) => {
            eprintln!("spike: {err}");
            return glib::ExitCode::from(2);
        }
    };
    let units = options.sequence.unwrap_or(["kB/s", "MB/s", "GB/s"]);
    let sequence = options.sequence.is_some();
    let context = glib::MainContext::default();
    let main_loop = glib::MainLoop::new(Some(&context), false);

    // 1. The service, on the session bus.
    let session = context.block_on(async {
        zbus::connection::Builder::session()?
            .name(BUS_NAME)?
            .serve_at(PATH, Panel { units })?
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

    // A Tick every interval, sent from the GLib main loop. Three failed
    // sends in a row mean the bus is gone (a test's private bus was shut
    // down), so the process ends instead of lingering.
    let sent = Rc::new(Cell::new(0u64));
    let failures = Rc::new(Cell::new(0u32));
    let _tick = glib::timeout_add_local(options.interval, {
        let sent = sent.clone();
        let failures = failures.clone();
        let main_loop = main_loop.clone();
        move || {
            if failures.get() >= 3 {
                eprintln!("spike: the bus is gone; stopping");
                main_loop.quit();
                return glib::ControlFlow::Break;
            }
            let failures = failures.clone();
            let emitter = emitter.clone();
            let sent = sent.clone();
            let (rx, tx) = if sequence {
                let (dn, du, un, uu) = STEPS[(sent.get() as usize) % STEPS.len()];
                (
                    format!("{dn} {}", units[du as usize]),
                    format!("{un} {}", units[uu as usize]),
                )
            } else {
                ("12.3 MB/s".to_owned(), "456 kB/s".to_owned())
            };
            glib::spawn_future_local(async move {
                match Panel::tick(&emitter, 12_300_000, 456_000, &rx, &tx).await {
                    Ok(()) => {
                        sent.set(sent.get() + 1);
                        failures.set(0);
                    }
                    Err(err) => {
                        failures.set(failures.get() + 1);
                        eprintln!("spike: Tick failed: {err}");
                    }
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
