//! What the recorder holds between samples: bytes not written yet, the last
//! ten minutes of speeds, and what the top bar shows. One sample goes in per
//! wake-up; nothing here reads a file or a clock, so traces drive it in tests.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use jiff::tz::TimeZone;
use netglance_core::counters::Counters;
use netglance_core::days::{day_key, local_date};
use netglance_core::engine::{Change, Engine, Step};
use netglance_core::scope::{self, Membership, Scope};
use netglance_core::store::{Pending, Slot};
use netglance_core::units::{self, AutoUnit, Family};

use crate::sources::{Known, Sample};

/// Which speeds the bar shows (the `show` key).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Show {
    Both,
    Down,
    Up,
}

impl Show {
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "both" => Some(Show::Both),
            "down" => Some(Show::Down),
            "up" => Some(Show::Up),
            _ => None,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Show::Both => "both",
            Show::Down => "down",
            Show::Up => "up",
        }
    }
}

/// The `unit` key: automatic, or one unit of the family (0 is kilo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Auto,
    Fixed(usize),
}

impl Unit {
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "auto" => Some(Unit::Auto),
            "kilo" => Some(Unit::Fixed(0)),
            "mega" => Some(Unit::Fixed(1)),
            "giga" => Some(Unit::Fixed(2)),
            _ => None,
        }
    }
}

/// How the bar's text is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Display {
    pub show: Show,
    pub family: Family,
    pub unit: Unit,
}

impl Default for Display {
    fn default() -> Self {
        Self {
            show: Show::Both,
            family: Family::Bytes,
            unit: Unit::Auto,
        }
    }
}

/// One update for the top bar: raw speeds, and the text it shows. A hidden
/// direction has empty strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bar {
    pub rx_bps: u64,
    pub tx_bps: u64,
    pub rx_number: String,
    pub rx_unit: String,
    pub tx_number: String,
    pub tx_unit: String,
}

/// What one sample produced.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// `None` when there is no speed to show: the first sample, or after a suspend.
    pub bar: Option<Bar>,
    pub step: Step,
    /// The interface table was read again: the list may have changed.
    pub refreshed: bool,
}

/// The live buffer keeps this many seconds.
pub const RECENT_SECONDS: i64 = 600;

/// No wall clock before this is believed (2026-01-01 UTC): a machine whose
/// clock battery died wakes up in 1970 or 2000.
pub const CLOCK_FLOOR: i64 = 1_767_225_600;

/// A clock this far behind the newest time already recorded is wrong too.
pub const CLOCK_BACK_LIMIT: i64 = 86_400;

/// Bytes that make a speed, gathered into one wall-clock second.
#[derive(Debug, Clone, PartialEq)]
struct Second {
    utc_s: i64,
    /// Seconds of measurement the bytes cover.
    seconds: f64,
    bytes: BTreeMap<String, Counters>,
}

/// The last ten minutes at one-second steps, per interface, so any scope can
/// be answered. Samples closer together than a second share one step; slower
/// ones leave gaps rather than spikes.
#[derive(Debug, Default)]
pub struct Recent {
    seconds: VecDeque<Second>,
}

impl Recent {
    fn push(&mut self, utc_ms: i64, elapsed: f64, changes: &[Change]) {
        let utc_s = utc_ms.div_euclid(1000);
        if self.seconds.back().is_some_and(|b| utc_s < b.utc_s) {
            // The wall clock went back: the old times no longer line up.
            self.seconds.clear();
        }
        if self.seconds.back().is_none_or(|b| b.utc_s != utc_s) {
            self.seconds.push_back(Second {
                utc_s,
                seconds: 0.0,
                bytes: BTreeMap::new(),
            });
        }
        if let Some(second) = self.seconds.back_mut() {
            second.seconds += elapsed;
            for c in changes.iter().filter(|c| c.in_speed) {
                let sum = second.bytes.entry(c.name.clone()).or_default();
                sum.rx = sum.rx.saturating_add(c.bytes.rx);
                sum.tx = sum.tx.saturating_add(c.bytes.tx);
            }
        }
        while self
            .seconds
            .front()
            .is_some_and(|f| f.utc_s <= utc_s - RECENT_SECONDS)
        {
            self.seconds.pop_front();
        }
    }

