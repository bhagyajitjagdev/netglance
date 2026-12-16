//! `History1` on a private bus, on a made-up `/proc` and `/sys`: every
//! member called and checked against the history file; a query made right
//! after traffic, before any write, already includes it; the served
//! interfaces match the contract. Task 2.5.

// A test crate: its helpers fail loudly, as the tests themselves do.
#![allow(clippy::expect_used)]

mod common;

use std::time::Duration;

use common::{
    PrivateBus, Scratch, call, command, connect, members, property, signals, start, totals, within,
};
use futures_util::StreamExt;
use gio::glib;
use netglance_core::contract::{self, HISTORY, PANEL};
use netglance_core::counters::Counters;
use netglance_core::store::Store;

const DAY: i64 = 86_400;

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs()
        .try_into()
        .expect("seconds")
}

#[test]
fn history_answers_every_question_and_clears() {
    let s = Scratch::new("history");
    std::fs::write(s.root().join("sys/class/net/eth0/operstate"), "up\n").expect("operstate");
    let mut c = Counters {
        rx: 9_000_000,
        tx: 800_000,
    };
    s.counters(c);
    let bus = PrivateBus::start(&s);
    let running = start(command(&s, Some(&bus)));

    let today_start = now() - now().rem_euclid(DAY); // TZ is UTC
    glib::MainContext::new().block_on(async {
        let conn = connect(&bus).await;
        // Attached, as the app is while its window shows live figures.
        call::<()>(&conn, PANEL, "Attach", &())
            .await
            .expect("Attach");

        // Traffic, then questions straight away: nothing has been written yet.
        c.rx += 5_000_000;
        c.tx += 500_000;
        s.counters(c);
        glib::timeout_future(Duration::from_millis(1500)).await;

        // The served interfaces are the contract's, member by member.
        let xml: String = call(
            &conn,
            "org.freedesktop.DBus.Introspectable",
            "Introspect",
            &(),
        )
        .await
        .expect("Introspect");
        for iface in contract::INTERFACES {
            let served = members(&xml, iface.name);
            assert_eq!(
                served.len(),
                iface.members.len(),
                "{}: {served:?}",
                iface.name
            );
            assert_eq!(
                served,
                members(&contract::introspection(&iface), iface.name),
                "{}",
                iface.name
            );
        }

        let interfaces: Vec<(String, String, String, bool, bool)> =
            zbus::zvariant::OwnedValue::try_into(property(&conn, HISTORY, "Interfaces").await)
                .expect("a(sssbb)");
        assert_eq!(
            interfaces,
            [(
                "eth0".into(),
                "ethernet".into(),
                "Ethernet".into(),
                true,
                true
            )]
        );
        let health = String::try_from(property(&conn, HISTORY, "Health").await).expect("s");
        assert_eq!(health, "ok");
        assert_eq!(
            u32::try_from(property(&conn, HISTORY, "ApiVersion").await).expect("u"),
            netglance_core::contract::HISTORY_API_VERSION
        );
        // Version 2: nothing is absent while every interface is here.
        let absent: Vec<(String, String, String, bool, i64)> = property(&conn, HISTORY, "Absent")
            .await
            .try_into()
            .expect("a(sssbx)");
        assert!(absent.is_empty(), "{absent:?}");

        let daily: Vec<(String, u64, u64)> = call(&conn, HISTORY, "GetDaily", &("all", 3u32))
            .await
            .expect("GetDaily");
        assert_eq!(daily.len(), 3);
        assert_eq!((daily[2].1, daily[2].2), (5_000_000, 500_000), "{daily:?}");
        assert!(daily[..2].iter().all(|r| r.1 == 0));

        let totals: (u64, u64) = call(
            &conn,
            HISTORY,
            "GetTotals",
            &("iface:eth0", now() - 3600, now() + 3600),
        )
        .await
        .expect("GetTotals");
        assert_eq!(totals, (5_000_000, 500_000));

        let sum =
            |points: &[(i64, u64, u64)]| points.iter().fold((0, 0), |s, p| (s.0 + p.1, s.1 + p.2));
        let hours: Vec<(i64, u64, u64)> = call(
            &conn,
            HISTORY,
            "GetSeries",
            &("all", today_start, today_start + DAY, "hour"),
        )
        .await
        .expect("hours");
        assert_eq!(hours.len(), 24);
        assert_eq!(hours[0].0, today_start);
        assert_eq!(sum(&hours), (5_000_000, 500_000));
        let fives: Vec<(i64, u64, u64)> = call(
            &conn,
            HISTORY,
            "GetSeries",
            &("all", now() - 3600, now() + 1, "5min"),
        )
        .await
        .expect("5min");
        assert!((12..=13).contains(&fives.len()), "{}", fives.len());
        assert_eq!(sum(&fives), (5_000_000, 500_000));
        let days: Vec<(i64, u64, u64)> = call(
            &conn,
            HISTORY,
            "GetSeries",
            &("all", today_start - 6 * DAY, today_start + DAY, "day"),
        )
        .await
        .expect("days");
        assert_eq!(days.len(), 7);
        assert_eq!(days[6], (today_start, 5_000_000, 500_000));
        let months: Vec<(i64, u64, u64)> = call(
            &conn,
            HISTORY,
            "GetSeries",
            &("all", today_start, today_start + 1, "month"),
        )
        .await
        .expect("months");
        assert_eq!(months.len(), 1);
        assert_eq!((months[0].1, months[0].2), (5_000_000, 500_000));

        for (args, why) in [
            (("all", 0i64, 1_000_000_000i64, "5min"), "too long"),
            (("all", 0, 10, "fortnight"), "bad step"),
            (("net:1234", 0, 10, "hour"), "bad scope"),
        ] {
            let err = call::<Vec<(i64, u64, u64)>>(&conn, HISTORY, "GetSeries", &args)
                .await
                .expect_err(why);
            assert!(err.to_string().contains("InvalidArgs"), "{why}: {err}");
        }
        let err = call::<Vec<(String, u64, u64)>>(&conn, HISTORY, "GetDaily", &("all", 0u32))
            .await
            .expect_err("no days");
        assert!(err.to_string().contains("InvalidArgs"), "{err}");

        let recent: Vec<(u64, u64, u64)> = call(&conn, HISTORY, "GetRecent", &(60u32,))
            .await
            .expect("GetRecent");
        let top = recent.iter().map(|p| p.1).max().expect("points");
        assert!((4_500_000..=5_500_000).contains(&top), "{recent:?}");
    });

    let (exit, _) = running.stop();
    assert!(exit.success());
    assert_eq!(
        totals(&s.history()),
        Counters {
            rx: 5_000_000,
            tx: 500_000
        },
        "the file agrees"
    );

    // Started again: the written history answers, then a clear empties it.
    let running = start(command(&s, Some(&bus)));
    glib::MainContext::new().block_on(async {
        let conn = connect(&bus).await;
        let daily: Vec<(String, u64, u64)> = call(&conn, HISTORY, "GetDaily", &("all", 1u32))
            .await
            .expect("GetDaily");
        assert_eq!((daily[0].1, daily[0].2), (5_000_000, 500_000));

        let mut changed = signals(&conn, HISTORY, "HistoryChanged").await;
        call::<()>(&conn, HISTORY, "ClearHistory", &("all", now() + 2 * DAY))
            .await
            .expect("ClearHistory");
        let message = within(5, "HistoryChanged", changed.next())
            .await
            .expect("stream")
            .expect("message");
        let day: String = message.body().deserialize().expect("day");
        assert_eq!(day.len(), 10, "{day}");
        let daily: Vec<(String, u64, u64)> = call(&conn, HISTORY, "GetDaily", &("all", 1u32))
            .await
            .expect("GetDaily");
        assert_eq!((daily[0].1, daily[0].2), (0, 0));
        // Panel1 agrees.
        let week: Vec<(String, u64, u64)> =
            call(&conn, PANEL, "GetWeek", &()).await.expect("GetWeek");
        assert!(week.iter().all(|r| r.1 == 0 && r.2 == 0));
    });
    let (exit, _) = running.stop();
    assert!(exit.success());
    assert_eq!(totals(&s.history()), Counters::default());

    // The backup made before the clear still has it all.
    let backups: Vec<_> = std::fs::read_dir(s.data().join("backup"))
        .expect("backup folder")
        .map(|e| e.expect("entry").path())
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    let copy = Store::open(&backups[0]).expect("backup opens");
    let kept: u64 = copy
        .daily_rows()
        .expect("days")
        .iter()
        .map(|r| r.bytes.rx)
        .sum();
    assert_eq!(kept, 5_000_000);
}
