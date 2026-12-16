//! A history that cannot be used: a data folder that cannot be written, and
//! a file cut short. The recorder stays up, the speeds keep coming, every
//! query still answers from memory, `Health` says what is wrong, and a
//! damaged file is left exactly as it was. Task 2.12.

// A test crate: its helpers fail loudly, as the tests themselves do.
#![allow(clippy::expect_used)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use common::{PrivateBus, Scratch, call, command, connect, property, signals, start, within};
use futures_util::StreamExt;
use gio::glib;
use netglance_core::contract::{HISTORY, PANEL};
use netglance_core::counters::Counters;

/// Runs the recorder on a history that cannot be used and checks it keeps
/// working; returns the health it reported.
fn still_working(s: &Scratch) -> String {
    let bus = PrivateBus::start(s);
    let running = start(command(s, Some(&bus)));
    let health = glib::MainContext::new().block_on(async {
        let conn = connect(&bus).await;
        let mut ticks = signals(&conn, PANEL, "Tick").await;
        call::<()>(&conn, PANEL, "Attach", &())
            .await
            .expect("Attach");
        s.counters(Counters {
            rx: 1_200_000,
            tx: 30_000,
        });
        glib::timeout_future(Duration::from_millis(1500)).await;
        // Speeds keep coming.
        within(5, "a Tick", ticks.next())
            .await
            .expect("stream")
            .expect("message");
        // Queries answer from memory.
        let today: Vec<(String, u64, u64)> = call(&conn, HISTORY, "GetDaily", &("all", 1u32))
            .await
            .expect("GetDaily");
        assert_eq!((today[0].1, today[0].2), (200_000, 20_000));
        String::try_from(property(&conn, HISTORY, "Health").await).expect("s")
    });
    let (exit, said) = running.stop();
    assert!(exit.success(), "{said:?}");
    assert!(said.iter().any(|l| l.contains("stopped")), "{said:?}");
    health
}

#[test]
fn an_unwritable_folder_reads_as_read_only() {
    let s = Scratch::new("health-ro");
    s.counters(Counters {
        rx: 1_000_000,
        tx: 10_000,
    });
    std::fs::create_dir_all(s.data()).expect("data");
    std::fs::set_permissions(s.data(), std::fs::Permissions::from_mode(0o500)).expect("chmod");
    // As root (a CI container) the folder can still be written: nothing to test.
    if std::fs::write(s.data().join("probe"), b"").is_ok() {
        eprintln!("skipped: this user can write into a read-only folder (root)");
        std::fs::set_permissions(s.data(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
        return;
    }
    let health = still_working(&s);
    std::fs::set_permissions(s.data(), std::fs::Permissions::from_mode(0o700)).expect("chmod");
    assert_eq!(health, "read-only");
    assert!(!s.history().exists());
}

#[test]
fn a_file_cut_short_reads_as_damaged_and_is_left_alone() {
    let s = Scratch::new("health-cut");
    s.counters(Counters {
        rx: 1_000_000,
        tx: 10_000,
    });
    std::fs::create_dir_all(s.data()).expect("data");
    let damaged = b"SQLite format 3\0 and nothing after".to_vec();
    std::fs::write(s.history(), &damaged).expect("write");
    let health = still_working(&s);
    assert_eq!(health, "damaged");
    assert_eq!(
        std::fs::read(s.history()).expect("read"),
        damaged,
        "untouched"
    );
}
