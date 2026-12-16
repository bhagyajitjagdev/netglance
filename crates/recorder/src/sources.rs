//! The real sources: `/proc/net/dev`, `/sys/class/net`, the boot ID and the
//! two clocks. Files are read under a root folder, `/` unless the
//! `NETGLANCE_FAKE_ROOT` hook names another, so tests feed made-up trees.
//! Evidence: network 2.2 and 2.6.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use netglance_core::counters::{Counters, parse_proc_net_dev};
use netglance_core::engine::{Clock, Reading};
use netglance_core::interfaces::{self, Interface, Role};

/// Names a folder to read `proc/` and `sys/` under instead of `/`.
pub const FAKE_ROOT: &str = "NETGLANCE_FAKE_ROOT";

/// The root folder: the hook's value when it is set and not empty.
pub fn root() -> PathBuf {
    root_from(std::env::var_os(FAKE_ROOT))
}

fn root_from(value: Option<OsString>) -> PathBuf {
    value
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// This boot's ID, which changes at every boot.
pub fn boot_id(root: &Path) -> io::Result<String> {
    let path = root.join("proc/sys/kernel/random/boot_id");
    let id = std::fs::read_to_string(&path)?.trim().to_owned();
    if id.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is empty", path.display()),
        ));
    }
    Ok(id)
}

/// Both clocks, read back to back: the monotonic one stops during suspend,
/// the boot one does not.
pub fn clock() -> Clock {
    use rustix::time::{ClockId, Timespec, clock_gettime};
    let ns = |t: Timespec| {
        let secs = u64::try_from(t.tv_sec).unwrap_or(0);
        let nanos = u64::try_from(t.tv_nsec).unwrap_or(0);
        secs.saturating_mul(1_000_000_000).saturating_add(nanos)
    };
    let mono_ns = ns(clock_gettime(ClockId::Monotonic));
    let boot_ns = ns(clock_gettime(ClockId::Boottime));
    Clock { mono_ns, boot_ns }
}

/// `/proc/net/dev`, opened once and read again from the start each time.
pub struct NetDev {
    file: File,
    text: String,
}

impl NetDev {
    pub fn open(root: &Path) -> io::Result<Self> {
        Ok(Self {
            file: File::open(root.join("proc/net/dev"))?,
            text: String::with_capacity(4096),
        })
    }

    pub fn read(&mut self) -> io::Result<BTreeMap<String, Counters>> {
        self.file.seek(SeekFrom::Start(0))?;
        self.text.clear();
        self.file.read_to_string(&mut self.text)?;
        Ok(parse_proc_net_dev(&self.text))
    }
}

/// An interface as last read from sysfs, with its link speed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub iface: Interface,
    pub link_bytes_per_sec: Option<u64>,
}

/// Where samples come from: the kernel, or a trace.
pub trait Source: Send {
    fn sample(&mut self) -> io::Result<Sample>;
    /// Every interface known at the last refresh, sorted by name.
    fn known(&self) -> Vec<&Known>;
    fn boot_id(&self) -> &str;
    /// Whether samples follow real time, so a caller must wait between them.
    fn paced(&self) -> bool;
    /// Whether an interface is up now.
    fn is_up(&self, name: &str) -> bool;
    /// The local time zone now.
    fn zone(&self) -> jiff::tz::TimeZone {
        zone(Path::new("/"))
    }
}

/// The local time zone: `TZ` when set, otherwise `ROOT/etc/localtime`, read
/// afresh on each call (jiff's own cache keeps the old zone for minutes).
pub fn zone(root: &Path) -> jiff::tz::TimeZone {
    use jiff::tz::TimeZone;
    if std::env::var_os("TZ").is_some_and(|v| !v.is_empty()) {
        return TimeZone::system();
    }
    let path = root.join("etc/localtime");
    let name = std::fs::read_link(&path)
        .ok()
        .and_then(|target| {
            let target = target.to_string_lossy().into_owned();
            target
                .split_once("zoneinfo/")
                .map(|(_, name)| name.to_owned())
        })
        .unwrap_or_else(|| "Local".to_owned());
    std::fs::read(&path)
        .ok()
        .and_then(|data| TimeZone::tzif(&name, &data).ok())
        .unwrap_or_else(TimeZone::system)
}

