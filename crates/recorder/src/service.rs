//! The running recorder without its main loop: samples go into `Live`, and
//! every commit interval the bytes, the counter state, the interfaces and
//! the events are written in one transaction. A crash between commits loses
//! nothing: on the next start the saved counters give the bytes of the gap.

use std::time::Duration;

use jiff::tz::TimeZone;
use netglance_core::days::{day_key, last_days, local_date};
use netglance_core::engine::{Engine, Event};
use netglance_core::interfaces::Role;
use netglance_core::queries::Cover;
use netglance_core::scope::Scope;
use netglance_core::store::{self, Batch, EventRow, IfaceInfo, Store};

use crate::live::{Live, Outcome};
use crate::log;
use crate::sources::Source;

/// Time between commits unless the settings say otherwise.
pub const COMMIT_EVERY: Duration = Duration::from_secs(60);

fn event_row(ts: i64, event: &Event) -> EventRow {
    let (kind, name, detail) = match event {
        Event::Reset { name } => ("reset", name, "the counter went down".to_owned()),
        Event::Wrapped { name } => ("wrapped", name, "the 32-bit counter wrapped".to_owned()),
        Event::Recreated { name } => ("recreated", name, "the interface was made again".to_owned()),
        Event::Dropped { name, rx, tx } => (
            "dropped",
            name,
            format!("{rx} bytes in and {tx} out left out: more than the link could carry"),
        ),
        Event::Gap {
            name,
            rx,
            tx,
            seconds,
        } => (
            "gap",
            name,
            format!(
                "{rx} bytes in and {tx} out while the recorder was not running ({seconds:.0} s)"
            ),
        ),
        Event::SinceBoot { name, rx, tx } => (
            "since-boot",
            name,
            format!("{rx} bytes in and {tx} out since the machine started"),
        ),
    };
    EventRow {
        ts,
        kind: kind.to_owned(),
        iface: Some(name.clone()),
        detail,
    }
}

pub struct Service {
    source: Box<dyn Source>,
    live: Live,
    store: Store,
    /// Events since the last commit.
    events: Vec<EventRow>,
    commit_every: Duration,
    /// Monotonic time of the last successful commit.
    committed_at: Option<u64>,
    /// Monotonic and wall-clock time of the last sample.
    mono_ns: u64,
    utc_s: i64,
    read_failing: bool,
    write_failing: bool,
}

impl Service {
    /// Starts from what the history saved, takes the first sample and
    /// writes the counter state at once, so even a crash in the first
    /// minute loses nothing.
    pub fn start(
        source: Box<dyn Source>,
        store: Store,
        tz: TimeZone,
    ) -> Result<Self, netglance_core::store::Error> {
        let first_run = !store.has_history()?;
        let engine = Engine::new(source.boot_id(), store.saved()?, first_run);
        let mut service = Self {
            source,
            live: Live::new(engine, tz),
            store,
            events: Vec::new(),
            commit_every: COMMIT_EVERY,
            committed_at: None,
            mono_ns: 0,
            utc_s: 0,
            read_failing: false,
            write_failing: false,
        };
        service.wake();
        service.commit();
        Ok(service)
    }

