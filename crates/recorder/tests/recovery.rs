//! The real binary, on a made-up `/proc` and `/sys` and a scratch history:
//! killed with SIGKILL half-way and started again, it ends with every byte
//! counted once; a second copy refuses to run; a first run creates its
//! data folder, readable only by the user. Task 2.3.

// A test crate: its helpers fail loudly, as the tests themselves do.
#![allow(clippy::expect_used)]

use std::io::{BufRead, BufReader};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use netglance_core::counters::Counters;
use netglance_core::store::Store;

const RECORDER: &str = env!("CARGO_BIN_EXE_netglance-recorder");

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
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
        Scratch(dir)
    }

    fn data(&self) -> PathBuf {
        self.0.join("not/there/yet")
    }

    fn counters(&self, c: Counters) {
        let text = format!(
            "Inter-|   Receive |  Transmit\n face |bytes packets|bytes packets\n  eth0: {} 1 0 0 0 0 0 0 {} 1 0 0 0 0 0 0\n",
            c.rx, c.tx
        );
        std::fs::write(self.0.join("root/proc/net/dev"), text).expect("net dev");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A running recorder, killed if a check fails half-way.
struct Running {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn command(s: &Scratch) -> Command {
    let mut cmd = Command::new(RECORDER);
    cmd.env("NETGLANCE_FAKE_ROOT", s.0.join("root"))
        .env("NETGLANCE_DATA_DIR", s.data())
        .env_remove("NETGLANCE_TRACE")
        .env_remove("JOURNAL_STREAM")
        // Never the real session bus.
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    cmd
}

fn start(s: &Scratch) -> Running {
    let mut child = command(s).spawn().expect("spawn");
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
    let first = running
        .lines
        .recv_timeout(Duration::from_secs(10))
        .expect("a start line");
    assert!(first.contains("started"), "{first}");
    running
}

fn totals(path: &Path) -> Counters {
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

#[test]
fn killed_and_started_again_it_counts_every_byte_once() {
    let s = Scratch::new("recovery");
    let mut c = Counters {
        rx: 7_000_000,
        tx: 300_000,
    };
    s.counters(c);
    let mut bump = |times: u32| {
        for _ in 0..times {
            c.rx += 10_000;
            c.tx += 1_000;
            s.counters(c);
            std::thread::sleep(Duration::from_millis(100));
        }
    };

    let first = start(&s);
    let data = s.data();
    let mode = std::fs::metadata(&data)
        .expect("data folder")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o700, "the data folder is private");
    bump(15);
    drop(first); // SIGKILL: no last commit
    bump(10);

    let mut second = start(&s);
    // A second copy while it runs: refused at once, with the holder named.
    let pid = second.child.id();
    let copy = command(&s).output().expect("second copy");
    assert_eq!(copy.status.code(), Some(3));
    let message = String::from_utf8_lossy(&copy.stderr);
    assert!(
        message.contains(&format!("already running (process {pid})")),
        "{message}"
    );
    bump(15);

    let status = Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .expect("kill");
    assert!(status.success());
    let exit = second.child.wait().expect("wait");
    assert!(exit.success(), "{exit:?}");
    let said: Vec<String> = second.lines.try_iter().collect();
    assert!(
        said.iter()
            .any(|l| l.contains("stopped; everything counted is saved")),
        "{said:?}"
    );

    assert_eq!(
        totals(&data.join("history.sqlite3")),
        Counters {
            rx: 400_000,
            tx: 40_000
        },
        "40 steps of 10 kB in and 1 kB out"
    );
}
