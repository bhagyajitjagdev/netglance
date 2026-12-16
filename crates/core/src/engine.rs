//! Turns successive counter readings into bytes for the totals and into
//! per-interface speeds, by the rules in `overview.md` section 5 and the
//! continuity cases of storage 2.3:
//!
//! - Differences are taken per interface, never on sums.
//! - A counter that went down was reset: its new value is counted, unless the
//!   drop fits a 32-bit counter wrapping.
//! - A changed interface index means the interface was made again: its whole
//!   counter is counted.
//! - A jump no link could carry is dropped and reported.
//! - An interface seen for the first time adds its bytes to the totals but
//!   nothing to that interval's speed.
//! - Across a suspend the bytes are kept and no speed is given.
//! - On start, a saved counter from the same boot gives the bytes of the gap;
//!   one from another boot means the whole counter is traffic since boot; and
//!   on the very first run nothing is counted.
//!
//! Time comes in as two clocks read together: `CLOCK_MONOTONIC`, which stops
//! during suspend, gives the speed; `CLOCK_BOOTTIME`, which does not, caps
//! what a link could have carried.

use std::collections::BTreeMap;

use crate::counters::Counters;

/// Both clocks, in nanoseconds, read at the same moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    pub mono_ns: u64,
    pub boot_ns: u64,
}

/// One interface's counters at one moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    pub name: String,
    pub ifindex: Option<u32>,
    pub counters: Counters,
    /// The link's speed in bytes per second, when the kernel knows it.
    pub link_bytes_per_sec: Option<u64>,
}

/// The last counter seen for an interface, kept between runs so a restart
/// neither loses nor counts twice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub name: String,
    pub boot_id: String,
    pub ifindex: Option<u32>,
    pub counters: Counters,
    pub boot_ns: u64,
}

/// Something unusual the engine did, worth one journal line or event row.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A counter went down: counted from zero.
    Reset { name: String },
    /// A counter wrapped at 2^32.
    Wrapped { name: String },
    /// The interface index changed: the interface was made again.
    Recreated { name: String },
    /// A jump no link could carry was dropped.
    Dropped { name: String, rx: u64, tx: u64 },
    /// Traffic while the recorder was not running, in the same boot.
    Gap {
        name: String,
        rx: u64,
        tx: u64,
        seconds: f64,
    },
    /// Traffic since boot, counted on the first reading after a reboot.
    SinceBoot { name: String, rx: u64, tx: u64 },
}

/// What one interface contributed in one step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub name: String,
    /// Bytes to add to the totals.
    pub bytes: Counters,
    /// Whether these bytes belong to this interval and may make a speed.
    pub in_speed: bool,
}

/// The result of one step.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// Seconds since the previous reading on the monotonic clock, or `None`
    /// when there is no speed to give: the first reading, or after a suspend.
    pub elapsed: Option<f64>,
    pub suspended: bool,
    pub changes: Vec<Change>,
    pub events: Vec<Event>,
}

/// 100 Gbit/s: the ceiling when the link's own speed is unknown (Wi-Fi).
pub const DEFAULT_CAP_BYTES_PER_SEC: u64 = 12_500_000_000;
/// A boot clock running this much ahead of the monotonic one means a suspend.
const SUSPEND_SLACK_NS: u64 = 500_000_000;
const WRAP: u64 = 1 << 32;
/// Only a counter in the top quarter of the 32-bit range is taken to have
/// wrapped; a drop from anywhere else is a reset.
const WRAP_ZONE: u64 = 3 << 30;

#[derive(Debug, Clone, Copy)]
struct Last {
    ifindex: Option<u32>,
    counters: Counters,
}

pub struct Engine {
    boot_id: String,
    first_run: bool,
    steps: u64,
    clock: Option<Clock>,
    last: BTreeMap<String, Last>,
    saved: BTreeMap<String, Saved>,
}

enum Diff {
    Normal(u64),
    Wrapped(u64),
    Reset(u64),
}