/// The trace named by `NETGLANCE_TRACE` when it is set, otherwise the kernel
/// under the root folder.
pub fn open() -> io::Result<Box<dyn Source>> {
    match std::env::var_os(crate::trace::TRACE).filter(|v| !v.is_empty()) {
        Some(path) => Ok(Box::new(crate::trace::Replay::open(Path::new(&path))?)),
        None => Ok(Box::new(Sources::open(&root())?)),
    }
}

/// Wall-clock time in milliseconds since 1970.
pub fn utc_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// A reading for each counter whose interface is known and recorded.
pub fn readings(
    counters: &BTreeMap<String, Counters>,
    known: &BTreeMap<String, Known>,
) -> Vec<Reading> {
    counters
        .iter()
        .filter_map(|(name, c)| {
            let known = known.get(name)?;
            (known.iface.role() != Role::Ignored).then(|| Reading {
                name: name.clone(),
                ifindex: known.iface.ifindex,
                counters: *c,
                link_bytes_per_sec: known.link_bytes_per_sec,
            })
        })
        .collect()
}

/// One reading of every counter.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    /// Read right after the counters.
    pub clock: Clock,
    /// Wall-clock time, read with `clock`, in milliseconds since 1970.
    pub utc_ms: i64,
    /// Every recorded interface: ignored ones (loopback, containers) are left out.
    pub readings: Vec<Reading>,
    /// The interface table was read again for this sample, so what "All"
    /// covers may have changed.
    pub refreshed: bool,
}

/// The counters and what each interface is. The sysfs table is read again
/// only when the set of names in `/proc/net/dev` changes or a counter goes
/// down, which is when an interface may have been made again.
pub struct Sources {
    root: PathBuf,
    boot_id: String,
    netdev: NetDev,
    known: BTreeMap<String, Known>,
    /// The names `/proc/net/dev` listed when the table was last read.
    names: BTreeSet<String>,
    last: BTreeMap<String, Counters>,
    refreshes: u64,
}

impl Sources {
    pub fn open(root: &Path) -> io::Result<Self> {
        let mut sources = Self {
            root: root.to_path_buf(),
            boot_id: boot_id(root)?,
            netdev: NetDev::open(root)?,
            known: BTreeMap::new(),
            names: BTreeSet::new(),
            last: BTreeMap::new(),
            refreshes: 0,
        };
        sources.refresh();
        Ok(sources)
    }

    /// How many times the table has been read.
    #[cfg(test)]
    pub fn refreshes(&self) -> u64 {
        self.refreshes
    }

    fn refresh(&mut self) {
        self.known = interfaces::read_all(&self.root)
            .into_iter()
            .map(|iface| {
                let link_bytes_per_sec = interfaces::link_speed(&self.root, &iface.name);
                (
                    iface.name.clone(),
                    Known {
                        iface,
                        link_bytes_per_sec,
                    },
                )
            })
            .collect();
        self.refreshes += 1;
    }
}

impl Source for Sources {
    fn sample(&mut self) -> io::Result<Sample> {
        let counters = self.netdev.read()?;
        let clock = clock();
        let utc_ms = utc_ms();
        let names_changed = !counters.keys().eq(self.names.iter());
        let went_down = counters.iter().any(|(name, c)| {
            self.last
                .get(name)
                .is_some_and(|prev| c.rx < prev.rx || c.tx < prev.tx)
        });
        let refreshed = names_changed || went_down;
        if refreshed {
            self.refresh();
            self.names = counters.keys().cloned().collect();
        }
        let readings = readings(&counters, &self.known);
        self.last = counters;
        Ok(Sample {
            clock,
            utc_ms,
            readings,
            refreshed,
        })
    }

