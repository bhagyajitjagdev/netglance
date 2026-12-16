//! The recorder follows its settings while running, on a private bus with
//! a scratch key file: `show` empties a direction within one interval, the
//! unit family changes the text, the interval changes the Tick rate, and
//! `SetSource` writes the `source` key. Task 2.6.

// A test crate: its helpers fail loudly, as the tests themselves do.
#![allow(clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::{PrivateBus, Scratch, call, command, connect, property, signals, start, within};
use futures_util::StreamExt;
use gio::glib;
use netglance_core::contract::PANEL;

type Tick = (u64, u64, String, String, String, String);

/// A minute of steady traffic: 1,234,567 bytes a second in, 45,600 out on
/// Wi-Fi, and a little on a tunnel.
fn trace() -> String {
    let mut text = String::from(
        "boot settings-boot\niface wlp0s20f3 wifi physical 3\niface wg0 wireguard virtual 9\n",
    );
    for k in 0..=60u64 {
        text.push_str(&format!(
            "at {ms} {ms} {utc} wlp0s20f3={},{} wg0={},{}\n",
            k * 1_234_567,
            k * 45_600,
            k * 1_000,
            k * 100,
            ms = k * 1000,
            utc = 1_797_422_400_000 + k * 1000,
        ));
    }
    text
}

async fn next(ticks: &mut zbus::MessageStream) -> (Tick, Instant) {
    let message = within(5, "a Tick", ticks.next())
        .await
        .expect("stream")
        .expect("message");
    (
        message.body().deserialize::<Tick>().expect("Tick"),
        Instant::now(),
    )
}

#[test]
fn settings_change_the_bar_while_it_runs() {
    let s = Scratch::new("settings");
    let bus = PrivateBus::start(&s);
    let mut cmd = command(&s, Some(&bus));
    cmd.env("NETGLANCE_TRACE", s.trace(&trace()));
    s.settings_env(&mut cmd, "keyfile");
    let running = start(cmd);
    let schema = netglance_core::APP_ID;

    glib::MainContext::new().block_on(async {
        let conn = connect(&bus).await;
        let mut ticks = signals(&conn, PANEL, "Tick").await;
        call::<()>(&conn, PANEL, "Attach", &())
            .await
            .expect("Attach");
        let (t, _) = next(&mut ticks).await;
        assert_eq!(
            (t.2.as_str(), t.3.as_str(), t.4.as_str(), t.5.as_str()),
            ("1.23", "MB/s", "45.6", "kB/s")
        );

        // show = down: the upload text is gone within one interval.
        let set = Instant::now();
        s.gsettings(&["set", schema, "show", "down"]);
        let emptied = loop {
            let (t, at) = next(&mut ticks).await;
            if t.4.is_empty() && t.5.is_empty() {
                assert_eq!((t.2.as_str(), t.3.as_str()), ("1.23", "MB/s"));
                assert_eq!(t.1, 45_600, "the raw speed is still sent");
                break at - set;
            }
        };
        eprintln!("show = down reached the bar in {emptied:?}");
        assert!(emptied <= Duration::from_millis(1300), "{emptied:?}");
        assert_eq!(
            String::try_from(property(&conn, PANEL, "Show").await).expect("s"),
            "down"
        );

        // Bits: the text changes, and so do the unit samples.
        s.gsettings(&["set", schema, "show", "both"]);
        s.gsettings(&["set", schema, "unit-family", "bits"]);
        let mut changed = false;
        for _ in 0..3 {
            let (t, _) = next(&mut ticks).await;
            if t.3 == "Mbit/s" {
                assert_eq!(
                    (t.2.as_str(), t.4.as_str(), t.5.as_str()),
                    ("9.88", "365", "kbit/s")
                );
                changed = true;
                break;
            }
        }
        assert!(changed, "the unit family did not change the text");
        let units: Vec<String> =
            Vec::try_from(property(&conn, PANEL, "UnitSamples").await).expect("as");
        assert_eq!(units, ["kbit/s", "Mbit/s", "Gbit/s", "Tbit/s"]);

        // Half a second: twice the Ticks.
        s.gsettings(&["set", schema, "update-interval-ms", "500"]);
        // Let the new timer take over, then time a run of Ticks.
        next(&mut ticks).await;
        next(&mut ticks).await;
        let (_, first) = next(&mut ticks).await;
        let mut last = first;
        for _ in 0..6 {
            last = next(&mut ticks).await.1;
        }
        let each = (last - first) / 6;
        eprintln!("at 500 ms: one Tick every {each:?}");
        assert!(
            each > Duration::from_millis(400) && each < Duration::from_millis(650),
            "{each:?} per Tick"
        );

        // SetSource writes the key.
        call::<()>(&conn, PANEL, "SetSource", &("iface:wg0",))
            .await
            .expect("SetSource");
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if s.gsettings(&["get", schema, "source"]) == "'iface:wg0'" {
                break;
            }
            assert!(Instant::now() < deadline, "the source key was not written");
            glib::timeout_future(Duration::from_millis(50)).await;
        }
    });

    let (exit, _) = running.stop();
    assert!(exit.success());
}
