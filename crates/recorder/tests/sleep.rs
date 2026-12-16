//! logind on a private system bus, played by this test: the recorder takes
//! a delay inhibitor; told the machine is going to sleep, it writes what it
//! holds before letting go; traffic around the sleep never shows as a speed
//! after the resume; it takes the inhibitor again; and after SIGTERM every
//! byte is in the history. Task 2.9.

// A test crate: its helpers fail loudly, as the tests themselves do.
#![allow(clippy::expect_used)]

mod common;

use std::io::Read;
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::{PrivateBus, Scratch, call, command, connect, signals, start, totals, within};
use futures_util::StreamExt;
use gio::glib;
use netglance_core::contract::PANEL;
use netglance_core::counters::Counters;

/// Hands out the write end of a pipe as the inhibitor and gives the test
/// the read end: it reaches end of file when the recorder lets go.
struct FakeLogind {
    readers: Mutex<mpsc::Sender<std::io::PipeReader>>,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl FakeLogind {
    fn inhibit(
        &self,
        what: String,
        _who: String,
        _why: String,
        mode: String,
    ) -> zbus::fdo::Result<zbus::zvariant::OwnedFd> {
        assert_eq!((what.as_str(), mode.as_str()), ("sleep:shutdown", "delay"));
        let (reader, writer) =
            std::io::pipe().map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        let _ = self.readers.lock().expect("lock").send(reader);
        Ok(std::os::fd::OwnedFd::from(writer).into())
    }

    #[zbus(signal)]
    async fn prepare_for_sleep(
        emitter: &zbus::object_server::SignalEmitter<'_>,
        start: bool,
    ) -> zbus::Result<()>;
}

/// Waits on another thread until the reader reaches end of file.
fn released(mut reader: std::io::PipeReader) -> mpsc::Receiver<Instant> {
    let (send, done) = mpsc::channel();
    std::thread::spawn(move || {
        let mut rest = Vec::new();
        let _ = reader.read_to_end(&mut rest);
        let _ = send.send(Instant::now());
    });
    done
}

#[test]
fn it_writes_before_sleep_and_shows_no_spike_after() {
    let s = Scratch::new("sleep");
    let mut c = Counters {
        rx: 5_000_000,
        tx: 50_000,
    };
    s.counters(c);
    let session = PrivateBus::start(&s);
    let system = PrivateBus::named(&s, "system");
    let (send, readers) = mpsc::channel();

    glib::MainContext::new().block_on(async {
        // logind is there before the recorder starts.
        let logind = zbus::connection::Builder::address(system.address.as_str())
            .expect("address")
            .name("org.freedesktop.login1")
            .expect("name")
            .serve_at(
                "/org/freedesktop/login1",
                FakeLogind {
                    readers: Mutex::new(send),
                },
            )
            .expect("serve")
            .build()
            .await
            .expect("stand-in logind");
        let mut cmd = command(&s, Some(&session));
        cmd.env("DBUS_SYSTEM_BUS_ADDRESS", &system.address);
        let running = start(cmd);
        let first = readers
            .recv_timeout(Duration::from_secs(5))
            .expect("an inhibitor at start");

        let conn = connect(&session).await;
        let mut ticks = signals(&conn, PANEL, "Tick").await;
        call::<()>(&conn, PANEL, "Attach", &())
            .await
            .expect("Attach");

        // Traffic, sampled but not written (the write interval is a minute).
        c.rx += 1_000_000;
        c.tx += 10_000;
        s.counters(c);
        glib::timeout_future(Duration::from_millis(1500)).await;
        assert_eq!(
            totals(&s.history()),
            Counters::default(),
            "nothing written yet"
        );
        // And a little more, not even sampled when the sleep is announced.
        c.rx += 500_000;
        s.counters(c);

        let let_go = released(first);
        let manager = logind
            .object_server()
            .interface::<_, FakeLogind>("/org/freedesktop/login1")
            .await
            .expect("manager");
        FakeLogind::prepare_for_sleep(manager.signal_emitter(), true)
            .await
            .expect("signal");
        let_go
            .recv_timeout(Duration::from_secs(5))
            .expect("the inhibitor let go");
        // Let go only after writing: everything is in the file already.
        assert_eq!(
            totals(&s.history()),
            Counters {
                rx: 1_500_000,
                tx: 10_000
            }
        );

        // Asleep: a burst that would read as about 80 MB/s. (It stays within
        // what a gigabit link could carry, so the engine keeps it.)
        c.rx += 100_000_000;
        s.counters(c);
        glib::timeout_future(Duration::from_millis(1200)).await;
        let woke = Instant::now();
        FakeLogind::prepare_for_sleep(manager.signal_emitter(), false)
            .await
            .expect("signal");
        readers
            .recv_timeout(Duration::from_secs(5))
            .expect("the inhibitor taken again");

        // No Tick since the sleep began shows the burst, and three come
        // after the resume.
        let mut after = 0;
        while after < 3 {
            let message = within(5, "a Tick", ticks.next())
                .await
                .expect("stream")
                .expect("message");
            let (rx, ..): (u64, u64, String, String, String, String) =
                message.body().deserialize().expect("Tick");
            assert!(rx < 10_000_000, "a spike of {rx} B/s around the sleep");
            if Instant::now() > woke {
                after += 1;
            }
        }

        let (exit, _) = running.stop();
        assert!(exit.success());
    });
    // After SIGTERM the log is folded into the file, and every byte, the
    // burst included, is in the history.
    let wal = s.data().join("history.sqlite3-wal");
    assert_eq!(
        std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0),
        0,
        "the log is empty"
    );
    assert_eq!(
        totals(&s.history()),
        Counters {
            rx: 101_500_000,
            tx: 10_000
        }
    );
}
