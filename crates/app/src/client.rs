//! The recorder, seen from the app: `History1` for the figures and `Panel1`
//! for the live speed, over one session-bus connection made on the GLib
//! main loop. Nothing here blocks the window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use futures_util::FutureExt;
use futures_util::StreamExt;
use futures_util::future::{LocalBoxFuture, Shared};
use gtk::glib;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use netglance_core::contract::{self, BUS_NAME, HISTORY, PANEL};

use crate::source::{
    Answer, Background, DataSource, Event, Extension, Listener, Live, Scope, Status,
};

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_PATH: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";

/// Calls any service on the session bus.
async fn call_on<R>(
    conn: Connection,
    dest: &'static str,
    path: &str,
    interface: &'static str,
    method: &'static str,
    args: impl zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
) -> Result<R, String>
where
    R: for<'d> zbus::export::serde::Deserialize<'d> + zbus::zvariant::Type,
{
    let conn = conn.await?;
    let reply = conn
        .call_method(Some(dest), path, Some(interface), method, &args)
        .await
        .map_err(|e| e.to_string())?;
    reply.body().deserialize::<R>().map_err(|e| e.to_string())
}

/// Whether an extension's files are on disk, where the Shell looks for them.
fn extension_on_disk(uuid: &str) -> bool {
    let home = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share"))
        });
    let dirs =
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    home.into_iter()
        .chain(
            dirs.split(':')
                .filter(|d| !d.is_empty())
                .map(std::path::PathBuf::from),
        )
        .any(|d| {
            d.join("gnome-shell/extensions")
                .join(uuid)
                .join("metadata.json")
                .is_file()
        })
}

/// The history's folder: as the recorder finds it (saving.rs).
fn data_dir() -> Option<std::path::PathBuf> {
    if let Some(d) = std::env::var_os("NETGLANCE_DATA_DIR").filter(|d| !d.is_empty()) {
        return Some(d.into());
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share"))
        })?;
    Some(base.join(if netglance_core::PROFILE == "release" {
        "netglance"
    } else {
        "netglance-devel"
    }))
}

type Connection = Shared<LocalBoxFuture<'static, Result<zbus::Connection, String>>>;

pub struct RecorderSource {
    conn: Connection,
    status: RefCell<Status>,
    live: RefCell<Option<Live>>,
    listeners: RefCell<Vec<Listener>>,
    attached: Cell<bool>,
}

async fn call<R>(
    conn: Connection,
    interface: &'static str,
    method: &'static str,
    args: impl zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
) -> Result<R, String>
where
    R: for<'d> zbus::export::serde::Deserialize<'d> + zbus::zvariant::Type,
{
    let conn = conn.await?;
    let reply = conn
        .call_method(
            Some(BUS_NAME),
            contract::object_path().as_str(),
            Some(interface),
            method,
            &args,
        )
        .await
        .map_err(|e| e.to_string())?;
    reply.body().deserialize::<R>().map_err(|e| e.to_string())
}

async fn property<R>(
    conn: Connection,
    interface: &'static str,
    name: &'static str,
) -> Result<R, String>
where
    R: TryFrom<zbus::zvariant::OwnedValue>,
{
    let value: zbus::zvariant::OwnedValue = call(
        conn,
        "org.freedesktop.DBus.Properties",
        "Get",
        (interface, name),
    )
    .await?;
    R::try_from(value).map_err(|_| format!("{name} has another type"))
}

/// "Wi-Fi and Ethernet"; "Wi-Fi, Ethernet and Mobile broadband".
fn and_list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn icon(kind: &str) -> &'static str {
    match kind {
        "wifi" => "network-wireless-symbolic",
        "tethering" => "phone-symbolic",
        "wireguard" | "tunnel" | "ppp" => "network-vpn-symbolic",
        "mobile-broadband" => "network-cellular-connected-symbolic",
        "bluetooth" => "bluetooth-symbolic",
        _ => "network-wired-symbolic",
    }
}

impl RecorderSource {
    pub fn new() -> Rc<Self> {
        let conn: LocalBoxFuture<'static, Result<zbus::Connection, String>> =
            Box::pin(async { zbus::Connection::session().await.map_err(|e| e.to_string()) });
        let source = Rc::new(Self {
            conn: conn.shared(),
            status: RefCell::default(),
            live: RefCell::default(),
            listeners: RefCell::default(),
            attached: Cell::new(false),
        });
        glib::spawn_future_local(Self::follow(Rc::downgrade(&source)));
        source
    }

    fn emit(&self, event: Event) {
        for on in self.listeners.borrow().iter() {
            on(event.clone());
        }
    }

    fn set_status(&self, status: Status) {
        if *self.status.borrow() != status {
            self.status.replace(status.clone());
            self.emit(Event::Status(status));
        }
    }

