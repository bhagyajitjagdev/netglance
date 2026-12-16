//! `netglance-recorder`: samples the network counters, records usage and
//! serves both over D-Bus.
//!
//! Commands for checking it by hand (they open no database and no bus):
//! `--print-interfaces` lists what it finds, and `--sample N` takes N
//! samples and prints each as a JSON line. Both honour the test hooks
//! `NETGLANCE_FAKE_ROOT` and `NETGLANCE_TRACE`.

use std::ffi::OsString;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use gio::glib;
use jiff::tz::TimeZone;
use netglance_core::contract;
use netglance_core::engine::{Engine, Event};
use netglance_core::interfaces::Role;
use netglance_core::json::{number, optional, quote};
use netglance_core::scope::Membership;
use netglance_core::store::Store;
use zbus::object_server::SignalEmitter;

use netglance_recorder::bus::{self, History, Panel};
use netglance_recorder::live::{Live, Outcome};
use netglance_recorder::log;
use netglance_recorder::saving::{self, Lock, LockError};
use netglance_recorder::service::Service;
use netglance_recorder::sources::{self, Known};

/// Linux signal numbers.
const SIGINT: i32 = 2;
const SIGTERM: i32 = 15;

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let args: Vec<&str> = args.iter().map(|a| a.to_str().unwrap_or("")).collect();
    match args.as_slice() {
        [] => run(),
        ["--version"] => {
            println!("{}", netglance_core::version_line("netglance-recorder"));
            ExitCode::SUCCESS
        }
        ["--print-interfaces"] => print_interfaces(),
        ["--sample", n] => match n.parse::<u32>() {
            Ok(n) if (1..=86_400).contains(&n) => sample(n),
            _ => usage("--sample takes a number of samples from 1 to 86400"),
        },
        _ => usage("unknown command"),
    }
}

fn usage(problem: &str) -> ExitCode {
    eprintln!(
        "netglance-recorder: {problem}\n\
         usage: netglance-recorder [--version | --print-interfaces | --sample N]"
    );
    ExitCode::from(2)
}

fn fail(what: &str, err: &dyn std::fmt::Display) -> ExitCode {
    eprintln!("netglance-recorder: {what}: {err}");
    ExitCode::FAILURE
}

fn role_key(role: Role) -> &'static str {
    match role {
        Role::Counted => "counted",
        Role::Separate => "separate",
        Role::Ignored => "ignored",
    }
}

fn interface_json(known: &Known, membership: &Membership) -> String {
    let i = &known.iface;
    format!(
        "{{\"name\": {}, \"label\": {}, \"kind\": {}, \"physical\": {}, \"usb\": {}, \"ifindex\": {}, \
         \"link_bytes_per_sec\": {}, \"role\": {}, \"in_all\": {}}}",
        quote(&i.name),
        quote(i.label()),
        quote(i.kind.key()),
        i.physical,
        i.usb,
        optional(i.ifindex),
        optional(known.link_bytes_per_sec),
        quote(role_key(i.role())),
        membership.in_all(i),
    )
}

fn print_interfaces() -> ExitCode {
    let source = match sources::open() {
        Ok(s) => s,
        Err(e) => return fail("cannot read the network counters", &e),
    };
    // The user's switches arrive with the settings (task 2.6).
    let membership = Membership::default();
    let rows: Vec<String> = source
        .known()
        .into_iter()
        .map(|k| format!("  {}", interface_json(k, &membership)))
        .collect();
    println!("[\n{}\n]", rows.join(",\n"));
    ExitCode::SUCCESS
}

fn event_json(event: &Event) -> String {
    let (kind, name) = match event {
        Event::Reset { name } => ("reset", name),
        Event::Wrapped { name } => ("wrapped", name),
        Event::Recreated { name } => ("recreated", name),
        Event::Dropped { name, .. } => ("dropped", name),
        Event::Gap { name, .. } => ("gap", name),
        Event::SinceBoot { name, .. } => ("since-boot", name),
    };
    format!("{{\"kind\": {}, \"iface\": {}}}", quote(kind), quote(name))
}