    pub fn live(&self) -> &Live {
        &self.live
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn source(&self) -> &dyn Source {
        self.source.as_ref()
    }

    pub fn set_commit_every(&mut self, every: Duration) {
        self.commit_every = every;
    }

    /// Changes what the bar shows.
    pub fn set_scope(&mut self, scope: Scope) {
        self.live.set_scope(scope);
    }

    /// The bar's scope over the last seven local days, oldest first, with
    /// the bytes not written yet: the card's figures.
    pub fn week(&self) -> Result<Vec<(String, u64, u64)>, store::Error> {
        let Some(today) = local_date(self.utc_s, self.live.tz()) else {
            return Ok(Vec::new());
        };
        let cover = Cover {
            scope: self.live.scope(),
            all: self.live.all(),
            pending: Some(self.live.pending()),
        };
        Ok(self
            .store
            .daily(&last_days(today, 7), cover)?
            .into_iter()
            .map(|(day, c)| (day_key(day), c.rx, c.tx))
            .collect())
    }

    /// One wake-up: one sample, whatever time has passed since the last,
    /// and a commit when one is due.
    pub fn wake(&mut self) -> Option<Outcome> {
        let sample = match self.source.sample() {
            Ok(sample) => sample,
            Err(e) => {
                if !self.read_failing {
                    log::error(&format!("cannot read the network counters: {e}"));
                    self.read_failing = true;
                }
                return None;
            }
        };
        if self.read_failing {
            log::info("reading the network counters works again");
            self.read_failing = false;
        }
        let known = self.source.known();
        let outcome = self.live.step(&sample, &known);
        self.mono_ns = sample.clock.mono_ns;
        self.utc_s = sample.utc_ms.div_euclid(1000);
        for event in &outcome.step.events {
            self.events.push(event_row(self.utc_s, event));
        }
        let due = self.committed_at.is_none_or(|at| {
            self.mono_ns.saturating_sub(at)
                >= u64::try_from(self.commit_every.as_nanos()).unwrap_or(u64::MAX)
        });
        if due && self.committed_at.is_some() {
            self.commit();
        }
        Some(outcome)
    }

    /// Writes everything held in memory. On failure it is all kept, to try
    /// again at the next commit.
    pub fn commit(&mut self) -> bool {
        let ifaces: Vec<IfaceInfo> = self
            .source
            .known()
            .into_iter()
            .filter(|k| k.iface.role() != Role::Ignored)
            .map(|k| IfaceInfo {
                name: k.iface.name.clone(),
                kind: k.iface.kind,
                usb: k.iface.usb,
            })
            .collect();
        let state = self.live.snapshot();
        let batch = Batch {
            now: self.utc_s,
            pending: Some(self.live.pending()),
            state: &state,
            ifaces: &ifaces,
            networks: &[],
            events: &self.events,
        };
        match self.store.commit(&batch) {
            Ok(()) => {
                self.live.clear_pending();
                self.events.clear();
                self.committed_at = Some(self.mono_ns);
                if self.write_failing {
                    log::info("writing the history works again");
                    self.write_failing = false;
                }
                true
            }
            Err(e) => {
                if !self.write_failing {
                    log::error(&format!("cannot write the history: {e}"));
                    self.write_failing = true;
                }
                // Try again after another interval, not at every sample.
                self.committed_at = Some(self.mono_ns);
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Sources;
    use crate::sources::tests::FakeRoot;
    use netglance_core::counters::Counters;

    fn totals(store: &Store) -> Counters {
        store
            .daily_rows()
            .expect("days")
            .iter()
            .fold(Counters::default(), |sum, r| Counters {
                rx: sum.rx + r.bytes.rx,
                tx: sum.tx + r.bytes.tx,
            })
    }

    fn start(root: &FakeRoot) -> Service {
        let store = Store::open(&root.0.join("history.sqlite3")).expect("store");
        let source = Sources::open(&root.0).expect("sources");
        Service::start(Box::new(source), store, TimeZone::UTC).expect("start")
    }

    #[test]
    fn a_crash_between_commits_loses_nothing_and_counts_nothing_twice() {
        let root = FakeRoot::new();
        root.iface("eth0", 2, true).iface("lo", 1, false);
        let mut c = (1_000_000u64, 50_000u64);
        root.counters(&[("eth0", c.0, c.1), ("lo", 9, 9)]);

        let mut service = start(&root);
        for _ in 0..5 {
            c = (c.0 + 10_000, c.1 + 1_000);
            root.counters(&[("eth0", c.0, c.1), ("lo", 9, 9)]);
            service.wake();
        }
        // Killed: nothing after the first commit was written.
        let store_after_crash = Store::open(&root.0.join("history.sqlite3")).expect("store");
        assert_eq!(totals(&store_after_crash), Counters::default());
        drop(store_after_crash);
        drop(service);

        // Traffic while it was down, then a new start and more traffic.
        c = (c.0 + 70_000, c.1 + 7_000);
        root.counters(&[("eth0", c.0, c.1), ("lo", 9, 9)]);
        let mut service = start(&root);
        for _ in 0..5 {
            c = (c.0 + 10_000, c.1 + 1_000);
            root.counters(&[("eth0", c.0, c.1), ("lo", 9, 9)]);
            service.wake();
        }
        assert!(service.commit());
        assert_eq!(
            totals(service.store()),
            Counters {
                rx: 170_000,
                tx: 17_000
            }
        );
        let gap = service.store().events().expect("events");
        assert!(
            gap.iter()
                .any(|e| e.kind == "gap" && e.iface.as_deref() == Some("eth0"))
        );
    }

    #[test]
    fn the_first_run_counts_nothing_before_it_started() {
        let root = FakeRoot::new();
        root.iface("eth0", 2, true);
        root.counters(&[("eth0", 5_000_000, 500_000)]);
        let mut service = start(&root);
        root.counters(&[("eth0", 5_000_100, 500_010)]);
        service.wake();
        service.commit();
        assert_eq!(totals(service.store()), Counters { rx: 100, tx: 10 });
        assert!(service.store().has_history().expect("history"));
    }

    #[test]
    fn commits_follow_the_interval() {
        let root = FakeRoot::new();
        root.iface("eth0", 2, true);
        root.counters(&[("eth0", 0, 0)]);
        let mut service = start(&root);
        service.set_commit_every(Duration::from_millis(150));
        root.counters(&[("eth0", 100, 1)]);
        service.wake();
        assert_eq!(totals(service.store()).rx, 0, "not due yet");
        std::thread::sleep(Duration::from_millis(200));
        root.counters(&[("eth0", 300, 3)]);
        service.wake();
        assert_eq!(totals(service.store()).rx, 300, "due: written");
        assert!(service.live().pending().is_empty());
    }
}
