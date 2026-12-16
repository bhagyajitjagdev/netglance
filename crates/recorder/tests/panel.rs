//! `Panel1` on a private bus, the recorder fed by a trace: a Tick each
//! interval, the picker's list, `SetSource` changing the next Ticks, the
//! properties, and `GetWeek` agreeing with the history file. Task 2.4.

// A test crate: its helpers fail loudly, as the tests themselves do.
#![allow(clippy::expect_used)]

mod common;

use std::future::Future;
use std::time::{Duration, Instant};

use common::{PrivateBus, Scratch, command, start};
use futures_util::StreamExt;
use futures_util::future::{Either, select};
use gio::glib;
use netglance_core::contract::{self, BUS_NAME, PANEL};
use netglance_core::store::Store;
use zbus::zvariant::OwnedValue;
use zbus::{Connection, MatchRule, MessageStream};

/// Eight one-second samples: Wi-Fi at about 100 kB/s and a WireGuard tunnel
/// at about 2 kB/s, each speed carrying its sample number.
fn trace() -> String {
    let t0 = "2026-12-16T12:00:00Z"
        .parse::<jiff::Timestamp>()
        .expect("time")
        .as_millisecond();
    let mut text = String::from(
        "boot panel-boot\niface lo loopback virtual 1\n\
         iface wlp0s20f3 wifi physical 3\niface wg0 wireguard virtual 9\n",
    );
    let (mut w, mut g) = ((5_000_000u64, 400_000u64), (90_000u64, 9_000u64));
    for k in 0..=8u64 {
        if k > 0 {
            w = (w.0 + 100_000 + 1000 * k, w.1 + 10_000 + 100 * k);
            g = (g.0 + 2_000 + 10 * k, g.1 + 500 + k);
        }
        text.push_str(&format!(
            "at {} {} {} lo=0,0 wlp0s20f3={},{} wg0={},{}\n",
            k * 1000,
            k * 1000,
            t0 + i64::try_from(k).expect("small") * 1000,
            w.0,
            w.1,
            g.0,
            g.1
        ));
    }
    text
}

type Tick = (u64, u64, String, String, String, String);

async fn within<F: Future>(seconds: u64, what: &str, f: F) -> F::Output {
    match select(
        Box::pin(f),
        Box::pin(glib::timeout_future(Duration::from_secs(seconds))),
    )
    .await
    {
        Either::Left((out, _)) => out,
        Either::Right(_) => panic!("timed out waiting for {what}"),
    }
}

async fn next_tick(ticks: &mut MessageStream) -> Tick {
    let message = within(5, "a Tick", ticks.next())
        .await
        .expect("stream")
        .expect("message");
    message.body().deserialize::<Tick>().expect("Tick body")
}

async fn call<R>(
    conn: &Connection,
    method: &str,
    args: &(impl zbus::export::serde::Serialize + zbus::zvariant::DynamicType),
) -> zbus::Result<R>
where
    R: for<'d> zbus::export::serde::Deserialize<'d> + zbus::zvariant::Type,
{
    let reply = conn
        .call_method(
            Some(BUS_NAME),
            contract::object_path().as_str(),
            Some(PANEL),
            method,
            args,
        )
        .await?;
    reply.body().deserialize::<R>()
}

async fn property(conn: &Connection, name: &str) -> OwnedValue {
    let reply = conn
        .call_method(
            Some(BUS_NAME),
            contract::object_path().as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(PANEL, name),
        )
        .await
        .expect("Get");
    reply.body().deserialize::<OwnedValue>().expect("value")
}

fn string(v: OwnedValue) -> String {
    String::try_from(v).expect("a string")
}