fn diff(prev: u64, cur: u64) -> Diff {
    if cur >= prev {
        Diff::Normal(cur - prev)
    } else if (WRAP_ZONE..WRAP).contains(&prev) {
        Diff::Wrapped(WRAP - prev + cur)
    } else {
        Diff::Reset(cur)
    }
}

/// The most bytes a link could carry in `seconds`, both directions alike.
fn cap(reading: &Reading, seconds: f64) -> f64 {
    let rate = reading
        .link_bytes_per_sec
        .filter(|&r| r > 0)
        .map(|r| r.saturating_mul(2))
        .unwrap_or(DEFAULT_CAP_BYTES_PER_SEC) as f64;
    rate * seconds.max(1.0)
}

fn secs(ns: u64) -> f64 {
    ns as f64 / 1e9
}

impl Engine {
    /// `saved` is what the last run left; `first_run` is true only when no
    /// run has ever saved anything.
    pub fn new(boot_id: impl Into<String>, saved: Vec<Saved>, first_run: bool) -> Self {
        Self {
            boot_id: boot_id.into(),
            first_run,
            steps: 0,
            clock: None,
            last: BTreeMap::new(),
            saved: saved.into_iter().map(|s| (s.name.clone(), s)).collect(),
        }
    }

    pub fn step(&mut self, clock: Clock, readings: &[Reading]) -> Step {
        let (elapsed, suspended, boot_elapsed) = match self.clock {
            Some(prev) => {
                let mono = clock.mono_ns.saturating_sub(prev.mono_ns);
                let boot = clock.boot_ns.saturating_sub(prev.boot_ns);
                let suspended = boot.saturating_sub(mono) > SUSPEND_SLACK_NS;
                let elapsed = (!suspended && mono > 0).then(|| secs(mono));
                (elapsed, suspended, secs(boot))
            }
            None => (None, false, 0.0),
        };
        let first_step = self.steps == 0;
        let mut changes = Vec::new();
        let mut events = Vec::new();

        for r in readings {
            let cur = r.counters;
            let (bytes, in_speed) = match self.last.get(&r.name) {
                Some(last)
                    if last.ifindex.is_some()
                        && r.ifindex.is_some()
                        && last.ifindex != r.ifindex =>
                {
                    events.push(Event::Recreated {
                        name: r.name.clone(),
                    });
                    (self.checked(r, cur, boot_elapsed, &mut events), true)
                }
                Some(last) => {
                    let mut wrapped = false;
                    let mut reset = false;
                    let mut one = |prev: u64, now: u64| match diff(prev, now) {
                        Diff::Normal(d) => d,
                        Diff::Wrapped(d) => {
                            wrapped = true;
                            d
                        }
                        Diff::Reset(d) => {
                            reset = true;
                            d
                        }
                    };
                    let d = Counters {
                        rx: one(last.counters.rx, cur.rx),
                        tx: one(last.counters.tx, cur.tx),
                    };
                    if wrapped {
                        events.push(Event::Wrapped {
                            name: r.name.clone(),
                        });
                    }
                    if reset {
                        events.push(Event::Reset {
                            name: r.name.clone(),
                        });
                    }
                    (self.checked(r, d, boot_elapsed, &mut events), true)
                }
                None => (self.first_sight(r, clock, first_step, &mut events), false),
            };
            changes.push(Change {
                name: r.name.clone(),
                bytes,
                in_speed: in_speed && elapsed.is_some(),
            });
            self.last.insert(
                r.name.clone(),
                Last {
                    ifindex: r.ifindex,
                    counters: cur,
                },
            );
        }

        self.clock = Some(clock);
        self.steps += 1;
        Step {
            elapsed,
            suspended,
            changes,
            events,
        }
    }

