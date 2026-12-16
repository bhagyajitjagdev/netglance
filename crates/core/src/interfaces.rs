//! What kind each network interface is, read from a sysfs tree.
//!
//! The tree's root is passed in (`/` on a real system), so tests use folder
//! trees made for the purpose. An interface is physical when the kernel
//! links it to a device and it is not loopback; that is the rule for
//! "All networks", because every byte entering or leaving the machine
//! crosses a physical interface exactly once. Evidence: network 2.4, 2.5.

use std::fs;
use std::path::Path;

/// The kind of an interface, decided from what the kernel says about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Loopback,
    /// Wired, including Ethernet over USB (docks, adapters).
    Ethernet,
    /// A phone sharing its connection over USB: Android's RNDIS or the
    /// iPhone's driver. Newer Android phones may use the same driver as
    /// docks (CDC NCM) and then read as Ethernet.
    Tethering,
    Wifi,
    MobileBroadband,
    Bluetooth,
    /// tun or tap: most VPN clients, and virtual machine taps.
    Tunnel,
    WireGuard,
    Ppp,
    Bridge,
    Bond,
    Vlan,
    /// Anything else with no device behind it: veth, dummy, vxlan and the like.
    Virtual,
}

impl Kind {
    /// The name stored in the history and shown to scripts.
    pub fn key(self) -> &'static str {
        match self {
            Kind::Loopback => "loopback",
            Kind::Ethernet => "ethernet",
            Kind::Tethering => "tethering",
            Kind::Wifi => "wifi",
            Kind::MobileBroadband => "mobile-broadband",
            Kind::Bluetooth => "bluetooth",
            Kind::Tunnel => "tunnel",
            Kind::WireGuard => "wireguard",
            Kind::Ppp => "ppp",
            Kind::Bridge => "bridge",
            Kind::Bond => "bond",
            Kind::Vlan => "vlan",
            Kind::Virtual => "virtual",
        }
    }

    pub const ALL: [Kind; 13] = [
        Kind::Loopback,
        Kind::Ethernet,
        Kind::Tethering,
        Kind::Wifi,
        Kind::MobileBroadband,
        Kind::Bluetooth,
        Kind::Tunnel,
        Kind::WireGuard,
        Kind::Ppp,
        Kind::Bridge,
        Kind::Bond,
        Kind::Vlan,
        Kind::Virtual,
    ];

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.key() == key)
    }
}

/// What Netglance does with an interface of a given kind and origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Recorded, and counted in "All networks".
    Counted,
    /// Recorded and listed, but not counted in "All": its traffic already
    /// crosses a physical interface (VPN tunnels).
    Separate,
    /// Neither recorded nor listed: loopback, and interfaces that come and go
    /// with containers and virtual machines.
    Ignored,
}

/// One interface, as found in the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub name: String,
    pub kind: Kind,
    /// The kernel links it to a device.
    pub physical: bool,
    /// That device sits on USB.
    pub usb: bool,
    pub ifindex: Option<u32>,
}

impl Interface {
    /// An interface as the history recorded it: name, kind and USB, without
    /// the kernel's device link. Only interfaces that are not ignored are
    /// recorded, so a tunnel, WireGuard or PPP one was separate and anything
    /// else was a device: the role comes out as it was.
    pub fn recorded(name: String, kind: Kind, usb: bool) -> Self {
        Interface {
            name,
            kind,
            physical: !matches!(kind, Kind::Tunnel | Kind::WireGuard | Kind::Ppp),
            usb,
            ifindex: None,
        }
    }