    /// Follows the recorder: whether it runs, its notice, its Ticks and
    /// its writes. Ends when the source is dropped.
    async fn follow(weak: std::rc::Weak<Self>) {
        let Some(conn) = weak.upgrade().map(|s| s.conn.clone()) else {
            return;
        };
        let Ok(bus) = conn.clone().await else {
            return;
        };
        let rule = |interface: &'static str, member: &'static str| {
            zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface(interface)
                .and_then(|b| b.member(member))
                .map(|b| b.build())
        };
        let owner_rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.freedesktop.DBus")
            .and_then(|b| b.member("NameOwnerChanged"))
            .and_then(|b| b.arg(0, BUS_NAME))
            .map(|b| b.build());
        let props_rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.DBus.Properties")
            .and_then(|b| b.member("PropertiesChanged"))
            .and_then(|b| b.path(contract::object_path()))
            .map(|b| b.build());
        let mut streams = Vec::new();
        for r in [
            rule(PANEL, "Tick"),
            rule(HISTORY, "HistoryChanged"),
            owner_rule,
            props_rule,
        ] {
            match r {
                Ok(r) => match zbus::MessageStream::for_match_rule(r, &bus, Some(64)).await {
                    Ok(s) => streams.push(s),
                    Err(_) => return,
                },
                Err(_) => return,
            }
        }
        if let Some(s) = weak.upgrade() {
            s.refresh_status().await;
        }
        let mut events = futures_util::stream::select_all(streams);
        while let Some(Ok(message)) = events.next().await {
            let Some(source) = weak.upgrade() else { return };
            let member = message
                .header()
                .member()
                .map(|m| m.to_string())
                .unwrap_or_default();
            match member.as_str() {
                "Tick" => {
                    if let Ok((rx_bps, tx_bps, rn, ru, tn, tu)) =
                        message
                            .body()
                            .deserialize::<(u64, u64, String, String, String, String)>()
                    {
                        let live = Live {
                            rx_bps,
                            tx_bps,
                            rx_text: format!("{rn} {ru}").trim().to_owned(),
                            tx_text: format!("{tn} {tu}").trim().to_owned(),
                        };
                        source.live.replace(Some(live.clone()));
                        source.emit(Event::Live(live));
                    }
                }
                "HistoryChanged" => source.emit(Event::HistoryChanged),
                "NameOwnerChanged" | "PropertiesChanged" => {
                    source.refresh_status().await;
                    // A recorder that came back must be told the window watches.
                    if member == "NameOwnerChanged" && source.attached.get() {
                        source.attach(true);
                    }
                }
                _ => {}
            }
        }
    }

    async fn refresh_status(&self) {
        let running = match self.conn.clone().await {
            Ok(bus) => bus
                .call_method(
                    Some("org.freedesktop.DBus"),
                    "/org/freedesktop/DBus",
                    Some("org.freedesktop.DBus"),
                    "NameHasOwner",
                    &(BUS_NAME,),
                )
                .await
                .ok()
                .and_then(|r| r.body().deserialize::<bool>().ok())
                .unwrap_or(false),
            Err(_) => false,
        };
        let notice = if running {
            property::<String>(self.conn.clone(), PANEL, "Notice")
                .await
                .unwrap_or_default()
        } else {
            String::new()
        };
        if !running {
            self.live.replace(None);
        }
        self.set_status(Status { running, notice });
    }
}

impl DataSource for RecorderSource {
    fn tz(&self) -> TimeZone {
        TimeZone::system()
    }

    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    fn status(&self) -> Status {
        self.status.borrow().clone()
    }