    /// The first reading of an interface in this run.
    fn first_sight(
        &mut self,
        r: &Reading,
        clock: Clock,
        first_step: bool,
        events: &mut Vec<Event>,
    ) -> Counters {
        let cur = r.counters;
        let since_boot = secs(clock.boot_ns);
        match self.saved.remove(&r.name) {
            Some(s) if s.boot_id == self.boot_id && s.ifindex == r.ifindex => {
                let d = Counters {
                    rx: match diff(s.counters.rx, cur.rx) {
                        Diff::Normal(d) | Diff::Wrapped(d) | Diff::Reset(d) => d,
                    },
                    tx: match diff(s.counters.tx, cur.tx) {
                        Diff::Normal(d) | Diff::Wrapped(d) | Diff::Reset(d) => d,
                    },
                };
                let seconds = secs(clock.boot_ns.saturating_sub(s.boot_ns));
                let d = self.checked(r, d, seconds, events);
                if d != Counters::default() {
                    events.push(Event::Gap {
                        name: r.name.clone(),
                        rx: d.rx,
                        tx: d.tx,
                        seconds,
                    });
                }
                d
            }
            Some(s) if s.boot_id == self.boot_id => {
                // Made again while the recorder was not running.
                events.push(Event::Recreated {
                    name: r.name.clone(),
                });
                self.checked(r, cur, since_boot, events)
            }
            Some(_) => {
                let d = self.checked(r, cur, since_boot, events);
                events.push(Event::SinceBoot {
                    name: r.name.clone(),
                    rx: d.rx,
                    tx: d.tx,
                });
                d
            }
            None if self.first_run && first_step => Counters::default(),
            None => self.checked(r, cur, since_boot, events),
        }
    }

    /// Drops a change no link could have carried in `seconds`.
    fn checked(&self, r: &Reading, d: Counters, seconds: f64, events: &mut Vec<Event>) -> Counters {
        let limit = cap(r, seconds);
        if d.rx as f64 > limit || d.tx as f64 > limit {
            events.push(Event::Dropped {
                name: r.name.clone(),
                rx: d.rx,
                tx: d.tx,
            });
            Counters::default()
        } else {
            d
        }
    }

