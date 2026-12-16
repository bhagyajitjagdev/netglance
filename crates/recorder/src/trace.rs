//! The `NETGLANCE_TRACE` hook: counters replayed from a text file instead of
//! read from the kernel, for repeatable totals and for the top bar's width
//! test. Each wake-up takes the next sample, so a running recorder replays
//! at its own interval; once the file ends, the counters stay where they
//! were and time goes on, as if the traffic had stopped.
//!
//! ```text
//! # comment
//! boot BOOT_ID
//! iface NAME KIND physical|virtual IFINDEX [usb]
//! at MONO_MS BOOT_MS UTC_MS NAME=RX,TX ...
//! ```
//!
//! `KIND` is a key from `Kind::key` (`wifi`, `ethernet`, `wireguard`, ...).
//! An `iface` line may come again later, with a new index for example: the
//! next sample then reads as a refreshed table.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use netglance_core::counters::Counters;
use netglance_core::engine::Clock;
use netglance_core::interfaces::{Interface, Kind};

use crate::sources::{self, Known, Sample, Source};

/// Names the trace file to replay.
pub const TRACE: &str = "NETGLANCE_TRACE";

#[derive(Debug, Clone, PartialEq)]
enum Line {
    Iface(Known),
    At {
        clock: Clock,
        utc_ms: i64,
        counters: BTreeMap<String, Counters>,
    },
}

/// Where the trace ended, to carry time on from there.
#[derive(Debug, Clone)]
struct End {
    real: Clock,
    clock: Clock,
    utc_ms: i64,
    counters: BTreeMap<String, Counters>,
}

pub struct Replay {
    boot_id: String,
    known: BTreeMap<String, Known>,
    lines: Vec<Line>,
    next: usize,
    end: Option<End>,
    /// No sample served yet: the first one reads as a refreshed table.
    fresh: bool,
}

fn bad(n: usize, what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("trace line {n}: {what}"),
    )
}

fn parse_line(n: usize, line: &str) -> io::Result<Option<Line>> {
    let mut words = line.split_whitespace();
    let number = |w: Option<&str>, what: &str| -> io::Result<u64> {
        w.and_then(|w| w.parse().ok())
            .ok_or_else(|| bad(n, &format!("expected {what}")))
    };
    match words.next() {
        None => Ok(None),
        Some(w) if w.starts_with('#') => Ok(None),
        Some("boot") => Ok(None),
        Some("iface") => {
            let name = words.next().ok_or_else(|| bad(n, "expected a name"))?;
            let kind = words
                .next()
                .and_then(Kind::from_key)
                .ok_or_else(|| bad(n, "expected a kind"))?;
            let physical = match words.next() {
                Some("physical") => true,
                Some("virtual") => false,
                _ => return Err(bad(n, "expected physical or virtual")),
            };
            let ifindex = u32::try_from(number(words.next(), "an interface index")?)
                .map_err(|_| bad(n, "interface index too large"))?;
            let usb = match words.next() {
                None => false,
                Some("usb") => true,
                Some(_) => return Err(bad(n, "expected usb or nothing")),
            };
            Ok(Some(Line::Iface(Known {
                iface: Interface {
                    name: name.to_owned(),
                    kind,
                    physical,
                    usb,
                    ifindex: Some(ifindex),
                },
                link_bytes_per_sec: None,
            })))
        }
        Some("at") => {
            let mono_ms = number(words.next(), "a monotonic time")?;
            let boot_ms = number(words.next(), "a boot time")?;
            let utc_ms = i64::try_from(number(words.next(), "a UTC time")?)
                .map_err(|_| bad(n, "UTC time too large"))?;
            let mut counters = BTreeMap::new();
            for word in words {
                let (name, pair) = word
                    .split_once('=')
                    .ok_or_else(|| bad(n, "expected NAME=RX,TX"))?;
                let (rx, tx) = pair
                    .split_once(',')
                    .and_then(|(rx, tx)| Some((rx.parse().ok()?, tx.parse().ok()?)))
                    .ok_or_else(|| bad(n, "expected NAME=RX,TX"))?;
                counters.insert(name.to_owned(), Counters { rx, tx });
            }
            Ok(Some(Line::At {
                clock: Clock {
                    mono_ns: mono_ms.saturating_mul(1_000_000),
                    boot_ns: boot_ms.saturating_mul(1_000_000),
                },
                utc_ms,
                counters,
            }))
        }
        Some(other) => Err(bad(n, &format!("unknown line {other:?}"))),
    }
}