fn outcome_json(k: u32, outcome: &Outcome, live: &Live) -> String {
    let bar = match &outcome.bar {
        Some(b) => format!(
            "{{\"rx_bps\": {}, \"tx_bps\": {}, \"rx\": {}, \"tx\": {}}}",
            b.rx_bps,
            b.tx_bps,
            quote(format!("{} {}", b.rx_number, b.rx_unit).trim()),
            quote(format!("{} {}", b.tx_number, b.tx_unit).trim()),
        ),
        None => "null".to_owned(),
    };
    let ifaces: Vec<String> = outcome
        .step
        .changes
        .iter()
        .map(|c| {
            format!(
                "{}: {{\"rx\": {}, \"tx\": {}, \"in_all\": {}}}",
                quote(&c.name),
                c.bytes.rx,
                c.bytes.tx,
                live.all().contains(&c.name)
            )
        })
        .collect();
    let events: Vec<String> = outcome.step.events.iter().map(event_json).collect();
    format!(
        "{{\"sample\": {k}, \"elapsed\": {}, \"suspended\": {}, \"all\": {bar}, \
         \"ifaces\": {{{}}}, \"events\": [{}]}}",
        optional(
            outcome
                .step
                .elapsed
                .map(|e| number((e * 1e6).round() / 1e6))
        ),
        outcome.step.suspended,
        ifaces.join(", "),
        events.join(", "),
    )
}