    fn known(&self) -> Vec<&Known> {
        self.known.values().collect()
    }

    fn boot_id(&self) -> &str {
        &self.boot_id
    }

    fn paced(&self) -> bool {
        true
    }

    fn is_up(&self, name: &str) -> bool {
        interfaces::is_up(&self.root, name)
    }

    fn zone(&self) -> jiff::tz::TimeZone {
        zone(&self.root)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A made-up root with `proc/` and `sys/`, removed when dropped.
    pub(crate) struct FakeRoot(pub PathBuf);

    impl FakeRoot {
        pub(crate) fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "netglance-root-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(dir.join("proc/net")).expect("proc");
            fs::create_dir_all(dir.join("proc/sys/kernel/random")).expect("proc");
            fs::create_dir_all(dir.join("sys/class/net")).expect("sys");
            fs::create_dir_all(dir.join("sys/bus/pci")).expect("sys");
            fs::write(dir.join("proc/sys/kernel/random/boot_id"), "5e1f-boot\n").expect("boot id");
            let root = FakeRoot(dir);
            root.counters(&[]);
            root
        }

        /// Adds an interface: with a device when `physical`.
        pub(crate) fn iface(&self, name: &str, ifindex: u32, physical: bool) -> &Self {
            let dir = self.0.join("sys/class/net").join(name);
            fs::create_dir_all(&dir).expect("iface");
            let arp_type = if name == "lo" { 772 } else { 1 };
            fs::write(dir.join("type"), format!("{arp_type}\n")).expect("type");
            fs::write(dir.join("ifindex"), format!("{ifindex}\n")).expect("ifindex");
            fs::write(dir.join("uevent"), format!("INTERFACE={name}\n")).expect("uevent");
            if physical && fs::symlink_metadata(dir.join("device")).is_err() {
                let device = self.0.join("devices").join(name);
                fs::create_dir_all(&device).expect("device");
                symlink(self.0.join("sys/bus/pci"), device.join("subsystem")).expect("link");
                symlink(&device, dir.join("device")).expect("link");
                fs::write(dir.join("speed"), "1000\n").expect("speed");
            }
            self
        }

        /// Writes `proc/net/dev` in place, as the kernel's file would change.
        pub(crate) fn counters(&self, rows: &[(&str, u64, u64)]) {
            let mut text = String::from(
                "Inter-|   Receive                                                |  Transmit\n \
                 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n",
            );
            for (name, rx, tx) in rows {
                text.push_str(&format!(
                    "{name:>6}: {rx} 1 0 0 0 0 0 0 {tx} 1 0 0 0 0 0 0\n"
                ));
            }
            fs::write(self.0.join("proc/net/dev"), text).expect("net dev");
        }
    }

    impl Drop for FakeRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(sample: &Sample) -> Vec<&str> {
        sample.readings.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn the_hook_names_the_root() {
        assert_eq!(root_from(None), PathBuf::from("/"));
        assert_eq!(root_from(Some(OsString::new())), PathBuf::from("/"));
        assert_eq!(
            root_from(Some(OsString::from("/tmp/x"))),
            PathBuf::from("/tmp/x")
        );
    }

    #[test]
    fn the_boot_id_is_read_and_trimmed() {
        let root = FakeRoot::new();
        assert_eq!(boot_id(&root.0).expect("boot id"), "5e1f-boot");
        fs::write(root.0.join("proc/sys/kernel/random/boot_id"), "\n").expect("write");
        assert!(boot_id(&root.0).is_err());
    }

    #[test]
    fn the_clocks_move_forward_and_boot_time_is_never_behind() {
        let a = clock();
        let b = clock();
        assert!(b.mono_ns >= a.mono_ns);
        assert!(a.boot_ns >= a.mono_ns);
    }