    /// What to save, in the same commit as the totals these readings made.
    pub fn snapshot(&self) -> Vec<Saved> {
        let boot_ns = self.clock.map(|c| c.boot_ns).unwrap_or(0);
        self.last
            .iter()
            .map(|(name, last)| Saved {
                name: name.clone(),
                boot_id: self.boot_id.clone(),
                ifindex: last.ifindex,
                counters: last.counters,
                boot_ns,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000_000_000;

    fn at(seconds: f64) -> Clock {
        let ns = (seconds * 1e9) as u64;
        Clock {
            mono_ns: ns,
            boot_ns: ns + 1000 * S,
        }
    }

    fn read(name: &str, ifindex: u32, rx: u64, tx: u64) -> Reading {
        Reading {
            name: name.into(),
            ifindex: Some(ifindex),
            counters: Counters { rx, tx },
            link_bytes_per_sec: None,
        }
    }

    fn bytes(step: &Step, name: &str) -> (u64, u64, bool) {
        let c = step
            .changes
            .iter()
            .find(|c| c.name == name)
            .expect("change");
        (c.bytes.rx, c.bytes.tx, c.in_speed)
    }

    /// An engine that has already taken its first reading.
    fn started(readings: &[Reading]) -> Engine {
        let mut e = Engine::new("boot-a", Vec::new(), false);
        e.step(at(0.0), readings);
        e
    }

    #[test]
    fn steady_traffic_counts_the_differences() {
        let mut e = started(&[read("wlan0", 3, 1000, 500)]);
        let s = e.step(at(1.0), &[read("wlan0", 3, 6000, 700)]);
        assert_eq!(bytes(&s, "wlan0"), (5000, 200, true));
        assert_eq!(s.elapsed, Some(1.0));
        assert!(s.events.is_empty());
    }

    #[test]
    fn a_counter_going_down_is_a_reset_counted_from_zero() {
        let mut e = started(&[read("eth0", 2, 5_000_000_000, 900)]);
        let s = e.step(at(1.0), &[read("eth0", 2, 300, 950)]);
        assert_eq!(bytes(&s, "eth0"), (300, 50, true));
        assert_eq!(
            s.events,
            [Event::Reset {
                name: "eth0".into()
            }]
        );
    }

    #[test]
    fn a_changed_interface_index_counts_the_whole_new_counter() {
        let mut e = started(&[read("usb0", 5, 9000, 9000)]);
        let s = e.step(at(1.0), &[read("usb0", 6, 1200, 300)]);
        assert_eq!(bytes(&s, "usb0"), (1200, 300, true));
        assert_eq!(
            s.events,
            [Event::Recreated {
                name: "usb0".into()
            }]
        );
    }

    #[test]
    fn a_32_bit_counter_wrapping_is_counted_across_the_wrap() {
        let near_top = (1u64 << 32) - 1000;
        let mut e = started(&[read("eth0", 2, near_top, 0)]);
        let s = e.step(at(1.0), &[read("eth0", 2, 500, 0)]);
        assert_eq!(bytes(&s, "eth0"), (1500, 0, true));
        assert_eq!(
            s.events,
            [Event::Wrapped {
                name: "eth0".into()
            }]
        );
    }

    #[test]
    fn a_jump_no_link_could_carry_is_dropped_and_reported() {
        let mut e = started(&[read("wlan0", 3, 1000, 1000)]);
        // About 16 EiB in one second: a reset read as a wrap would look like this.
        let s = e.step(at(1.0), &[read("wlan0", 3, u64::MAX, 1100)]);
        assert_eq!(bytes(&s, "wlan0"), (0, 0, true));
        assert!(matches!(s.events[0], Event::Dropped { .. }));
        // It carries on from the new value.
        let s = e.step(at(2.0), &[read("wlan0", 3, u64::MAX, 1200)]);
        assert_eq!(bytes(&s, "wlan0"), (0, 100, true));
    }

    #[test]
    fn the_cap_follows_the_links_own_speed_when_known() {
        let mut slow = read("eth0", 2, 0, 0);
        slow.link_bytes_per_sec = Some(12_500_000); // 100 Mbit/s
        let mut e = started(&[slow.clone()]);
        slow.counters = Counters {
            rx: 30_000_000,
            tx: 0,
        }; // more than twice the link in 1 s
        let s = e.step(at(1.0), &[slow]);
        assert_eq!(bytes(&s, "eth0"), (0, 0, true));
    }

    #[test]
    fn a_new_interface_adds_bytes_but_no_speed() {
        let mut e = started(&[read("wlan0", 3, 100, 100)]);
        let s = e.step(
            at(1.0),
            &[read("wlan0", 3, 200, 200), read("usb0", 9, 4000, 50)],
        );
        assert_eq!(bytes(&s, "usb0"), (4000, 50, false));
        assert_eq!(bytes(&s, "wlan0"), (100, 100, true));
        let s = e.step(
            at(2.0),
            &[read("wlan0", 3, 300, 300), read("usb0", 9, 5000, 60)],
        );
        assert_eq!(bytes(&s, "usb0"), (1000, 10, true));
    }

    #[test]
    fn a_late_tick_divides_by_the_time_that_passed() {
        let mut e = started(&[read("wlan0", 3, 0, 0)]);
        let s = e.step(at(2.5), &[read("wlan0", 3, 5000, 0)]);
        assert_eq!(s.elapsed, Some(2.5));
        assert_eq!(bytes(&s, "wlan0"), (5000, 0, true));
    }

    #[test]
    fn across_a_suspend_bytes_are_kept_and_no_speed_is_given() {
        let mut e = started(&[read("wlan0", 3, 0, 0)]);
        // One second on the monotonic clock, an hour on the boot clock.
        let after = Clock {
            mono_ns: S,
            boot_ns: 1000 * S + 3600 * S,
        };
        let s = e.step(after, &[read("wlan0", 3, 8000, 100)]);
        assert!(s.suspended);
        assert_eq!(s.elapsed, None);
        assert_eq!(bytes(&s, "wlan0"), (8000, 100, false));
    }

    #[test]
    fn a_restart_in_the_same_boot_counts_the_gap() {
        let saved = vec![Saved {
            name: "wlan0".into(),
            boot_id: "boot-a".into(),
            ifindex: Some(3),
            counters: Counters { rx: 1000, tx: 100 },
            boot_ns: 500 * S,
        }];
        let mut e = Engine::new("boot-a", saved, false);
        let s = e.step(at(0.0), &[read("wlan0", 3, 51_000, 2_100)]);
        assert_eq!(bytes(&s, "wlan0"), (50_000, 2_000, false));
        assert!(matches!(
            s.events[0],
            Event::Gap {
                rx: 50_000,
                tx: 2_000,
                ..
            }
        ));
    }

    #[test]
    fn a_restart_after_a_reboot_counts_the_whole_counter() {
        let saved = vec![Saved {
            name: "wlan0".into(),
            boot_id: "boot-old".into(),
            ifindex: Some(3),
            counters: Counters {
                rx: 99_000_000,
                tx: 99_000_000,
            },
            boot_ns: 50_000 * S,
        }];
        let mut e = Engine::new("boot-a", saved, false);
        let s = e.step(at(0.0), &[read("wlan0", 3, 7000, 800)]);
        assert_eq!(bytes(&s, "wlan0"), (7000, 800, false));
        assert!(matches!(
            s.events[0],
            Event::SinceBoot {
                rx: 7000,
                tx: 800,
                ..
            }
        ));
    }

    #[test]
    fn made_again_while_not_running_counts_the_whole_counter() {
        let saved = vec![Saved {
            name: "usb0".into(),
            boot_id: "boot-a".into(),
            ifindex: Some(5),
            counters: Counters {
                rx: 9_000_000,
                tx: 9_000_000,
            },
            boot_ns: 500 * S,
        }];
        let mut e = Engine::new("boot-a", saved, false);
        let s = e.step(at(0.0), &[read("usb0", 8, 300, 40)]);
        assert_eq!(bytes(&s, "usb0"), (300, 40, false));
        assert_eq!(
            s.events,
            [Event::Recreated {
                name: "usb0".into()
            }]
        );
    }

    #[test]
    fn the_first_run_ever_counts_nothing_at_first() {
        let mut e = Engine::new("boot-a", Vec::new(), true);
        let s = e.step(at(0.0), &[read("wlan0", 3, 742_000_000, 158_000_000)]);
        assert_eq!(bytes(&s, "wlan0"), (0, 0, false));
        // An interface that appears later in that first run is new: it counts.
        let s = e.step(
            at(1.0),
            &[
                read("wlan0", 3, 742_000_100, 158_000_000),
                read("usb0", 9, 500, 0),
            ],
        );
        assert_eq!(bytes(&s, "wlan0"), (100, 0, true));
        assert_eq!(bytes(&s, "usb0"), (500, 0, false));
    }

    #[test]
    fn a_later_run_counts_an_interface_with_no_saved_counter() {
        let mut e = Engine::new("boot-a", Vec::new(), false);
        let s = e.step(at(0.0), &[read("usb0", 9, 2500, 100)]);
        assert_eq!(bytes(&s, "usb0"), (2500, 100, false));
    }

    #[test]
    fn an_interface_that_leaves_and_comes_back_continues() {
        let mut e = started(&[read("wlan0", 3, 0, 0), read("usb0", 9, 100, 0)]);
        e.step(at(1.0), &[read("wlan0", 3, 10, 0)]);
        let s = e.step(at(2.0), &[read("wlan0", 3, 20, 0), read("usb0", 9, 150, 0)]);
        assert_eq!(bytes(&s, "usb0"), (50, 0, true));
    }

    #[test]
    fn the_snapshot_holds_the_last_counters_and_boot() {
        let mut e = started(&[read("wlan0", 3, 10, 20)]);
        e.step(at(4.0), &[read("wlan0", 3, 30, 40)]);
        let snap = e.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].counters, Counters { rx: 30, tx: 40 });
        assert_eq!(snap[0].boot_id, "boot-a");
        assert_eq!(snap[0].ifindex, Some(3));
        assert_eq!(snap[0].boot_ns, at(4.0).boot_ns);
    }

    #[test]
    fn the_first_reading_of_a_run_gives_no_speed() {
        let mut e = Engine::new("boot-a", Vec::new(), false);
        let s = e.step(at(0.0), &[read("wlan0", 3, 10, 10)]);
        assert_eq!(s.elapsed, None);
        assert!(s.changes.iter().all(|c| !c.in_speed));
    }
}