    fn scopes(&self) -> Answer<Vec<Scope>> {
        let conn = self.conn.clone();
        Box::pin(async move {
            let interfaces: Vec<(String, String, String, bool, bool)> =
                property(conn.clone(), HISTORY, "Interfaces").await?;
            let (sources,): (Vec<(String, String, String, String)>,) =
                call(conn.clone(), PANEL, "ListSources", ()).await?;
            let detail = |name: &str| {
                sources
                    .iter()
                    .find(|s| s.0 == format!("iface:{name}"))
                    .map(|s| s.2.clone())
                    .unwrap_or_default()
            };
            let today = |id: String| {
                let conn = conn.clone();
                async move {
                    let rows: Vec<(String, u64, u64)> =
                        call(conn, HISTORY, "GetDaily", (id.as_str(), 1u32)).await?;
                    Ok::<_, String>(rows.first().map_or((0, 0), |r| (r.1, r.2)))
                }
            };
            let members: Vec<String> = interfaces
                .iter()
                .filter(|i| i.4)
                .map(|i| i.2.clone())
                .collect();
            let mut scopes = vec![Scope {
                id: "all".into(),
                name: "All networks".into(),
                subtitle: and_list(&members),
                icon: "network-transmit-receive-symbolic",
                in_all: true,
                tunnel: false,
                iface: String::new(),
                today: today("all".into()).await?,
                connected: true,
                last_seen: None,
            }];
            for (name, kind, label, _up, in_all) in interfaces {
                let d = detail(&name);
                let subtitle = if !in_all {
                    format!("{name}, not counted in All networks")
                } else if d == "Not connected" {
                    format!("{name}, not connected")
                } else if d.is_empty() || d == name {
                    name.clone()
                } else {
                    format!("{name}, connected to {d}")
                };
                let id = format!("iface:{name}");
                scopes.push(Scope {
                    today: today(id.clone()).await?,
                    id,
                    name: label,
                    subtitle,
                    icon: icon(&kind),
                    in_all,
                    tunnel: matches!(kind.as_str(), "wireguard" | "tunnel" | "ppp"),
                    iface: name.clone(),
                    connected: true,
                    last_seen: None,
                });
            }
            // Unplugged devices and VPNs that are off, with their history.
            // A recorder older than History1 version 2 has none to give.
            let absent: Vec<(String, String, String, bool, i64)> =
                property(conn.clone(), HISTORY, "Absent")
                    .await
                    .unwrap_or_default();
            for (name, kind, label, in_all, last_seen) in absent {
                let id = format!("iface:{name}");
                scopes.push(Scope {
                    today: today(id.clone()).await?,
                    id,
                    name: label,
                    subtitle: format!("{name}, not connected"),
                    icon: icon(&kind),
                    in_all,
                    tunnel: matches!(kind.as_str(), "wireguard" | "tunnel" | "ppp"),
                    iface: name,
                    connected: false,
                    last_seen: Some(last_seen),
                });
            }
            Ok(scopes)
        })
    }

    fn daily(&self, scope: &str, days: u32) -> Answer<Vec<(Date, u64, u64)>> {
        let conn = self.conn.clone();
        let scope = scope.to_owned();
        Box::pin(async move {
            let rows: Vec<(String, u64, u64)> =
                call(conn, HISTORY, "GetDaily", (scope.as_str(), days)).await?;
            Ok(rows
                .into_iter()
                .filter_map(|(d, rx, tx)| d.parse::<Date>().ok().map(|d| (d, rx, tx)))
                .collect())
        })
    }

    fn series(
        &self,
        scope: &str,
        from: i64,
        to: i64,
        step: &'static str,
    ) -> Answer<Vec<(i64, u64, u64)>> {
        let conn = self.conn.clone();
        let scope = scope.to_owned();
        Box::pin(
            async move { call(conn, HISTORY, "GetSeries", (scope.as_str(), from, to, step)).await },
        )
    }

    fn recent(&self, seconds: u32) -> Answer<Vec<(u64, u64, u64)>> {
        let conn = self.conn.clone();
        Box::pin(async move { call(conn, HISTORY, "GetRecent", (seconds,)).await })
    }

    fn live(&self) -> Option<Live> {
        self.live.borrow().clone()
    }

    fn subscribe(&self, on: Box<dyn Fn(Event)>) {
        self.listeners.borrow_mut().push(on);
    }

    fn attach(&self, attached: bool) {
        self.attached.set(attached);
        let conn = self.conn.clone();
        let method = if attached { "Attach" } else { "Detach" };
        glib::spawn_future_local(async move {
            let _: Result<(), String> = call(conn, PANEL, method, ()).await;
        });
    }

    fn extension(&self) -> Answer<Extension> {
        let conn = self.conn.clone();
        Box::pin(async move {
            let uuid = contract::extension_uuid();
            let info: Result<
                std::collections::HashMap<String, zbus::zvariant::OwnedValue>,
                String,
            > = call_on(
                conn,
                "org.gnome.Shell",
                "/org/gnome/Shell",
                "org.gnome.Shell.Extensions",
                "GetExtensionInfo",
                (uuid,),
            )
            .await;
            let Ok(info) = info else {
                return Ok(Extension::Unknown);
            };
            let state = info.get("state").and_then(|v| f64::try_from(v).ok());
            Ok(match state.map(|s| s as i32) {
                // Not loaded: either missing, or installed since the login.
                None | Some(99) if extension_on_disk(uuid) => Extension::NeedsLogin,
                None | Some(99) => Extension::NotInstalled,
                Some(1) => Extension::Active,
                Some(2 | 6) => Extension::Disabled,
                Some(_) => Extension::Unknown,
            })
        })
    }

    fn enable_extension(&self) -> Answer<()> {
        let conn = self.conn.clone();
        Box::pin(async move {
            let (ok,): (bool,) = call_on(
                conn,
                "org.gnome.Shell",
                "/org/gnome/Shell",
                "org.gnome.Shell.Extensions",
                "EnableExtension",
                (contract::extension_uuid(),),
            )
            .await?;
            if ok {
                Ok(())
            } else {
                Err("the Shell did not enable it".into())
            }
        })
    }