    #[test]
    fn the_zone_comes_from_the_roots_localtime() {
        let root = FakeRoot::new();
        fs::create_dir_all(root.0.join("etc")).expect("etc");
        let local = root.0.join("etc/localtime");
        // Not every machine has the zone files; nothing to check without them.
        let Ok(kolkata) = fs::canonicalize("/usr/share/zoneinfo/Asia/Kolkata") else {
            return;
        };
        symlink(&kolkata, &local).expect("link");
        if std::env::var_os("TZ").is_some() {
            return; // TZ wins, as it should
        }
        let tz = zone(&root.0);
        assert_eq!(tz.iana_name(), Some("Asia/Kolkata"));
        fs::remove_file(&local).expect("unlink");
        symlink("/usr/share/zoneinfo/Asia/Kathmandu", &local).expect("link");
        assert_eq!(zone(&root.0).iana_name(), Some("Asia/Kathmandu"));
    }

    #[test]
    fn loopback_and_containers_are_not_read() {
        let root = FakeRoot::new();
        root.iface("lo", 1, false)
            .iface("enp7s0f1", 2, true)
            .iface("veth1a2b", 9, false);
        root.counters(&[("lo", 50, 50), ("enp7s0f1", 100, 10), ("veth1a2b", 7, 7)]);
        let mut sources = Sources::open(&root.0).expect("open");
        let sample = sources.sample().expect("sample");
        assert_eq!(names(&sample), ["enp7s0f1"]);
        let r = &sample.readings[0];
        assert_eq!(r.counters, Counters { rx: 100, tx: 10 });
        assert_eq!(r.ifindex, Some(2));
        assert_eq!(r.link_bytes_per_sec, Some(125_000_000));
    }

    #[test]
    fn the_open_file_sees_new_counters_without_reading_sysfs_again() {
        let root = FakeRoot::new();
        root.iface("enp7s0f1", 2, true);
        root.counters(&[("enp7s0f1", 100, 10)]);
        let mut sources = Sources::open(&root.0).expect("open");
        assert!(
            sources.sample().expect("sample").refreshed,
            "the first sample learns the names"
        );
        let after_first = sources.refreshes();
        root.counters(&[("enp7s0f1", 250, 30)]);
        let sample = sources.sample().expect("sample");
        assert!(!sample.refreshed);
        assert_eq!(sources.refreshes(), after_first);
        assert_eq!(sample.readings[0].counters, Counters { rx: 250, tx: 30 });
    }

    #[test]
    fn a_new_name_or_a_drop_reads_sysfs_again() {
        let root = FakeRoot::new();
        root.iface("enp7s0f1", 2, true);
        root.counters(&[("enp7s0f1", 100, 10)]);
        let mut sources = Sources::open(&root.0).expect("open");
        sources.sample().expect("sample");

        // A USB adapter is plugged in.
        root.iface("enx0", 5, true);
        root.counters(&[("enp7s0f1", 120, 12), ("enx0", 1, 1)]);
        let sample = sources.sample().expect("sample");
        assert!(sample.refreshed);
        assert_eq!(names(&sample), ["enp7s0f1", "enx0"]);

        // It is unplugged and plugged in again: same name, new index, counters from zero.
        fs::write(root.0.join("sys/class/net/enx0/ifindex"), "6\n").expect("ifindex");
        root.counters(&[("enp7s0f1", 130, 13), ("enx0", 0, 0)]);
        let sample = sources.sample().expect("sample");
        assert!(sample.refreshed);
        assert_eq!(sample.readings[1].ifindex, Some(6));
    }

    #[test]
    fn a_name_sysfs_does_not_know_yet_is_skipped() {
        let root = FakeRoot::new();
        root.iface("enp7s0f1", 2, true);
        root.counters(&[("enp7s0f1", 100, 10), ("ghost0", 5, 5)]);
        let mut sources = Sources::open(&root.0).expect("open");
        assert_eq!(names(&sources.sample().expect("sample")), ["enp7s0f1"]);
        // No refresh on every sample while it stays unknown.
        let n = sources.refreshes();
        sources.sample().expect("sample");
        assert_eq!(sources.refreshes(), n);
    }
}
