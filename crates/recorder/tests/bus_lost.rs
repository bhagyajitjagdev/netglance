//! The session bus stops under the recorder, as GNOME stops it at every
//! logout: the recorder saves and exits cleanly, so systemd (`Restart=always`)
//! starts a fresh copy on the new bus. Task 2.10.

// A test crate: its helpers fail loudly, as the tests themselves do.
#![allow(clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::{PrivateBus, Scratch, command, start, totals};
use netglance_core::counters::Counters;

#[test]
fn it_saves_and_exits_when_the_bus_goes() {
    let s = Scratch::new("bus-lost");
    s.counters(Counters { rx: 1_000, tx: 100 });
    let bus = PrivateBus::start(&s);
    let mut running = start(command(&s, Some(&bus)));
    s.counters(Counters {
        rx: 51_000,
        tx: 600,
    });
    std::thread::sleep(Duration::from_millis(200));

    let stopped = Instant::now();
    drop(bus);
    let deadline = Instant::now() + Duration::from_secs(5);
    let exit = loop {
        if let Some(exit) = running.child.try_wait().expect("wait") {
            break exit;
        }
        assert!(
            Instant::now() < deadline,
            "still running after the bus went away"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    eprintln!("exited {:?} after the bus stopped", stopped.elapsed());
    assert!(exit.success(), "{exit:?}");
    let said = running.said();
    assert!(
        said.iter().any(|l| l.contains("session bus went away")),
        "{said:?}"
    );
    assert_eq!(
        totals(&s.history()),
        Counters {
            rx: 50_000,
            tx: 500
        },
        "saved first"
    );
}