    /// A plain name for what it is, used until NetworkManager gives a better
    /// one and wherever it is not running. Wording from `ui-mockup.html`.
    pub fn label(&self) -> &'static str {
        match self.kind {
            Kind::Loopback => "Loopback",
            Kind::Ethernet if self.usb => "USB Ethernet",
            Kind::Ethernet => "Ethernet",
            Kind::Tethering => "USB tethering",
            Kind::Wifi => "Wi-Fi",
            Kind::MobileBroadband => "Mobile broadband",
            Kind::Bluetooth => "Bluetooth",
            Kind::Tunnel | Kind::WireGuard => "VPN",
            Kind::Ppp => "Dial-up",
            Kind::Bridge => "Bridge",
            Kind::Bond => "Bond",
            Kind::Vlan => "VLAN",
            Kind::Virtual => "Virtual",
        }
    }

    pub fn role(&self) -> Role {
        match self.kind {
            Kind::Loopback => Role::Ignored,
            _ if self.physical => Role::Counted,
            Kind::Tunnel | Kind::WireGuard | Kind::Ppp => Role::Separate,
            _ => Role::Ignored,
        }
    }
}

/// `ARPHRD_LOOPBACK` and `ARPHRD_PPP` from the kernel's `if_arp.h`.
const TYPE_LOOPBACK: u32 = 772;
const TYPE_PPP: u32 = 512;

