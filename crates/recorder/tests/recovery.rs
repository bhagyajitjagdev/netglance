//! The real binary, on a made-up `/proc` and `/sys` and a scratch history:
//! killed with SIGKILL half-way and started again, it ends with every byte
//! counted once; a second copy refuses to run; a first run creates its
//! data folder, readable only by the user. Task 2.3.

// A test crate: its helpers fail loudly, as the tests themselves do.
#![allow(clippy::expect_used)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use common::{Scratch, command, start, totals};
use netglance_core::counters::Counters;

#[test]
fn killed_and_started_again_it_counts_every_byte_once() {
    let s = Scratch::new("recovery");
    let mut c = Counters {
        rx: 7_000_000,
        tx: 300_000,
    };
    s.counters(c);
    let mut bump = |times: u32| {
        for _ in 0..times {
            c.rx += 10_000;
            c.tx += 1_000;
            s.counters(c);
            std::thread::sleep(Duration::from_millis(100));
        }
    };

    let first = start(command(&s, None));
    let mode = std::fs::metadata(s.data())
        .expect("data folder")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700, "the data folder is private");
    bump(15);
    drop(first); // SIGKILL: no last commit
    bump(10);

    let second = start(command(&s, None));
    // A second copy while it runs: refused at once, with the holder named.
    let pid = second.child.id();
    let copy = command(&s, None).output().expect("second copy");
    assert_eq!(copy.status.code(), Some(3));
    let message = String::from_utf8_lossy(&copy.stderr);
    assert!(
        message.contains(&format!("already running (process {pid})")),
        "{message}"
    );
    bump(15);

    let (exit, said) = second.stop();
    assert!(exit.success(), "{exit:?}");
    assert!(
        said.iter()
            .any(|l| l.contains("stopped; everything counted is saved")),
        "{said:?}"
    );
    assert_eq!(
        totals(&s.history()),
        Counters {
            rx: 400_000,
            tx: 40_000
        },
        "40 steps of 10 kB in and 1 kB out"
    );
}