#[test]
fn panel_ticks_switches_and_answers_the_week() {
    let s = Scratch::new("panel");
    let bus = PrivateBus::start(&s);
    let mut cmd = command(&s, Some(&bus));
    cmd.env("NETGLANCE_TRACE", s.trace(&trace()));
    let running = start(cmd);

    let week = glib::MainContext::new().block_on(async {
        let conn = zbus::connection::Builder::address(bus.address.as_str())
            .expect("address")
            .build()
            .await
            .expect("connect");
        let rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(PANEL)
            .expect("interface")
            .member("Tick")
            .expect("member")
            .build();
        let mut ticks = MessageStream::for_match_rule(rule, &conn, None)
            .await
            .expect("subscribe");

        // A Tick each interval, with Wi-Fi's speed and its text.
        let (a, at) = (next_tick(&mut ticks).await, Instant::now());
        let (b, bt) = (next_tick(&mut ticks).await, Instant::now());
        let gap = bt - at;
        assert!(
            gap > Duration::from_millis(700) && gap < Duration::from_millis(1400),
            "{gap:?}"
        );
        for t in [&a, &b] {
            let k = (t.0 - 100_000) / 1000;
            assert!((1..=8).contains(&k), "{t:?}");
            assert_eq!(t.1, 10_000 + 100 * k);
            let (rx, rx_unit) =
                netglance_core::units::fixed(t.0 as f64, netglance_core::units::Family::Bytes, 0);
            assert_eq!(
                (t.2.as_str(), t.3.as_str()),
                (rx.as_str(), rx_unit),
                "{t:?}"
            );
            assert_eq!(t.5, "kB/s");
        }

        // The picker: All, then devices, then tunnels.
        let sources: Vec<(String, String, String, String)> =
            call(&conn, "ListSources", &()).await.expect("ListSources");
        let want = [
            ("all", "All Networks", "", "all"),
            ("iface:wlp0s20f3", "Wi-Fi", "wlp0s20f3", "wifi"),
            ("iface:wg0", "VPN", "wg0", "wireguard"),
        ];
        assert_eq!(sources.len(), want.len(), "{sources:?}");
        for (got, want) in sources.iter().zip(want) {
            assert_eq!(
                (
                    got.0.as_str(),
                    got.1.as_str(),
                    got.2.as_str(),
                    got.3.as_str()
                ),
                want
            );
        }

        // SetSource: the next Ticks are the tunnel's.
        call::<()>(&conn, "SetSource", &("iface:wg0",))
            .await
            .expect("SetSource");
        let mut switched = false;
        for _ in 0..2 {
            let t = next_tick(&mut ticks).await;
            if t.0 < 10_000 {
                let k = (t.0 - 2_000) / 10;
                assert_eq!(t.1, 500 + k, "{t:?}");
                switched = true;
                break;
            }
        }
        assert!(switched, "the Ticks did not follow SetSource");
        let err = call::<()>(&conn, "SetSource", &("iface:nope",))
            .await
            .expect_err("refused");
        assert!(err.to_string().contains("InvalidArgs"), "{err}");

        // The properties.
        assert_eq!(string(property(&conn, "Source").await), "iface:wg0");
        assert_eq!(string(property(&conn, "SourceLabel").await), "VPN");
        assert_eq!(string(property(&conn, "Show").await), "both");
        assert_eq!(
            u32::try_from(property(&conn, "ApiVersion").await).expect("u"),
            1
        );
        let samples: Vec<String> =
            Vec::try_from(property(&conn, "NumberSamples").await).expect("as");
        assert_eq!(samples, ["8.88", "88.8", "888"]);
        let units: Vec<String> = Vec::try_from(property(&conn, "UnitSamples").await).expect("as");
        assert_eq!(units, ["kB/s", "MB/s", "GB/s", "TB/s"]);

        // Back to All; once the trace has ended the Ticks fall to zero.
        call::<()>(&conn, "SetSource", &("all",))
            .await
            .expect("SetSource");
        loop {
            let t = within(15, "the end of the trace", next_tick(&mut ticks)).await;
            if t.0 == 0 && t.1 == 0 {
                break;
            }
        }
        let week: Vec<(String, u64, u64)> = call(&conn, "GetWeek", &()).await.expect("GetWeek");
        week
    });

    let days: Vec<&str> = week.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(
        days,
        [
            "2026-12-10",
            "2026-12-11",
            "2026-12-12",
            "2026-12-13",
            "2026-12-14",
            "2026-12-15",
            "2026-12-16"
        ]
    );
    assert!(week[..6].iter().all(|r| r.1 == 0 && r.2 == 0));
    // Eight samples of Wi-Fi; the tunnel is not in All.
    assert_eq!((week[6].1, week[6].2), (836_000, 83_600));

    let (exit, _) = running.stop();
    assert!(exit.success());
    let store = Store::open(&s.history()).expect("history");
    let wifi = store
        .daily_rows()
        .expect("days")
        .into_iter()
        .filter(|r| r.iface == "wlp0s20f3")
        .fold((0, 0), |sum, r| (sum.0 + r.bytes.rx, sum.1 + r.bytes.tx));
    assert_eq!(
        wifi,
        (week[6].1, week[6].2),
        "GetWeek agrees with the history file"
    );
}
