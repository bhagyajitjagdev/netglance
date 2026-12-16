//! NetworkManager, when it is there: which connection each kernel interface
//! is on now, with its name, type and metered flag. Small hand-written
//! calls on the system bus rather than generated proxies: `GetDevices`, then
//! `GetAll` on each device and its active connection. Any change NetworkManager
//! announces leads to a fresh read; there are only a few devices.
//!
//! NetworkManager is never required: without it, bytes are recorded under
//! kernel names alone. Devices are matched to kernel interfaces by name, and
//! a device with no kernel interface matches nothing. Evidence: network 2.4;
//! storage 2.3 ("What identifies a network").

use std::collections::{BTreeMap, HashMap};

use futures_util::StreamExt;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

pub const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// A NetworkManager connection, as the history keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    pub uuid: String,
    /// Its name, such as a Wi-Fi network's.
    pub name: String,
    /// NetworkManager's type, such as `802-11-wireless`.
    pub kind: String,
    pub metered: Option<bool>,
}

/// What NetworkManager says about one kernel interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// The connection it is on, if any.
    pub network: Option<Network>,
}

/// Every device NetworkManager knows, by kernel interface name.
pub type Devices = BTreeMap<String, Device>;

/// `NM_METERED_YES` and `GUESS_YES` are metered, `NO` and `GUESS_NO` are not,
/// `UNKNOWN` is unknown.
fn metered(value: u32) -> Option<bool> {
    match value {
        1 | 3 => Some(true),
        2 | 4 => Some(false),
        _ => None,
    }
}

async fn all(
    conn: &zbus::Connection,
    path: &str,
    interface: &str,
) -> zbus::Result<HashMap<String, OwnedValue>> {
    let reply = conn
        .call_method(Some(NM), path, Some(PROPERTIES), "GetAll", &(interface,))
        .await?;
    reply.body().deserialize()
}

fn text(props: &HashMap<String, OwnedValue>, key: &str) -> String {
    props
        .get(key)
        .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
        .unwrap_or_default()
}

/// Reads every device and its connection now.
pub async fn read(conn: &zbus::Connection) -> zbus::Result<Devices> {
    let reply = conn
        .call_method(Some(NM), NM_PATH, Some(NM), "GetDevices", &())
        .await?;
    let paths: Vec<OwnedObjectPath> = reply.body().deserialize()?;
    let mut devices = Devices::new();
    for path in paths {
        // A device can go away between the two calls.
        let Ok(props) = all(conn, path.as_str(), DEVICE).await else {
            continue;
        };
        // Modems and PPP give the kernel interface as IpInterface.
        let name = match text(&props, "IpInterface") {
            ip if !ip.is_empty() => ip,
            _ => text(&props, "Interface"),
        };
        if name.is_empty() {
            continue;
        }
        let active = props
            .get("ActiveConnection")
            .and_then(|v| OwnedObjectPath::try_from(v.try_clone().ok()?).ok())
            .filter(|p| p.as_str() != "/");
        let metered = props
            .get("Metered")
            .and_then(|v| u32::try_from(v).ok())
            .and_then(metered);
        let network = match active {
            Some(active) => all(conn, active.as_str(), ACTIVE).await.ok().and_then(|a| {
                let uuid = text(&a, "Uuid");
                (!uuid.is_empty()).then(|| Network {
                    uuid,
                    name: text(&a, "Id"),
                    kind: text(&a, "Type"),
                    metered,
                })
            }),
            None => None,
        };
        devices.insert(name, Device { network });
    }
    Ok(devices)
}

/// Follows NetworkManager for as long as the connection lasts: calls
/// `changed` with every device at the start, after each change it
/// announces, and with nothing when it goes away.
pub async fn follow(conn: zbus::Connection, mut changed: impl FnMut(Devices)) {
    let signal = || zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal);
    let rules = [
        signal()
            .sender(NM)
            .and_then(|b| b.interface(PROPERTIES))
            .and_then(|b| b.member("PropertiesChanged"))
            .and_then(|b| b.path_namespace(NM_PATH))
            .map(|b| b.build()),
        signal()
            .sender(NM)
            .and_then(|b| b.interface(NM))
            .and_then(|b| b.member("DeviceAdded"))
            .map(|b| b.build()),
        signal()
            .sender(NM)
            .and_then(|b| b.interface(NM))
            .and_then(|b| b.member("DeviceRemoved"))
            .map(|b| b.build()),
        // NetworkManager starting or stopping.
        signal()
            .sender("org.freedesktop.DBus")
            .and_then(|b| b.member("NameOwnerChanged"))
            .and_then(|b| b.arg(0, NM))
            .map(|b| b.build()),
    ];
    let mut streams = Vec::new();
    for rule in rules {
        let stream = match rule {
            Ok(rule) => zbus::MessageStream::for_match_rule(rule, &conn, Some(64)).await,
            Err(e) => Err(e),
        };
        match stream {
            Ok(stream) => streams.push(stream),
            Err(e) => {
                crate::log::warning(&format!("cannot follow NetworkManager: {e}"));
                return;
            }
        }
    }
    let mut events = futures_util::stream::select_all(streams);
    changed(read(&conn).await.unwrap_or_default());
    while let Some(message) = events.next().await {
        let Ok(message) = message else { continue };
        // Only devices and connections matter, not access points or the like.
        if message
            .header()
            .member()
            .is_some_and(|m| m == "PropertiesChanged")
        {
            let Ok((interface, _, _)) =
                message
                    .body()
                    .deserialize::<(String, HashMap<String, OwnedValue>, Vec<String>)>()
            else {
                continue;
            };
            if interface != DEVICE && interface != ACTIVE && interface != NM {
                continue;
            }
        }
        changed(read(&conn).await.unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metered_follows_networkmanager() {
        assert_eq!(metered(0), None);
        assert_eq!(metered(1), Some(true));
        assert_eq!(metered(2), Some(false));
        assert_eq!(metered(3), Some(true));
        assert_eq!(metered(4), Some(false));
    }
}
