//! `netglance-recorder`: samples the network counters, records usage and
//! serves both over D-Bus.
//!
//! Commands for checking it by hand (they open no database and no bus):
//! `--print-interfaces` lists what it finds, and `--sample N` takes N
//! one-second samples and prints each as a JSON line.

mod sources;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use netglance_core::engine::{Engine, Event};
use netglance_core::interfaces::Role;
use netglance_core::json::{number, optional, quote};
use netglance_core::scope::{self, Membership, Scope};
use netglance_core::units::{AutoUnit, Family};

use sources::{Known, Sources};

fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let args: Vec<&str> = args.iter().map(|a| a.to_str().unwrap_or("")).collect();
    match args.as_slice() {
        ["--version"] => {
            println!("{}", netglance_core::version_line("netglance-recorder"));
            ExitCode::SUCCESS
        }
        ["--print-interfaces"] => print_interfaces(),
        ["--sample", n] => match n.parse::<u32>() {
            Ok(n) if (1..=86_400).contains(&n) => sample(n),
            _ => usage("--sample takes a number of seconds from 1 to 86400"),
        },
        _ => usage("unknown command"),
    }
}

fn usage(problem: &str) -> ExitCode {
    eprintln!(
        "netglance-recorder: {problem}\n\
         usage: netglance-recorder [--version | --print-interfaces | --sample SECONDS]"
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
    let root = sources::root();
    let sources = match Sources::open(&root) {
        Ok(s) => s,
        Err(e) => return fail("cannot read the network counters", &e),
    };
    // The user's switches arrive with the settings (task 2.6).
    let membership = Membership::default();
    let rows: Vec<String> = sources
        .known()
        .map(|k| format!("  {}", interface_json(k, &membership)))
        .collect();
    println!("[\n{}\n]", rows.join(",\n"));
    ExitCode::SUCCESS
}

fn all_of(sources: &Sources, membership: &Membership) -> BTreeSet<String> {
    membership.all_of(sources.known().map(|k| &k.iface))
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

/// Takes `n` one-second samples after a first reading and prints one JSON
/// line for each: the speed of "All", and the bytes of each interface.
fn sample(n: u32) -> ExitCode {
    let root = sources::root();
    let boot_id = match sources::boot_id(&root) {
        Ok(id) => id,
        Err(e) => return fail("cannot read the boot ID", &e),
    };
    let mut sources = match Sources::open(&root) {
        Ok(s) => s,
        Err(e) => return fail("cannot read the network counters", &e),
    };
    let membership = Membership::default();
    // Nothing saved, and the first reading is only a starting point.
    let mut engine = Engine::new(boot_id, Vec::new(), true);
    let (mut rx_unit, mut tx_unit) = (AutoUnit::new(), AutoUnit::new());
    let family = Family::Bytes;

    let start = Instant::now();
    let mut all = BTreeSet::new();
    for k in 0..=n {
        let deadline = start + Duration::from_secs(u64::from(k));
        if let Some(wait) = deadline.checked_duration_since(Instant::now()) {
            std::thread::sleep(wait);
        }
        let sample = match sources.sample() {
            Ok(s) => s,
            Err(e) => return fail("cannot read the network counters", &e),
        };
        if sample.refreshed {
            all = all_of(&sources, &membership);
        }
        let step = engine.step(sample.clock, &sample.readings);
        if k == 0 {
            continue;
        }
        let elapsed = step.elapsed.unwrap_or(0.0);
        let speed = scope::speed(&step, &Scope::All, &all);
        let speed_json = match speed {
            Some(s) => {
                let (rxn, rxu) = rx_unit.format(s.rx, family, elapsed);
                let (txn, txu) = tx_unit.format(s.tx, family, elapsed);
                format!(
                    "{{\"rx_bps\": {}, \"tx_bps\": {}, \"rx\": {}, \"tx\": {}}}",
                    number(s.rx.round()),
                    number(s.tx.round()),
                    quote(&format!("{rxn} {rxu}")),
                    quote(&format!("{txn} {txu}")),
                )
            }
            None => "null".to_owned(),
        };
        let ifaces: Vec<String> = step
            .changes
            .iter()
            .map(|c| {
                format!(
                    "{}: {{\"rx\": {}, \"tx\": {}, \"in_all\": {}}}",
                    quote(&c.name),
                    c.bytes.rx,
                    c.bytes.tx,
                    all.contains(&c.name)
                )
            })
            .collect();
        let events: Vec<String> = step.events.iter().map(event_json).collect();
        println!(
            "{{\"sample\": {k}, \"elapsed\": {}, \"suspended\": {}, \"all\": {speed_json}, \
             \"ifaces\": {{{}}}, \"events\": [{}]}}",
            optional(step.elapsed.map(|e| (e * 1e6).round() / 1e6)),
            step.suspended,
            ifaces.join(", "),
            events.join(", "),
        );
    }
    ExitCode::SUCCESS
}
