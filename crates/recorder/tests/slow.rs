//! With nothing attached the recorder samples every 5 seconds, and at the
//! set interval while a client is attached; a client that vanishes without
//! detaching counts as gone; and the totals are the same whatever the rate.
//! Task 2.7.

// A test crate: its helpers fail loudly, as the tests themselves do.
#![allow(clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::{PrivateBus, Scratch, call, command, connect, signals, start, totals, within};
use futures_util::StreamExt;
use gio::glib;
use netglance_core::contract::PANEL;
use netglance_core::counters::Counters;

/// Arrival times of the next `n` Ticks.
async fn arrivals(ticks: &mut zbus::MessageStream, n: usize) -> Vec<Instant> {
    let mut times = Vec::new();
    for _ in 0..n {
        within(8, "a Tick", ticks.next())
            .await
            .expect("stream")
            .expect("message");
        times.push(Instant::now());
    }
    times
}

/// Time from `since` to the first Tick more than 2 s after it: Ticks
/// already on the way when the rate changed arrive sooner and are skipped.
async fn slow_gap(ticks: &mut zbus::MessageStream, since: Instant) -> Duration {
    for _ in 0..4 {
        let at = arrivals(ticks, 1).await[0];
        if at - since > Duration::from_secs(2) {
            return at - since;
        }
    }
    panic!("the rate did not slow down");
}

#[test]
fn the_rate_follows_what_is_attached_and_the_totals_do_not() {
    let s = Scratch::new("slow");
    let start_counters = Counters {
        rx: 1_000_000,
        tx: 100_000,
    };
    s.counters(start_counters);
    let bus = PrivateBus::start(&s);
    let running = start(command(&s, Some(&bus)));

    // Steady traffic the whole time: 1000 bytes in and 100 out every 100 ms.
    let stop = Arc::new(AtomicBool::new(false));
    let traffic = {
        let stop = stop.clone();
        let file = s.0.join("root/proc/net/dev");
        std::thread::spawn(move || {
            let mut c = start_counters;
            let mut steps = 0u64;
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                c.rx += 1000;
                c.tx += 100;
                steps += 1;
                let text = format!(
                    "Inter-| Receive | Transmit\n face |bytes packets|bytes packets\n  eth0: {} 1 0 0 0 0 0 0 {} 1 0 0 0 0 0 0\n",
                    c.rx, c.tx
                );
                std::fs::write(&file, text).expect("net dev");
            }
            steps
        })
    };

    glib::MainContext::new().block_on(async {
        let watcher = connect(&bus).await;
        let mut ticks = signals(&watcher, PANEL, "Tick").await;

        // Attached: one Tick a second.
        call::<()>(&watcher, PANEL, "Attach", &())
            .await
            .expect("Attach");
        let times = arrivals(&mut ticks, 3).await;
        for pair in times.windows(2) {
            let gap = pair[1] - pair[0];
            assert!(
                gap > Duration::from_millis(700) && gap < Duration::from_millis(1400),
                "{gap:?}"
            );
        }

        // Detached: every 5 seconds.
        let since = Instant::now();
        call::<()>(&watcher, PANEL, "Detach", &())
            .await
            .expect("Detach");
        let gap = slow_gap(&mut ticks, since).await;
        eprintln!("slow gap {gap:?}");
        assert!(
            gap > Duration::from_millis(4700) && gap < Duration::from_millis(5600),
            "{gap:?}"
        );

        // Another client attaches: a sample at once, then one a second.
        let other = connect(&bus).await;
        let asked = Instant::now();
        call::<()>(&other, PANEL, "Attach", &())
            .await
            .expect("Attach");
        let first = arrivals(&mut ticks, 1).await[0];
        assert!(
            first - asked < Duration::from_millis(600),
            "{:?}",
            first - asked
        );

        // It goes away without detaching: back to every 5 seconds.
        let since = Instant::now();
        drop(other);
        let gap = slow_gap(&mut ticks, since).await;
        eprintln!("slow gap {gap:?}");
        assert!(
            gap > Duration::from_millis(4700) && gap < Duration::from_millis(5600),
            "{gap:?}"
        );
    });

    stop.store(true, Ordering::Relaxed);
    let steps = traffic.join().expect("traffic");
    let (exit, _) = running.stop();
    assert!(exit.success());
    assert_eq!(
        totals(&s.history()),
        Counters {
            rx: steps * 1000,
            tx: steps * 100
        },
        "every byte, at either rate"
    );
}
