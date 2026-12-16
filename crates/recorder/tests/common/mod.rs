//! What the integration tests share: a scratch folder with a made-up `/proc`
//! and `/sys`, traces, a private session bus, and the real binary started
//! against them. Nothing here touches the real bus, `/proc`, `/sys` or the
//! owner's history.

#![allow(dead_code)]

use std::io::{BufRead, BufReader};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use netglance_core::counters::Counters;
use netglance_core::store::Store;

pub const RECORDER: &str = env!("CARGO_BIN_EXE_netglance-recorder");

/// A scratch folder: `root/` is a fake root with one Ethernet card, eth0.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("netglance-it-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in [
            "root/proc/net",
            "root/proc/sys/kernel/random",
            "root/sys/bus/pci",
            "root/devices/eth0",
        ] {
            std::fs::create_dir_all(dir.join(sub)).expect("tree");
        }
        let net = dir.join("root/sys/class/net/eth0");
        std::fs::create_dir_all(&net).expect("iface");
        for (file, text) in [
            ("type", "1\n"),
            ("ifindex", "2\n"),
            ("uevent", "INTERFACE=eth0\n"),
            ("speed", "1000\n"),
        ] {
            std::fs::write(net.join(file), text).expect("sysfs");
        }
        symlink(
            dir.join("root/sys/bus/pci"),
            dir.join("root/devices/eth0/subsystem"),
        )
        .expect("link");
        symlink(dir.join("root/devices/eth0"), net.join("device")).expect("link");
        std::fs::write(dir.join("root/proc/sys/kernel/random/boot_id"), "it-boot\n")
            .expect("boot id");
        // The settings schema, compiled here: the recorder never finds the
        // owner's installed one, nor reads the owner's settings.
        let schemas = dir.join("schemas");
        for sub in ["schemas", "xdg-data", "xdg-dirs", "config"] {
            std::fs::create_dir_all(dir.join(sub)).expect("folder");
        }
        let xml = include_str!("../../../../data/netglance.gschema.xml.in")
            .replace("@APP_ID@", netglance_core::APP_ID)
            .replace(
                "@SCHEMA_PATH@",
                "/io/github/bhagyajitjagdev/Netglance/Test/",
            );
        std::fs::write(
            schemas.join(format!("{}.gschema.xml", netglance_core::APP_ID)),
            xml,
        )
        .expect("schema");
        let compiled = Command::new("glib-compile-schemas")
            .arg("--strict")
            .arg(&schemas)
            .status()
            .expect("glib-compile-schemas");
        assert!(compiled.success());
        let scratch = Scratch(dir);
        scratch.counters(Counters::default());
        scratch
    }

    pub fn root(&self) -> PathBuf {
        self.0.join("root")
    }

    /// A data folder that does not exist yet.
    pub fn data(&self) -> PathBuf {
        self.0.join("not/there/yet")
    }

    pub fn history(&self) -> PathBuf {
        self.data().join("history.sqlite3")
    }

    /// Writes eth0's counters into the fake `/proc/net/dev`.
    pub fn counters(&self, c: Counters) {
        let text = format!(
            "Inter-|   Receive |  Transmit\n face |bytes packets|bytes packets\n  eth0: {} 1 0 0 0 0 0 0 {} 1 0 0 0 0 0 0\n",
            c.rx, c.tx
        );
        std::fs::write(self.0.join("root/proc/net/dev"), text).expect("net dev");
    }

    /// The environment that keeps GSettings inside the scratch folder, with
    /// the given backend (`memory`, or `keyfile` to change keys from outside).
    pub fn settings_env(&self, cmd: &mut Command, backend: &str) {
        cmd.env("GSETTINGS_SCHEMA_DIR", self.0.join("schemas"))
            .env("GSETTINGS_BACKEND", backend)
            .env("XDG_DATA_HOME", self.0.join("xdg-data"))
            .env("XDG_DATA_DIRS", self.0.join("xdg-dirs"))
            .env("XDG_CONFIG_HOME", self.0.join("config"));
    }

    /// `gsettings ARGS` against the scratch key file.
    pub fn gsettings(&self, args: &[&str]) -> String {
        let mut cmd = Command::new("gsettings");
        self.settings_env(&mut cmd, "keyfile");
        let out = cmd.args(args).output().expect("gsettings");
        assert!(
            out.status.success(),
            "gsettings {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    /// Writes a trace and returns its path.
    pub fn trace(&self, text: &str) -> PathBuf {
        let path = self.0.join("trace.txt");
        std::fs::write(&path, text).expect("trace");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A private session bus: dbus-daemon with no service folders, so nothing
/// is ever activated, and nothing outside the test is reached.
pub struct PrivateBus {
    dir: PathBuf,
    child: Child,
    pub address: String,
}

impl PrivateBus {
    pub fn start(scratch: &Scratch) -> Self {
        Self::named(scratch, "bus")
    }

    /// Another private bus in its own folder, such as a stand-in system bus.
    pub fn named(scratch: &Scratch, name: &str) -> Self {
        let dir = scratch.0.join(name);
        std::fs::create_dir_all(&dir).expect("bus dir");
        std::fs::write(
            dir.join("bus.conf"),
            r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <policy context="default">
    <allow send_destination="*"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
    <deny send_destination="org.freedesktop.DBus" send_interface="org.freedesktop.DBus"
          send_member="UpdateActivationEnvironment"/>
  </policy>
</busconfig>
"#,
        )
        .expect("bus.conf");
        let socket = dir.join("bus.sock");
        let log = std::fs::File::create(dir.join("bus.log")).expect("bus log");
        // dbus-daemon when installed: it needs nothing outside the test.
        // Otherwise dbus-broker, whose launcher also talks to the session's
        // systemd (it activates nothing here, with no service folders).
        let child = if Command::new("dbus-daemon")
            .arg("--version")
            .output()
            .is_ok()
        {
            Command::new("dbus-daemon")
                .arg(format!("--config-file={}", dir.join("bus.conf").display()))
                .arg(format!("--address=unix:path={}", socket.display()))
                .args(["--nofork", "--nopidfile", "--nosyslog"])
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .expect("start the private bus (dbus-daemon)")
        } else {
            Command::new("systemd-socket-activate")
                .args(["-E", "XDG_RUNTIME_DIR", "-l"])
                .arg(&socket)
                .args(["dbus-broker-launch", "--scope", "user", "--config-file"])
                .arg(dir.join("bus.conf"))
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .expect("start the private bus (dbus-broker)")
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while !socket.exists() {
            assert!(
                Instant::now() < deadline,
                "the private bus did not start: {}",
                std::fs::read_to_string(dir.join("bus.log")).unwrap_or_default()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let address = format!("unix:path={}", socket.display());
        Self {
            dir,
            child,
            address,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A running recorder, killed if a test fails half-way.
pub struct Running {
    pub child: Child,
    pub lines: mpsc::Receiver<String>,
}

impl Running {
    /// Lines written so far.
    pub fn said(&self) -> Vec<String> {
        self.lines.try_iter().collect()
    }

    /// SIGTERM, then the exit status.
    pub fn stop(mut self) -> (std::process::ExitStatus, Vec<String>) {
        let status = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .expect("kill");
        assert!(status.success());
        let exit = self.child.wait().expect("wait");
        let said = self.said();
        (exit, said)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The recorder's command with every hook pointed at the scratch folder.
/// `bus` is the private bus, or `None` for no bus at all.
pub fn command(s: &Scratch, bus: Option<&PrivateBus>) -> Command {
    let mut cmd = Command::new(RECORDER);
    cmd.env("NETGLANCE_FAKE_ROOT", s.root())
        .env("NETGLANCE_DATA_DIR", s.data())
        .env("TZ", "UTC")
        .env_remove("NETGLANCE_TRACE")
        .env_remove("JOURNAL_STREAM")
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            bus.map_or("unix:path=/nonexistent".to_owned(), |b| b.address.clone()),
        )
        // Never the real system bus either: no NetworkManager, no logind,
        // unless a test gives a private system bus (`DBUS_SYSTEM_BUS_ADDRESS`).
        .env(
            "DBUS_SYSTEM_BUS_ADDRESS",
            "unix:path=/nonexistent-system-bus",
        )
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    s.settings_env(&mut cmd, "memory");
    cmd
}

/// Starts the command and waits for its "started" line.
pub fn start(mut cmd: Command) -> Running {
    let mut child = cmd.spawn().expect("spawn");
    let stderr = child.stderr.take().expect("stderr");
    let (send, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let running = Running { child, lines };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let line = running.lines.recv_timeout(left).expect("a started line");
        if line.contains("started") {
            return running;
        }
    }
}

/// Every byte in the history's daily table, all interfaces together.
pub fn totals(path: &Path) -> Counters {
    let store = Store::open(path).expect("history");
    store
        .daily_rows()
        .expect("days")
        .iter()
        .fold(Counters::default(), |sum, r| Counters {
            rx: sum.rx + r.bytes.rx,
            tx: sum.tx + r.bytes.tx,
        })
}

/// Runs `f` and fails the test if it takes longer than `seconds`.
pub async fn within<F: std::future::Future>(seconds: u64, what: &str, f: F) -> F::Output {
    use futures_util::future::{Either, select};
    match select(
        Box::pin(f),
        Box::pin(gio::glib::timeout_future(Duration::from_secs(seconds))),
    )
    .await
    {
        Either::Left((out, _)) => out,
        Either::Right(_) => panic!("timed out waiting for {what}"),
    }
}

/// Calls a method on the recorder's object.
pub async fn call<R>(
    conn: &zbus::Connection,
    interface: &str,
    method: &str,
    args: &(impl zbus::export::serde::Serialize + zbus::zvariant::DynamicType),
) -> zbus::Result<R>
where
    R: for<'d> zbus::export::serde::Deserialize<'d> + zbus::zvariant::Type,
{
    let reply = conn
        .call_method(
            Some(netglance_core::contract::BUS_NAME),
            netglance_core::contract::object_path().as_str(),
            Some(interface),
            method,
            args,
        )
        .await?;
    reply.body().deserialize::<R>()
}

/// Reads a property of the recorder's object.
pub async fn property(
    conn: &zbus::Connection,
    interface: &str,
    name: &str,
) -> zbus::zvariant::OwnedValue {
    call(
        conn,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(interface, name),
    )
    .await
    .expect("Get")
}

/// A client connection to the private bus.
pub async fn connect(bus: &PrivateBus) -> zbus::Connection {
    zbus::connection::Builder::address(bus.address.as_str())
        .expect("address")
        .build()
        .await
        .expect("connect")
}

/// A stream of one signal of one interface.
pub async fn signals(
    conn: &zbus::Connection,
    interface: &str,
    member: &str,
) -> zbus::MessageStream {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(interface)
        .expect("interface")
        .member(member)
        .expect("member")
        .build();
    zbus::MessageStream::for_match_rule(rule, conn, None)
        .await
        .expect("subscribe")
}

/// The members of one interface in introspection XML, as comparable lines:
/// `method Name in:s in:u out:a(stt)`, `signal Name t t`, `property Name s read`.
/// Argument names and annotations are left out.
pub fn members(xml: &str, interface: &str) -> Vec<String> {
    let attr = |tag: &str, key: &str| -> Option<String> {
        let start = tag.find(&format!("{key}=\""))? + key.len() + 2;
        let end = tag[start..].find('"')? + start;
        Some(tag[start..end].to_owned())
    };
    let mut out = Vec::new();
    let mut inside = false;
    let mut current: Option<String> = None;
    for piece in xml.split('<').skip(1) {
        let tag = piece.split('>').next().unwrap_or("");
        let name = tag.split_whitespace().next().unwrap_or("");
        match name {
            "interface" => inside = attr(tag, "name").as_deref() == Some(interface),
            "/interface" => inside = false,
            _ if !inside => {}
            "method" | "signal" => {
                let line = format!("{name} {}", attr(tag, "name").unwrap_or_default());
                if tag.ends_with('/') {
                    out.push(line);
                } else {
                    current = Some(line);
                }
            }
            "/method" | "/signal" => out.extend(current.take()),
            "arg" => {
                if let Some(line) = current.as_mut() {
                    let kind = attr(tag, "type").unwrap_or_default();
                    match attr(tag, "direction") {
                        Some(d) => line.push_str(&format!(" {d}:{kind}")),
                        None if line.starts_with("method") => line.push_str(&format!(" in:{kind}")),
                        None => line.push_str(&format!(" {kind}")),
                    }
                }
            }
            "property" => out.push(format!(
                "property {} {} {}",
                attr(tag, "name").unwrap_or_default(),
                attr(tag, "type").unwrap_or_default(),
                attr(tag, "access").unwrap_or_default()
            )),
            _ => {}
        }
    }
    out.sort();
    out
}