impl Replay {
    pub fn open(path: &Path) -> io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> io::Result<Self> {
        let mut boot_id = None;
        let mut lines = Vec::new();
        for (i, line) in text.lines().enumerate() {
            if let Some(id) = line.trim().strip_prefix("boot ") {
                boot_id = Some(id.trim().to_owned());
            }
            if let Some(parsed) = parse_line(i + 1, line)? {
                lines.push(parsed);
            }
        }
        if !lines.iter().any(|l| matches!(l, Line::At { .. })) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the trace has no samples",
            ));
        }
        let mut replay = Self {
            boot_id: boot_id.unwrap_or_else(|| "trace".to_owned()),
            known: BTreeMap::new(),
            lines,
            next: 0,
            end: None,
            fresh: true,
        };
        // The interfaces declared before the first sample are known at once.
        while let Some(Line::Iface(known)) = replay.lines.get(replay.next) {
            replay.known.insert(known.iface.name.clone(), known.clone());
            replay.next += 1;
        }
        Ok(replay)
    }

    fn readings(
        &self,
        counters: &BTreeMap<String, Counters>,
    ) -> Vec<netglance_core::engine::Reading> {
        sources::readings(counters, &self.known)
    }
}

impl Source for Replay {
    fn sample(&mut self) -> io::Result<Sample> {
        let mut refreshed = std::mem::take(&mut self.fresh);
        while let Some(line) = self.lines.get(self.next) {
            self.next += 1;
            match line {
                Line::Iface(known) => {
                    self.known.insert(known.iface.name.clone(), known.clone());
                    refreshed = true;
                }
                Line::At {
                    clock,
                    utc_ms,
                    counters,
                } => {
                    let (clock, utc_ms, counters) = (*clock, *utc_ms, counters.clone());
                    let at_end = !self.lines[self.next..]
                        .iter()
                        .any(|l| matches!(l, Line::At { .. }));
                    if at_end {
                        self.end = Some(End {
                            real: sources::clock(),
                            clock,
                            utc_ms,
                            counters: counters.clone(),
                        });
                    }
                    return Ok(Sample {
                        clock,
                        utc_ms,
                        readings: self.readings(&counters),
                        refreshed,
                    });
                }
            }
        }
        // Past the end: the same counters, with time carried on.
        let end = self
            .end
            .clone()
            .ok_or_else(|| io::Error::other("the trace ended without a sample"))?;
        let now = sources::clock();
        let mono = now.mono_ns.saturating_sub(end.real.mono_ns);
        let boot = now.boot_ns.saturating_sub(end.real.boot_ns);
        Ok(Sample {
            clock: Clock {
                mono_ns: end.clock.mono_ns + mono,
                boot_ns: end.clock.boot_ns + boot,
            },
            utc_ms: end.utc_ms + i64::try_from(mono / 1_000_000).unwrap_or(0),
            readings: self.readings(&end.counters),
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
        false
    }

    /// A traced interface is up while the trace knows it.
    fn is_up(&self, name: &str) -> bool {
        self.known.contains_key(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: &str = "\
# two samples
boot abc
iface eth0 ethernet physical 2
iface lo loopback virtual 1
at 0 0 1000 eth0=10,1 lo=5,5
at 1000 1000 2000 eth0=30,4 lo=9,9
";

    #[test]
    fn samples_come_in_order_and_loopback_is_left_out() {
        let mut r = Replay::parse(SMALL).expect("parse");
        assert_eq!(r.boot_id(), "abc");
        let a = r.sample().expect("first");
        assert!(a.refreshed);
        assert_eq!(a.utc_ms, 1000);
        assert_eq!(a.readings.len(), 1);
        assert_eq!(a.readings[0].counters, Counters { rx: 10, tx: 1 });
        let b = r.sample().expect("second");
        assert!(!b.refreshed);
        assert_eq!(b.clock.mono_ns, 1_000_000_000);
        assert_eq!(b.readings[0].counters, Counters { rx: 30, tx: 4 });
    }

    #[test]
    fn after_the_end_time_goes_on_and_the_counters_stay() {
        let mut r = Replay::parse(SMALL).expect("parse");
        r.sample().expect("first");
        let last = r.sample().expect("second");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let after = r.sample().expect("after");
        assert!(after.clock.mono_ns >= last.clock.mono_ns + 20_000_000);
        assert!(after.utc_ms >= last.utc_ms + 20);
        assert_eq!(after.readings, last.readings);
    }

    #[test]
    fn a_new_iface_line_refreshes_the_table() {
        let text = format!("{SMALL}iface eth0 ethernet physical 7\nat 2000 2000 3000 eth0=0,0\n");
        let mut r = Replay::parse(&text).expect("parse");
        r.sample().expect("first");
        r.sample().expect("second");
        let c = r.sample().expect("third");
        assert!(c.refreshed);
        assert_eq!(c.readings[0].ifindex, Some(7));
    }

    #[test]
    fn mistakes_name_their_line() {
        for (text, line) in [
            ("at 0 0 1 eth0=1\n", 1),
            ("iface eth0 ethernet sideways 2\nat 0 0 0\n", 1),
            ("# fine\nat 0 x 0\n", 2),
            ("\n\nmystery\n", 3),
        ] {
            let err = Replay::parse(text).err().expect("an error");
            assert!(
                err.to_string().contains(&format!("line {line}")),
                "{text:?}: {err}"
            );
        }
        assert!(Replay::parse("# nothing\n").is_err());
    }
}