    /// Time in milliseconds, received and sent bytes per second, for the
    /// last `seconds` seconds, oldest first.
    pub fn points(
        &self,
        seconds: u32,
        scope: &Scope,
        all: &BTreeSet<String>,
    ) -> Vec<(u64, u64, u64)> {
        let Some(newest) = self.seconds.back().map(|b| b.utc_s) else {
            return Vec::new();
        };
        let from = newest - i64::from(seconds);
        self.seconds
            .iter()
            .filter(|s| s.utc_s > from && s.seconds > 0.0)
            .map(|s| {
                let (rx, tx) = s
                    .bytes
                    .iter()
                    .filter(|(name, _)| scope.covers(name, all))
                    .fold((0u64, 0u64), |(rx, tx), (_, c)| {
                        (rx.saturating_add(c.rx), tx.saturating_add(c.tx))
                    });
                (
                    u64::try_from(s.utc_s.saturating_mul(1000)).unwrap_or(0),
                    (rx as f64 / s.seconds).round() as u64,
                    (tx as f64 / s.seconds).round() as u64,
                )
            })
            .collect()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.seconds.len()
    }
}

pub struct Live {
    engine: Engine,
    tz: TimeZone,
    pending: Pending,
    recent: Recent,
    scope: Scope,
    membership: Membership,
    all: BTreeSet<String>,
    display: Display,
    rx_auto: AutoUnit,
    tx_auto: AutoUnit,
    /// The connection each interface is on now, by UUID.
    networks: BTreeMap<String, String>,
    /// Bytes counted while the clock was plainly wrong, kept without a time
    /// until it is right again.
    held: BTreeMap<Slot, Counters>,
    /// The newest wall-clock time believed so far.
    latest: i64,
    /// The next sample gives no speed: the machine has just resumed.
    skip_speed: bool,
}

impl Live {
    pub fn new(engine: Engine, tz: TimeZone) -> Self {
        Self {
            engine,
            tz,
            pending: Pending::default(),
            recent: Recent::default(),
            scope: Scope::All,
            membership: Membership::default(),
            all: BTreeSet::new(),
            display: Display::default(),
            rx_auto: AutoUnit::new(),
            tx_auto: AutoUnit::new(),
            networks: BTreeMap::new(),
            held: BTreeMap::new(),
            latest: CLOCK_FLOOR,
            skip_speed: false,
        }
    }

    /// The newest time the history holds, so a clock far behind it is caught.
    pub fn set_latest(&mut self, utc_s: i64) {
        self.latest = self.latest.max(utc_s);
    }

    /// Whether bytes are being held because the clock is wrong.
    pub fn clock_wrong(&self) -> bool {
        !self.held.is_empty()
    }

    fn believable(&self, utc_s: i64) -> bool {
        utc_s >= CLOCK_FLOOR && utc_s >= self.latest - CLOCK_BACK_LIMIT
    }

    pub fn set_tz(&mut self, tz: TimeZone) {
        self.tz = tz;
    }

    /// The machine has resumed: the next sample gives no speed, whatever
    /// the clocks say, so the bytes of the sleep never show as a spike.
    pub fn resumed(&mut self) {
        self.skip_speed = true;
    }

    /// Which connection each interface is on from now: interface name to
    /// connection UUID. Bytes are recorded under it.
    pub fn set_networks(&mut self, networks: BTreeMap<String, String>) {
        self.networks = networks;
    }

    /// Bytes counted and not written yet.
    pub fn pending(&self) -> &Pending {
        &self.pending
    }