/// Takes a first reading, then `n` samples one second apart (or as fast as
/// a trace gives them), and prints one JSON line for each: what the bar
/// would show for "All", and the bytes of each interface.
fn sample(n: u32) -> ExitCode {
    let mut source = match sources::open() {
        Ok(s) => s,
        Err(e) => return fail("cannot read the network counters", &e),
    };
    // Nothing saved, and the first reading is only a starting point.
    let engine = Engine::new(source.boot_id(), Vec::new(), true);
    let mut live = Live::new(engine, TimeZone::system());
    let start = Instant::now();
    for k in 0..=n {
        if source.paced() {
            let deadline = start + Duration::from_secs(u64::from(k));
            if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
        let sample = match source.sample() {
            Ok(s) => s,
            Err(e) => return fail("cannot read the network counters", &e),
        };
        let outcome = live.step(&sample, &source.known());
        if k > 0 {
            println!("{}", outcome_json(k, &outcome, &live));
        }
    }
    ExitCode::SUCCESS
}

/// The recorder proper: takes the lock, opens the history, serves the bus,
/// then samples on a timer, sends a Tick and commits every interval until
/// SIGTERM or SIGINT, when it commits once more.
fn run() -> ExitCode {
    let Some(data) = saving::data_dir() else {
        return fail(
            "cannot find the data folder",
            &"neither HOME nor XDG_DATA_HOME is set",
        );
    };
    let _lock = match Lock::take(&saving::lock_path(&data)) {
        Ok(lock) => lock,
        Err(e @ LockError::Held(_)) => {
            log::warning(&format!("{e}; this copy exits"));
            return ExitCode::from(saving::ALREADY_RUNNING);
        }
        Err(LockError::Io(e)) => return fail("cannot take the lock", &e),
    };
    if let Err(e) = saving::make_private_dir(&data) {
        return fail(&format!("cannot create {}", data.display()), &e);
    }
    let path = data.join(saving::HISTORY_FILE);
    let store = match Store::open(&path) {
        Ok(store) => store,
        Err(e) => return fail(&format!("cannot open {}", path.display()), &e),
    };
    let source = match sources::open() {
        Ok(s) => s,
        Err(e) => return fail("cannot read the network counters", &e),
    };
    let mut service = match Service::start(source, store, TimeZone::system()) {
        Ok(service) => service,
        Err(e) => return fail(&format!("cannot read {}", path.display()), &e),
    };
    service.set_backup_dir(data.join("backup"));
    let shared = bus::shared(service);
    let context = glib::MainContext::default();
    // The bus name is requested without queueing: if another recorder has
    // it, this copy is the second one.
    let conn = context.block_on(async {
        zbus::connection::Builder::session()?
            .name(contract::BUS_NAME)?
            .serve_at(
                contract::object_path(),
                Panel {
                    shared: shared.clone(),
                },
            )?
            .serve_at(
                contract::object_path(),
                History {
                    shared: shared.clone(),
                },
            )?
            .build()
            .await
    });
    let conn = match conn {
        Ok(conn) => Some(conn),
        Err(zbus::Error::NameTaken) => {
            log::warning(&format!(
                "another recorder already owns {}; this copy exits",
                contract::BUS_NAME
            ));
            return ExitCode::from(saving::ALREADY_RUNNING);
        }
        Err(e) => {
            log::error(&format!(
                "cannot serve on the session bus, recording without it: {e}"
            ));
            None
        }
    };
    let emitter = conn.as_ref().and_then(|c| {
        SignalEmitter::new(c, contract::object_path())
            .ok()
            .map(SignalEmitter::into_owned)
    });
    if let Some(conn) = &conn {
        glib::spawn_future_local(bus::forget_vanished(conn.clone(), shared.clone()));
    }

    let recorded = bus::lock(&shared)
        .service
        .source()
        .known()
        .iter()
        .filter(|k| k.iface.role() != Role::Ignored)
        .count();
    log::info(&format!(
        "started {}: {recorded} interfaces recorded, history in {}",
        netglance_core::VERSION,
        path.display()
    ));
    let main_loop = glib::MainLoop::new(Some(&context), false);
    // GLib sets each next wake-up from the moment the last one ran, so a
    // late tick is followed by a full interval, never by a burst to catch up;
    // the engine measures the time that really passed.
    let interval = Duration::from_millis(1000);
    let _timer = glib::timeout_add_local(interval, {
        let shared = shared.clone();
        let conn = conn.clone();
        let mut health = bus::lock(&shared).service.health();
        move || {
            let (bar, refreshed, changed_day, now) = {
                let mut state = bus::lock(&shared);
                let outcome = state.service.wake();
                let refreshed = outcome.as_ref().is_some_and(|o| o.refreshed);
                let bar = outcome.and_then(|o| o.bar);
                (
                    bar,
                    refreshed,
                    state.service.take_changed_day(),
                    state.service.health(),
                )
            };
            let health_changed = std::mem::replace(&mut health, now) != now;
            if let Some(conn) = &conn
                && (changed_day.is_some() || health_changed || refreshed)
            {
                glib::spawn_future_local(bus::announce(
                    conn.clone(),
                    changed_day,
                    health_changed,
                    refreshed,
                ));
            }
            if let (Some(bar), Some(emitter)) = (bar, emitter.clone()) {
                glib::spawn_future_local(async move {
                    let sent = Panel::tick(
                        &emitter,
                        bar.rx_bps,
                        bar.tx_bps,
                        &bar.rx_number,
                        &bar.rx_unit,
                        &bar.tx_number,
                        &bar.tx_unit,
                    )
                    .await;
                    if let Err(e) = sent {
                        log::warning(&format!("cannot send a Tick: {e}"));
                    }
                });
            }
            glib::ControlFlow::Continue
        }
    });
    for signal in [SIGTERM, SIGINT] {
        let main_loop = main_loop.clone();
        glib_unix::unix_signal_add_local(signal, move || {
            main_loop.quit();
            glib::ControlFlow::Break
        });
    }
    main_loop.run();

    // A last sample, so the bytes since the last tick are saved too.
    let mut state = bus::lock(&shared);
    state.service.wake();
    let saved = state.service.commit();
    log::info(if saved {
        "stopped; everything counted is saved"
    } else {
        "stopped; the last bytes could not be saved"
    });
    ExitCode::SUCCESS
}