    fn background(&self) -> Answer<Background> {
        let conn = self.conn.clone();
        Box::pin(async move {
            let unit = contract::recorder_unit();
            let (state,): (String,) = call_on(
                conn.clone(),
                SYSTEMD,
                SYSTEMD_PATH,
                SYSTEMD_MANAGER,
                "GetUnitFileState",
                (unit,),
            )
            .await?;
            let (path,): (zbus::zvariant::OwnedObjectPath,) = call_on(
                conn.clone(),
                SYSTEMD,
                SYSTEMD_PATH,
                SYSTEMD_MANAGER,
                "LoadUnit",
                (unit,),
            )
            .await?;
            let get = |name: &'static str| {
                let conn = conn.clone();
                let path = path.clone();
                async move {
                    call_on::<zbus::zvariant::OwnedValue>(
                        conn,
                        SYSTEMD,
                        path.as_str(),
                        "org.freedesktop.DBus.Properties",
                        "Get",
                        ("org.freedesktop.systemd1.Unit", name),
                    )
                    .await
                }
            };
            let active = String::try_from(get("ActiveState").await?).unwrap_or_default();
            let since_us = u64::try_from(get("ActiveEnterTimestamp").await?).unwrap_or(0);
            let running = active == "active" || active == "reloading";
            Ok(Background {
                enabled: state == "enabled",
                running,
                since: (running && since_us > 0)
                    .then(|| i64::try_from(since_us / 1_000_000).unwrap_or(0)),
            })
        })
    }

    fn set_background(&self, on: bool) -> Answer<()> {
        let conn = self.conn.clone();
        Box::pin(async move {
            let unit = contract::recorder_unit();
            if on {
                let _: (bool, Vec<(String, String, String)>) = call_on(
                    conn.clone(),
                    SYSTEMD,
                    SYSTEMD_PATH,
                    SYSTEMD_MANAGER,
                    "EnableUnitFiles",
                    (vec![unit], false, false),
                )
                .await?;
                let _: () = call_on(
                    conn.clone(),
                    SYSTEMD,
                    SYSTEMD_PATH,
                    SYSTEMD_MANAGER,
                    "Reload",
                    (),
                )
                .await?;
                let _: (zbus::zvariant::OwnedObjectPath,) = call_on(
                    conn,
                    SYSTEMD,
                    SYSTEMD_PATH,
                    SYSTEMD_MANAGER,
                    "StartUnit",
                    (unit, "replace"),
                )
                .await?;
            } else {
                let _: (Vec<(String, String, String)>,) = call_on(
                    conn.clone(),
                    SYSTEMD,
                    SYSTEMD_PATH,
                    SYSTEMD_MANAGER,
                    "DisableUnitFiles",
                    (vec![unit], false),
                )
                .await?;
                let _: () = call_on(
                    conn.clone(),
                    SYSTEMD,
                    SYSTEMD_PATH,
                    SYSTEMD_MANAGER,
                    "Reload",
                    (),
                )
                .await?;
                let _: (zbus::zvariant::OwnedObjectPath,) = call_on(
                    conn,
                    SYSTEMD,
                    SYSTEMD_PATH,
                    SYSTEMD_MANAGER,
                    "StopUnit",
                    (unit, "replace"),
                )
                .await?;
            }
            Ok(())
        })
    }

    fn clear_history(&self) -> Answer<()> {
        let conn = self.conn.clone();
        Box::pin(async move { call(conn, HISTORY, "ClearHistory", ("all", i64::MAX)).await })
    }

    fn history_size(&self) -> Option<u64> {
        let dir = data_dir()?;
        let size = [
            "history.sqlite3",
            "history.sqlite3-wal",
            "history.sqlite3-shm",
        ]
        .iter()
        .filter_map(|f| std::fs::metadata(dir.join(f)).ok())
        .map(|m| m.len())
        .sum::<u64>();
        (size > 0).then_some(size)
    }

    fn start_recorder(&self) {
        let conn = self.conn.clone();
        glib::spawn_future_local(async move {
            if let Ok(bus) = conn.await {
                let _ = bus
                    .call_method(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        Some("org.freedesktop.DBus"),
                        "StartServiceByName",
                        &(BUS_NAME, 0u32),
                    )
                    .await;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn members_read_as_a_list() {
        let n = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(and_list(&n(&[])), "");
        assert_eq!(and_list(&n(&["Wi-Fi"])), "Wi-Fi");
        assert_eq!(and_list(&n(&["Wi-Fi", "Ethernet"])), "Wi-Fi and Ethernet");
        assert_eq!(
            and_list(&n(&["Wi-Fi", "Ethernet", "VPN"])),
            "Wi-Fi, Ethernet and VPN"
        );
    }
}