    /// Forgets the bytes held, once they are written.
    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }

    /// Forgets bytes not written yet that a clear removes: of the named
    /// interfaces (`None`: all), in buckets starting before `before` and on
    /// days before `first_kept_day`.
    pub fn forget_pending(&mut self, names: Option<&[String]>, before: i64, first_kept_day: &str) {
        let hit = |iface: &str| names.is_none_or(|n| n.iter().any(|x| x == iface));
        self.pending
            .buckets
            .retain(|(ts, slot), _| !(*ts < before && hit(&slot.iface)));
        self.pending
            .days
            .retain(|(day, slot), _| !(day.as_str() < first_kept_day && hit(&slot.iface)));
    }

    /// The counters to save, so the next start continues from them.
    pub fn snapshot(&self) -> Vec<netglance_core::engine::Saved> {
        self.engine.snapshot()
    }

    /// The interfaces "All" covers now.
    pub fn all(&self) -> &BTreeSet<String> {
        &self.all
    }

    pub fn scope(&self) -> &Scope {
        &self.scope
    }

    pub fn display(&self) -> Display {
        self.display
    }

    pub fn tz(&self) -> &TimeZone {
        &self.tz
    }

    /// The live buffer for the bar's scope.
    pub fn recent(&self, seconds: u32) -> Vec<(u64, u64, u64)> {
        self.recent.points(seconds, &self.scope, &self.all)
    }

    /// Changes what the bar shows; the automatic unit starts again.
    pub fn set_scope(&mut self, scope: Scope) {
        if scope != self.scope {
            self.scope = scope;
            self.rx_auto = AutoUnit::new();
            self.tx_auto = AutoUnit::new();
        }
    }

    pub fn set_display(&mut self, display: Display) {
        if display.family != self.display.family || display.unit != self.display.unit {
            self.rx_auto = AutoUnit::new();
            self.tx_auto = AutoUnit::new();
        }
        self.display = display;
    }

    /// The user's switches for "All".
    pub fn membership(&self) -> &Membership {
        &self.membership
    }

    /// The user's switches for "All", applied to the interfaces known now.
    pub fn set_membership(&mut self, membership: Membership, known: &[&Known]) {
        self.membership = membership;
        self.all = self.membership.all_of(known.iter().map(|k| &k.iface));
    }

    pub fn step(&mut self, sample: &Sample, known: &[&Known]) -> Outcome {
        if sample.refreshed {
            self.all = self.membership.all_of(known.iter().map(|k| &k.iface));
        }
        let step = self.engine.step(sample.clock, &sample.readings);
        let resumed = std::mem::take(&mut self.skip_speed);
        let utc_s = sample.utc_ms.div_euclid(1000);
        let slots = step.changes.iter().map(|c| {
            let network = self.networks.get(&c.name).cloned();
            (Slot::new(c.name.clone(), network), c.bytes)
        });
        let day = local_date(utc_s, &self.tz).map(day_key);
        match day {
            Some(day) if self.believable(utc_s) => {
                self.latest = self.latest.max(utc_s);
                // Bytes held while the clock was wrong belong to now.
                let held = std::mem::take(&mut self.held);
                for (slot, bytes) in held.into_iter().chain(slots.collect::<Vec<_>>()) {
                    self.pending.add(utc_s, &day, &slot, bytes);
                }
            }
            _ => {
                for (slot, bytes) in slots.collect::<Vec<_>>() {
                    if bytes != Counters::default() {
                        let sum = self.held.entry(slot).or_default();
                        sum.rx = sum.rx.saturating_add(bytes.rx);
                        sum.tx = sum.tx.saturating_add(bytes.tx);
                    }
                }
            }
        }
        if let Some(elapsed) = step.elapsed.filter(|_| !resumed) {
            self.recent.push(sample.utc_ms, elapsed, &step.changes);
        }
        let speed = scope::speed(&step, &self.scope, &self.all).filter(|_| !resumed);
        let bar = speed.map(|speed| {
            let elapsed = step.elapsed.unwrap_or(0.0);
            let family = self.display.family;
            let (rx, tx) = match self.display.unit {
                Unit::Auto => (
                    self.rx_auto.format(speed.rx, family, elapsed),
                    self.tx_auto.format(speed.tx, family, elapsed),
                ),
                Unit::Fixed(level) => (
                    units::fixed(speed.rx, family, level),
                    units::fixed(speed.tx, family, level),
                ),
            };
            let shown = |on: bool, (number, unit): (String, &str)| {
                if on {
                    (number, unit.to_owned())
                } else {
                    (String::new(), String::new())
                }
            };
            let (rx_number, rx_unit) = shown(self.display.show != Show::Up, rx);
            let (tx_number, tx_unit) = shown(self.display.show != Show::Down, tx);
            Bar {
                rx_bps: speed.rx.round() as u64,
                tx_bps: speed.tx.round() as u64,
                rx_number,
                rx_unit,
                tx_number,
                tx_unit,
            }
        });
        Outcome {
            bar,
            step,
            refreshed: sample.refreshed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::Source;
    use crate::trace::Replay;
    use jiff::Timestamp;
    use netglance_core::engine::{Clock, Reading};
    use netglance_core::interfaces::{Interface, Kind};

    fn india() -> TimeZone {
        TimeZone::posix("IST-5:30").expect("zone")
    }

    fn utc(s: &str) -> i64 {
        s.parse::<Timestamp>().expect("time").as_second()
    }

    #[test]
    fn the_mockup_trace_gives_its_bar_strings_and_exact_totals() {
        let mut replay = Replay::open(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/trace-mockup.txt"),
        )
        .expect("trace");
        let mut live = Live::new(Engine::new(replay.boot_id(), Vec::new(), true), india());
        let mut bars = Vec::new();
        for _ in 0..37 {
            let sample = replay.sample().expect("sample");
            bars.push(live.step(&sample, &replay.known()).bar);
        }
        assert!(bars[0].is_none(), "the first sample only sets the start");

        // The strings the mockup shows for the same speeds, from its own rules.
        let expected: Vec<Vec<String>> = include_str!("../../core/fixtures/mockup-format.tsv")
            .lines()
            .map(|l| l.split('\t').map(str::to_owned).collect::<Vec<_>>())
            .filter(|r| r[..3] == ["auto", "si", "trace"])
            .collect();
        assert_eq!(expected.len(), 36);
        for (i, (bar, want)) in bars[1..].iter().zip(&expected).enumerate() {
            let bar = bar.as_ref().expect("a bar");
            assert_eq!(bar.rx_bps.to_string(), want[4], "rx speed {i}");
            assert_eq!(bar.tx_bps.to_string(), want[5], "tx speed {i}");
            assert_eq!(
                [&bar.rx_number, &bar.rx_unit, &bar.tx_number, &bar.tx_unit],
                [&want[6], &want[7], &want[8], &want[9]],
                "bar {i}"
            );
        }

        // Exact totals: per 5-minute bucket, per local day, and the tunnel apart.
        let pending = live.pending();
        let bucket = |at: &str, iface: &str| {
            pending
                .buckets
                .get(&(utc(at), Slot::new(iface, None)))
                .copied()
        };
        let c = |rx, tx| Some(Counters { rx, tx });
        assert_eq!(
            bucket("2026-12-16T08:25:00Z", "wlp0s20f3"),
            c(87_030_000, 3_168_000)
        );
        assert_eq!(
            bucket("2026-12-16T08:30:00Z", "wlp0s20f3"),
            c(11_801_612, 10_957_700)
        );
        assert_eq!(
            bucket("2026-12-16T08:25:00Z", "wg0"),
            c(21_757_500, 792_000)
        );
        assert_eq!(
            bucket("2026-12-16T08:30:00Z", "wg0"),
            c(2_950_403, 2_739_425)
        );
        assert_eq!(pending.buckets.len(), 4, "loopback is not recorded");
        let day = |iface: &str| {
            pending
                .days
                .get(&("2026-12-16".to_owned(), Slot::new(iface, None)))
                .copied()
        };
        assert_eq!(day("wlp0s20f3"), c(98_831_612, 14_125_700));
        assert_eq!(day("wg0"), c(24_707_903, 3_531_425));
        assert_eq!(live.all(), &BTreeSet::from(["wlp0s20f3".to_owned()]));
    }

    fn wifi() -> Known {
        Known {
            iface: Interface {
                name: "wlan0".into(),
                kind: Kind::Wifi,
                physical: true,
                usb: false,
                ifindex: Some(3),
            },
            link_bytes_per_sec: None,
        }
    }

    /// A sample of wlan0 at `ms` on both clocks (boot ahead by `slept_ms`).
    fn at(ms: u64, slept_ms: u64, rx: u64, tx: u64) -> Sample {
        Sample {
            clock: Clock {
                mono_ns: ms * 1_000_000,
                boot_ns: (ms + slept_ms) * 1_000_000,
            },
            utc_ms: 1_797_409_780_000 + (ms + slept_ms) as i64,
            readings: vec![Reading {
                name: "wlan0".into(),
                ifindex: Some(3),
                counters: Counters { rx, tx },
                link_bytes_per_sec: None,
            }],
            refreshed: ms == 0,
        }
    }

    fn live() -> Live {
        Live::new(Engine::new("boot", Vec::new(), true), TimeZone::UTC)
    }

    #[test]
    fn a_late_tick_is_one_step_over_the_time_it_took() {
        let known = wifi();
        let mut live = live();
        live.step(&at(0, 0, 0, 0), &[&known]);
        live.step(&at(1000, 0, 100_000, 10_000), &[&known]);
        let late = live.step(&at(3500, 0, 350_000, 35_000), &[&known]);
        let bar = late.bar.expect("bar");
        assert_eq!((bar.rx_bps, bar.tx_bps), (100_000, 10_000));
        assert_eq!(late.step.elapsed, Some(2.5));
    }

    #[test]
    fn after_a_suspend_bytes_are_kept_and_no_speed_is_shown() {
        let known = wifi();
        let mut live = live();
        live.step(&at(0, 0, 0, 0), &[&known]);
        let woke = live.step(&at(1000, 3_600_000, 5_000_000, 0), &[&known]);
        assert!(woke.bar.is_none());
        let total: u64 = live.pending().days.values().map(|c| c.rx).sum();
        assert_eq!(total, 5_000_000);
    }

    #[test]
    fn show_and_unit_change_the_text_only() {
        let known = wifi();
        let mut live = live();
        live.step(&at(0, 0, 0, 0), &[&known]);
        live.set_display(Display {
            show: Show::Down,
            ..Display::default()
        });
        let bar = live
            .step(&at(1000, 0, 1_234_567, 45_600), &[&known])
            .bar
            .expect("bar");
        assert_eq!(
            (bar.rx_number.as_str(), bar.rx_unit.as_str()),
            ("1.23", "MB/s")
        );
        assert_eq!((bar.tx_number.as_str(), bar.tx_unit.as_str()), ("", ""));
        assert_eq!(bar.tx_bps, 45_600, "the raw speed is still sent");

        live.set_display(Display {
            show: Show::Up,
            family: Family::Bits,
            unit: Unit::Fixed(1),
        });
        let bar = live
            .step(&at(2000, 0, 2_234_567, 91_200), &[&known])
            .bar
            .expect("bar");
        assert_eq!(bar.rx_number, "");
        assert_eq!(
            (bar.tx_number.as_str(), bar.tx_unit.as_str()),
            ("0.36", "Mbit/s")
        );
    }

    #[test]
    fn the_buffer_keeps_ten_minutes_and_merges_quick_samples() {
        let known = wifi();
        let mut live = live();
        live.step(&at(0, 0, 0, 0), &[&known]);
        for s in 1..=700u64 {
            live.step(&at(s * 1000, 0, s * 1000, s * 10), &[&known]);
        }
        assert_eq!(live.recent.len(), 600);
        let all = live.recent(u32::MAX);
        assert_eq!(all.len(), 600);
        assert!(all.iter().all(|p| p.1 == 1000 && p.2 == 10));
        assert_eq!(live.recent(60).len(), 60);
        assert_eq!(
            live.recent(60).last().map(|p| p.0),
            Some(1_797_409_780_000 + 700_000)
        );

        // Two samples in one wall-clock second make one step at their joint speed.
        let base = 701_000;
        live.step(&at(base, 0, 701_000, 7010), &[&known]);
        live.step(&at(base + 400, 0, 702_000, 7020), &[&known]);
        live.step(&at(base + 900, 0, 702_500, 7030), &[&known]);
        let last = *live.recent(1).last().expect("point");
        // 2500 bytes in over 1.9 seconds of measurement, 30 out.
        assert_eq!((last.1, last.2), (1316, 16));
        assert_eq!(live.recent.len(), 600);
    }

    #[test]
    fn bytes_wait_while_the_clock_is_wrong() {
        fn sample(live: &mut Live, known: &Known, ms: u64, utc_ms: i64, rx: u64) {
            let mut s = at(ms, 0, rx, 0);
            s.utc_ms = utc_ms;
            live.step(&s, &[known]);
        }
        let known = wifi();
        let mut live = live();
        // A dead clock battery: 1 January 2000.
        sample(&mut live, &known, 0, 946_684_800_000, 0);
        sample(&mut live, &known, 1000, 946_684_801_000, 7_000);
        sample(&mut live, &known, 2000, 946_684_802_000, 9_000);
        assert!(live.clock_wrong());
        assert!(live.pending().is_empty(), "nothing is given a wrong time");
        // The clock is set: the held bytes land now, with the new ones.
        let now = 1_797_409_800_000;
        sample(&mut live, &known, 3000, now, 10_000);
        assert!(!live.clock_wrong());
        let day: Vec<_> = live.pending().days.iter().collect();
        assert_eq!(day.len(), 1);
        assert_eq!(day[0].0.0, "2026-12-16");
        assert_eq!(day[0].1.rx, 10_000);
        // A jump far back from there is wrong too.
        sample(&mut live, &known, 4000, now - 3 * 86_400_000, 12_000);
        assert!(live.clock_wrong());
    }

    #[test]
    fn the_sample_after_a_resume_gives_no_speed() {
        let known = wifi();
        let mut live = live();
        live.step(&at(0, 0, 0, 0), &[&known]);
        live.step(&at(1000, 0, 1000, 0), &[&known]);
        live.resumed();
        // The clocks did not catch it (a short sleep), the signal did.
        let after = live.step(&at(2000, 0, 900_000_000, 0), &[&known]);
        assert!(after.bar.is_none());
        let next = live.step(&at(3000, 0, 900_001_000, 0), &[&known]);
        assert_eq!(next.bar.expect("bar").rx_bps, 1000);
        let total: u64 = live.pending().days.values().map(|c| c.rx).sum();
        assert_eq!(total, 900_001_000, "the bytes are kept");
        assert!(
            live.recent(60).iter().all(|p| p.1 <= 1000),
            "no spike in the buffer"
        );
    }

    #[test]
    fn the_buffer_answers_for_a_scope() {
        let known = wifi();
        let mut live = live();
        live.step(&at(0, 0, 0, 0), &[&known]);
        live.step(&at(1000, 0, 500, 50), &[&known]);
        assert_eq!(live.recent(10), [(1_797_409_781_000, 500, 50)]);
        live.set_scope(Scope::One("eth0".into()));
        assert_eq!(live.recent(10), [(1_797_409_781_000, 0, 0)]);
    }
}