/// Every interface under `ROOT/sys/class/net`, sorted by name. Entries that
/// are not folders (such as `bonding_masters`) are skipped, and so is
/// anything that cannot be read.
pub fn read_all(root: &Path) -> Vec<Interface> {
    let base = root.join("sys/class/net");
    let Ok(entries) = fs::read_dir(&base) else {
        return Vec::new();
    };
    let mut found: Vec<Interface> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter_map(|name| read_one(root, &name))
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// The link's speed in bytes per second, from `ROOT/sys/class/net/NAME/speed`
/// (megabits per second), or `None` when the kernel does not know it: Wi-Fi
/// refuses to say, a link that is down gives -1, and some drivers give the
/// largest 32-bit number.
pub fn link_speed(root: &Path, name: &str) -> Option<u64> {
    let text = fs::read_to_string(root.join("sys/class/net").join(name).join("speed")).ok()?;
    let mbit: u64 = text.trim().parse().ok()?;
    (1..u64::from(u32::MAX))
        .contains(&mbit)
        .then_some(mbit * 125_000)
}

/// `IFF_UP` from the kernel's `if.h`: the interface was brought up.
const FLAG_UP: u32 = 0x1;

/// Whether an interface is up now. `operstate` says `up` for a device with a
/// link; tunnels such as WireGuard say `unknown` while working, so for them
/// the administrative up flag decides.
pub fn is_up(root: &Path, name: &str) -> bool {
    let dir = root.join("sys/class/net").join(name);
    match fs::read_to_string(dir.join("operstate"))
        .as_deref()
        .map(str::trim)
    {
        Ok("up") => true,
        Ok("unknown") => fs::read_to_string(dir.join("flags"))
            .ok()
            .and_then(|f| u32::from_str_radix(f.trim().trim_start_matches("0x"), 16).ok())
            .is_some_and(|flags| flags & FLAG_UP != 0),
        _ => false,
    }
}

/// One interface by name, or `None` when it is not there.
pub fn read_one(root: &Path, name: &str) -> Option<Interface> {
    let dir = root.join("sys/class/net").join(name);
    if !dir.is_dir() {
        return None;
    }
    let text = |file: &str| fs::read_to_string(dir.join(file)).ok();
    let uevent = text("uevent").unwrap_or_default();
    let devtype = uevent
        .lines()
        .find_map(|l| l.strip_prefix("DEVTYPE="))
        .map(str::trim)
        .unwrap_or("");
    let arp_type = text("type").and_then(|t| t.trim().parse::<u32>().ok());
    let ifindex = text("ifindex").and_then(|t| t.trim().parse::<u32>().ok());
    // The `device` entry is a link in real sysfs; its presence is what counts.
    let physical = fs::symlink_metadata(dir.join("device")).is_ok();
    let usb = physical
        && fs::read_link(dir.join("device/subsystem"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n == "usb"))
            .unwrap_or(false);
    let has = |entry: &str| fs::symlink_metadata(dir.join(entry)).is_ok();

    let kind = if arp_type == Some(TYPE_LOOPBACK) || name == "lo" {
        Kind::Loopback
    } else if devtype == "wlan" || has("phy80211") || has("wireless") {
        Kind::Wifi
    } else if devtype == "wwan" {
        Kind::MobileBroadband
    } else if devtype == "bluetooth" {
        Kind::Bluetooth
    } else if devtype == "bridge" || has("bridge") {
        Kind::Bridge
    } else if devtype == "bond" || has("bonding") {
        Kind::Bond
    } else if devtype == "vlan" {
        Kind::Vlan
    } else if devtype == "wireguard" {
        Kind::WireGuard
    } else if has("tun_flags") {
        Kind::Tunnel
    } else if arp_type == Some(TYPE_PPP) {
        Kind::Ppp
    } else if physical && usb && tethering_driver(&dir) {
        Kind::Tethering
    } else if physical {
        Kind::Ethernet
    } else {
        Kind::Virtual
    };
    Some(Interface {
        name: name.to_owned(),
        kind,
        physical,
        usb,
        ifindex,
    })
}

/// The USB drivers phones share their connection with: Android's RNDIS and
/// the iPhone's. Docks and adapters use others.
const TETHERING_DRIVERS: [&str; 2] = ["rndis_host", "ipheth"];

fn tethering_driver(dir: &Path) -> bool {
    fs::read_link(dir.join("device/driver"))
        .ok()
        .and_then(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_owned))
        .is_some_and(|d| TETHERING_DRIVERS.contains(&d.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A throwaway sysfs-shaped tree, removed when dropped.
    struct Tree(PathBuf);

    impl Tree {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "netglance-sysfs-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(dir.join("sys/class/net")).expect("tree");
            fs::create_dir_all(dir.join("sys/bus/usb")).expect("tree");
            fs::create_dir_all(dir.join("sys/bus/pci")).expect("tree");
            Tree(dir)
        }

        /// Adds an interface. `bus` gives it a device on that bus.
        fn iface(
            &self,
            name: &str,
            arp_type: u32,
            devtype: &str,
            bus: Option<&str>,
            extras: &[&str],
        ) -> &Self {
            let dir = self.0.join("sys/class/net").join(name);
            fs::create_dir_all(&dir).expect("iface");
            fs::write(dir.join("type"), format!("{arp_type}\n")).expect("type");
            fs::write(dir.join("ifindex"), "7\n").expect("ifindex");
            let mut uevent = format!("INTERFACE={name}\nIFINDEX=7\n");
            if !devtype.is_empty() {
                uevent.push_str(&format!("DEVTYPE={devtype}\n"));
            }
            fs::write(dir.join("uevent"), uevent).expect("uevent");
            if let Some(bus) = bus {
                let device = self.0.join("devices").join(name);
                fs::create_dir_all(&device).expect("device");
                symlink(self.0.join("sys/bus").join(bus), device.join("subsystem")).expect("link");
                symlink(&device, dir.join("device")).expect("link");
            }
            for extra in extras {
                if extra.ends_with('/') {
                    fs::create_dir_all(dir.join(extra)).expect("extra dir");
                } else {
                    fs::write(dir.join(extra), "0\n").expect("extra file");
                }
            }
            self
        }

        fn kind(&self, name: &str) -> (Kind, bool, bool, Role) {
            let i = read_one(&self.0, name).expect("found");
            (i.kind, i.physical, i.usb, i.role())
        }
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_phone_on_usb_is_tethering_and_a_dock_is_ethernet() {
        let t = Tree::new();
        t.iface("enp0s20f0u1", 1, "", Some("usb"), &[])
            .iface("enp0s13f0u2", 1, "", Some("usb"), &[])
            .iface("enp0s20f0u3", 1, "", Some("usb"), &[]);
        let driver = |name: &str, driver: &str| {
            symlink(
                t.0.join("sys/bus/usb/drivers").join(driver),
                t.0.join("devices").join(name).join("driver"),
            )
            .expect("driver");
        };
        driver("enp0s20f0u1", "rndis_host");
        driver("enp0s13f0u2", "cdc_ncm");
        driver("enp0s20f0u3", "ipheth");
        assert_eq!(
            t.kind("enp0s20f0u1"),
            (Kind::Tethering, true, true, Role::Counted)
        );
        assert_eq!(
            t.kind("enp0s13f0u2"),
            (Kind::Ethernet, true, true, Role::Counted)
        );
        assert_eq!(t.kind("enp0s20f0u3").0, Kind::Tethering);
        let phone = read_one(&t.0, "enp0s20f0u1").expect("phone");
        assert_eq!(phone.label(), "USB tethering");
        // Recorded and read back, it is still a device counted in All.
        assert_eq!(
            Interface::recorded(phone.name, phone.kind, true).role(),
            Role::Counted
        );
    }

    #[test]
    fn each_kind_comes_out_as_the_table_says() {
        let t = Tree::new();
        t.iface("enp7s0f1", 1, "", Some("pci"), &[])
            .iface(
                "wlp0s20f3",
                1,
                "wlan",
                Some("pci"),
                &["phy80211/", "wireless/"],
            )
            .iface("enx001122334455", 1, "", Some("usb"), &[])
            .iface("docker0", 1, "bridge", None, &["bridge/"])
            .iface("veth1a2b3c", 1, "", None, &[])
            .iface("tun0", 65534, "", None, &["tun_flags"])
            .iface("wg0", 65534, "wireguard", None, &[])
            .iface("bond0", 1, "bond", None, &["bonding/"])
            .iface("enp7s0f1.10", 1, "vlan", None, &[])
            .iface("dummy0", 1, "", None, &[])
            .iface("lo", 772, "", None, &[]);
        use Kind::*;
        use Role::*;
        assert_eq!(t.kind("enp7s0f1"), (Ethernet, true, false, Counted));
        assert_eq!(t.kind("wlp0s20f3"), (Wifi, true, false, Counted));
        assert_eq!(t.kind("enx001122334455"), (Ethernet, true, true, Counted));
        assert_eq!(t.kind("docker0"), (Bridge, false, false, Ignored));
        assert_eq!(t.kind("veth1a2b3c"), (Virtual, false, false, Ignored));
        assert_eq!(t.kind("tun0"), (Tunnel, false, false, Separate));
        assert_eq!(t.kind("wg0"), (WireGuard, false, false, Separate));
        assert_eq!(t.kind("bond0"), (Bond, false, false, Ignored));
        assert_eq!(t.kind("enp7s0f1.10"), (Vlan, false, false, Ignored));
        assert_eq!(t.kind("dummy0"), (Virtual, false, false, Ignored));
        assert_eq!(t.kind("lo"), (Loopback, false, false, Ignored));
    }

    #[test]
    fn kind_keys_round_trip_and_are_distinct() {
        let keys: std::collections::BTreeSet<_> = Kind::ALL.iter().map(|k| k.key()).collect();
        assert_eq!(keys.len(), Kind::ALL.len());
        for k in Kind::ALL {
            assert_eq!(Kind::from_key(k.key()), Some(k));
        }
    }

    #[test]
    fn a_plain_file_among_the_interfaces_is_ignored() {
        let t = Tree::new();
        t.iface("eth0", 1, "", Some("pci"), &[]);
        fs::write(t.0.join("sys/class/net/bonding_masters"), "\n").expect("file");
        let all = read_all(&t.0);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "eth0");
        assert_eq!(all[0].ifindex, Some(7));
    }

    #[test]
    fn interfaces_come_back_sorted_by_name() {
        let t = Tree::new();
        t.iface("wlan0", 1, "wlan", Some("pci"), &[])
            .iface("eth0", 1, "", Some("pci"), &[])
            .iface("lo", 772, "", None, &[]);
        let names: Vec<_> = read_all(&t.0).into_iter().map(|i| i.name).collect();
        assert_eq!(names, ["eth0", "lo", "wlan0"]);
    }

    #[test]
    fn a_missing_tree_or_interface_gives_nothing() {
        let t = Tree::new();
        assert!(read_all(&t.0.join("nowhere")).is_empty());
        assert!(read_one(&t.0, "eth9").is_none());
    }

    #[test]
    fn link_speeds_in_bytes_and_unknown_ones() {
        let t = Tree::new();
        t.iface("enp7s0f1", 1, "", Some("pci"), &[]);
        let speed = t.0.join("sys/class/net/enp7s0f1/speed");
        assert_eq!(link_speed(&t.0, "enp7s0f1"), None, "no file");
        for (text, want) in [
            ("1000\n", Some(125_000_000)),
            ("10000\n", Some(1_250_000_000)),
            ("-1\n", None),
            ("0\n", None),
            ("4294967295\n", None),
            ("fast\n", None),
        ] {
            fs::write(&speed, text).expect("speed");
            assert_eq!(link_speed(&t.0, "enp7s0f1"), want, "{text:?}");
        }
    }

    #[test]
    fn up_means_a_link_or_a_working_tunnel() {
        let t = Tree::new();
        t.iface("enp7s0f1", 1, "", Some("pci"), &[])
            .iface("wg0", 65534, "wireguard", None, &[]);
        let net = t.0.join("sys/class/net");
        let set = |name: &str, state: &str, flags: &str| {
            fs::write(net.join(name).join("operstate"), state).expect("operstate");
            fs::write(net.join(name).join("flags"), flags).expect("flags");
        };
        assert!(!is_up(&t.0, "enp7s0f1"), "no operstate file");
        set("enp7s0f1", "up\n", "0x1003\n");
        assert!(is_up(&t.0, "enp7s0f1"));
        set("enp7s0f1", "down\n", "0x1003\n");
        assert!(
            !is_up(&t.0, "enp7s0f1"),
            "cable out, still administratively up"
        );
        set("wg0", "unknown\n", "0x91\n");
        assert!(is_up(&t.0, "wg0"));
        set("wg0", "unknown\n", "0x90\n");
        assert!(!is_up(&t.0, "wg0"));
        assert!(!is_up(&t.0, "missing0"));
    }

    #[test]
    fn labels_follow_the_kind() {
        let t = Tree::new();
        t.iface("wlp0s20f3", 1, "wlan", Some("pci"), &["phy80211/"])
            .iface("enp7s0f1", 1, "", Some("pci"), &[])
            .iface("enx0", 1, "", Some("usb"), &[])
            .iface("wg0", 65534, "wireguard", None, &[]);
        let label = |n: &str| read_one(&t.0, n).expect("found").label();
        assert_eq!(label("wlp0s20f3"), "Wi-Fi");
        assert_eq!(label("enp7s0f1"), "Ethernet");
        assert_eq!(label("enx0"), "USB Ethernet");
        assert_eq!(label("wg0"), "VPN");
    }

    #[test]
    fn a_ppp_link_without_a_device_is_kept_apart() {
        let t = Tree::new();
        t.iface("ppp0", 512, "", None, &[]);
        assert_eq!(t.kind("ppp0"), (Kind::Ppp, false, false, Role::Separate));
    }

    #[test]
    fn unreadable_details_do_not_stop_the_classification() {
        let t = Tree::new();
        let dir = t.0.join("sys/class/net/odd0");
        fs::create_dir_all(&dir).expect("dir");
        let found = read_one(&t.0, "odd0").expect("found");
        assert_eq!(found.kind, Kind::Virtual);
        assert_eq!(found.ifindex, None);
    }
}
