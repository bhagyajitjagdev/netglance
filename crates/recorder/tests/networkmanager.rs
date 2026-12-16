//! NetworkManager on a private system bus, played by this test: with none
//! there the recorder records under kernel names; once it appears, bytes go
//! under the connection, and a change of connection inside one 5-minute
//! bucket splits the bucket's bytes between the two. Task 2.8.

// A test crate: its helpers fail loudly, as the tests themselves do.
#![allow(clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::{PrivateBus, Scratch, call, command, connect, start};
use gio::glib;
use netglance_core::contract::PANEL;
use netglance_core::counters::Counters;
use netglance_core::store::Store;
use zbus::zvariant::OwnedObjectPath;

const NM: &str = "org.freedesktop.NetworkManager";
const DEVICE_PATH: &str = "/org/freedesktop/NetworkManager/Devices/1";

fn path(p: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(p).expect("path")
}

struct FakeNm;

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl FakeNm {
    fn get_devices(&self) -> Vec<OwnedObjectPath> {
        // The second device has no kernel interface: it matches nothing.
        vec![
            path(DEVICE_PATH),
            path("/org/freedesktop/NetworkManager/Devices/2"),
        ]
    }
}

struct FakeDevice {
    iface: String,
    active: OwnedObjectPath,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl FakeDevice {
    #[zbus(property)]
    fn interface(&self) -> String {
        self.iface.clone()
    }

    #[zbus(property)]
    fn ip_interface(&self) -> String {
        String::new()
    }

    #[zbus(property)]
    fn active_connection(&self) -> OwnedObjectPath {
        self.active.clone()
    }

    #[zbus(property)]
    fn metered(&self) -> u32 {
        3
    }
}

struct FakeActive {
    id: &'static str,
    uuid: &'static str,
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl FakeActive {
    #[zbus(property)]
    fn id(&self) -> String {
        self.id.to_owned()
    }

    #[zbus(property)]
    fn uuid(&self) -> String {
        self.uuid.to_owned()
    }

    #[zbus(property, name = "Type")]
    fn kind(&self) -> String {
        "802-3-ethernet".to_owned()
    }
}

/// Waits until the picker's second line for eth0 reads `want`.
async fn detail_becomes(conn: &zbus::Connection, want: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let sources: Vec<(String, String, String, String)> = call(conn, PANEL, "ListSources", &())
            .await
            .expect("ListSources");
        let detail = sources
            .iter()
            .find(|s| s.0 == "iface:eth0")
            .map(|s| s.2.clone());
        if detail.as_deref() == Some(want) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "eth0's detail stayed {detail:?}, not {want}"
        );
        glib::timeout_future(Duration::from_millis(50)).await;
    }
}

#[test]
fn bytes_follow_the_connection() {
    let s = Scratch::new("nm");
    let mut c = Counters {
        rx: 1_000_000,
        tx: 10_000,
    };
    s.counters(c);
    let session = PrivateBus::start(&s);
    let system = PrivateBus::named(&s, "system");
    let mut cmd = command(&s, Some(&session));
    cmd.env("DBUS_SYSTEM_BUS_ADDRESS", &system.address);
    let running = start(cmd);

    glib::MainContext::new().block_on(async {
        let conn = connect(&session).await;
        call::<()>(&conn, PANEL, "Attach", &())
            .await
            .expect("Attach");
        let mut bump = |rx: u64| {
            c.rx += rx;
            c.tx += rx / 100;
            s.counters(c);
        };

        // No NetworkManager: recorded under the kernel name.
        detail_becomes(&conn, "eth0").await;
        bump(100_000);
        glib::timeout_future(Duration::from_millis(1500)).await;

        // NetworkManager appears, with eth0 on "Office".
        let nm = zbus::connection::Builder::address(system.address.as_str())
            .expect("address")
            .name(NM)
            .expect("name")
            .serve_at("/org/freedesktop/NetworkManager", FakeNm)
            .expect("serve")
            .serve_at(
                DEVICE_PATH,
                FakeDevice {
                    iface: "eth0".into(),
                    active: path("/org/freedesktop/NetworkManager/ActiveConnection/1"),
                },
            )
            .expect("serve")
            .serve_at(
                "/org/freedesktop/NetworkManager/Devices/2",
                FakeDevice {
                    iface: "wwan9".into(),
                    active: path("/"),
                },
            )
            .expect("serve")
            .serve_at(
                "/org/freedesktop/NetworkManager/ActiveConnection/1",
                FakeActive {
                    id: "Office",
                    uuid: "uuid-office",
                },
            )
            .expect("serve")
            .serve_at(
                "/org/freedesktop/NetworkManager/ActiveConnection/2",
                FakeActive {
                    id: "Hotel",
                    uuid: "uuid-hotel",
                },
            )
            .expect("serve")
            .build()
            .await
            .expect("stand-in NetworkManager");
        detail_becomes(&conn, "Office").await;
        bump(200_000);
        glib::timeout_future(Duration::from_millis(1500)).await;

        // The connection changes, as NetworkManager announces it.
        let device = nm
            .object_server()
            .interface::<_, FakeDevice>(DEVICE_PATH)
            .await
            .expect("device");
        device.get_mut().await.active = path("/org/freedesktop/NetworkManager/ActiveConnection/2");
        device
            .get()
            .await
            .active_connection_changed(device.signal_emitter())
            .await
            .expect("PropertiesChanged");
        detail_becomes(&conn, "Hotel").await;
        bump(300_000);
        glib::timeout_future(Duration::from_millis(1500)).await;
    });

    let (exit, _) = running.stop();
    assert!(exit.success());
    let store = Store::open(&s.history()).expect("history");
    let rows = store.bucket_rows().expect("buckets");
    let by_network = |network: Option<&str>| {
        rows.iter()
            .filter(|r| r.network.as_deref() == network)
            .fold(0, |sum, r| sum + r.bytes.rx)
    };
    assert_eq!(by_network(None), 100_000, "{rows:?}");
    assert_eq!(by_network(Some("uuid-office")), 200_000, "{rows:?}");
    assert_eq!(by_network(Some("uuid-hotel")), 300_000, "{rows:?}");
    let office = rows
        .iter()
        .find(|r| r.network.as_deref() == Some("uuid-office"))
        .expect("office");
    let hotel = rows
        .iter()
        .find(|r| r.network.as_deref() == Some("uuid-hotel"))
        .expect("hotel");
    // Unless the test ran across a 5-minute boundary, both sit in one bucket.
    assert!(hotel.ts - office.ts <= 300, "{rows:?}");
    let names = store.networks().expect("networks");
    assert_eq!(
        names,
        [
            ("uuid-hotel".to_owned(), Some("Hotel".to_owned())),
            ("uuid-office".to_owned(), Some("Office".to_owned()))
        ]
    );
}
