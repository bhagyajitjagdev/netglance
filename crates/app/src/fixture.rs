//! The mockup's fixed usage (the script of `ui-mockup.html`), for window
//! dumps and tests: 350 days of 2026 per network, "today" being Wednesday
//! 16 December 2026 at 14:02, made by the same seeded generator so every
//! figure matches the mockup's screens.

use jiff::civil::{Date, date};

const G: f64 = 1e9;
/// Days in the fixture: 1 January to 16 December 2026.
pub const DAYS: usize = 350;
/// The fixture's first day.
pub const FIRST: Date = date(2026, 1, 1);
/// The fixture's today.
pub const TODAY: Date = date(2026, 12, 16);
/// Its hour now: 14:02.
pub const NOW_HOUR: u8 = 14;

/// Today's traffic shape, hour by hour up to now (the mockup's HW and HU).
const HOUR_DOWN: [f64; 15] = [
    0.2, 0.1, 0.05, 0.05, 0.05, 0.1, 0.4, 1.2, 2.2, 1.6, 1.1, 2.8, 1.9, 1.4, 0.9,
];
const HOUR_UP: [f64; 15] = [
    0.1, 0.1, 0.05, 0.05, 0.05, 0.2, 0.5, 0.9, 1.4, 2.6, 1.2, 1.1, 2.4, 1.6, 0.7,
];

/// The mockup's live trace (TRACE), in bytes a second; the window's "Now"
/// shows its twelfth step.
pub const TRACE: [(f64, f64); 36] = [
    (38e3, 12e3),
    (52e3, 9e3),
    (41e3, 15e3),
    (310e3, 22e3),
    (1.24e6, 48e3),
    (6.8e6, 112e3),
    (12.3e6, 456e3),
    (14.1e6, 470e3),
    (13.6e6, 440e3),
    (12.9e6, 452e3),
    (11.7e6, 431e3),
    (9.4e6, 388e3),
    (3.1e6, 140e3),
    (640e3, 60e3),
    (300e3, 31e3),
    (280e3, 28e3),
    (120e3, 22e3),
    (64e3, 18e3),
    (45e3, 14e3),
    (0.0, 0.0),
    (512.0, 300.0),
    (2.1e3, 1.4e3),
    (36e3, 11e3),
    (88e3, 640e3),
    (110e3, 1.42e6),
    (96e3, 1.38e6),
    (104e3, 1.51e6),
    (1.9e6, 1.47e6),
    (2.3e6, 1.4e6),
    (2.2e6, 1.36e6),
    (2.4e6, 1.44e6),
    (2e6, 220e3),
    (410e3, 64e3),
    (72e3, 19e3),
    (44e3, 12e3),
    (39e3, 10e3),
];

/// The networks of the fixture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Net {
    Wifi,
    Ethernet,
    Vpn,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Day {
    wifi: (f64, f64),
    eth: (f64, f64),
    vpn: (f64, f64),
}

/// The mockup's generator (mulberry32), seeded with 20261216.
struct Random(u32);

impl Random {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6D2B_79F5);
        let s = self.0;
        let mut t = (s ^ (s >> 15)).wrapping_mul(1 | s);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }
}

pub struct Fixture {
    days: Vec<Day>,
}

impl Default for Fixture {
    fn default() -> Self {
        Self::new()
    }
}

impl Fixture {
    pub fn new() -> Self {
        let mut rnd = Random(20_261_216);
        let mut days: Vec<Day> = (0..DAYS)
            .map(|i| {
                let weekday = FIRST
                    .checked_add(jiff::Span::new().days(i as i64))
                    .map(|d| d.weekday().to_sunday_zero_offset())
                    .unwrap_or(0);
                let weekend = weekday == 0 || weekday == 6;
                let d = (0.8 + rnd.next() * 5.5 + if weekend { 2.2 } else { 0.0 }) * G;
                let e = if rnd.next() < 0.22 {
                    (0.4 + rnd.next() * 3.0) * G
                } else {
                    0.0
                };
                let v = if rnd.next() < 0.3 {
                    (0.1 + rnd.next() * 0.9) * G
                } else {
                    0.0
                };
                Day {
                    wifi: (d, d * (0.07 + rnd.next() * 0.2)),
                    eth: (e, e * 0.12),
                    vpn: (v, v * 0.3),
                }
            })
            .collect();
        // The last week is written out, as the mockup's card shows it.
        let week = [
            (4.82, 0.61, 0.0, 0.0),
            (1.34, 0.21, 0.8, 0.12),
            (7.95, 0.48, 0.0, 0.0),
            (6.3, 1.92, 0.0, 0.0),
            (0.62, 0.11, 1.25, 0.18),
            (3.41, 0.72, 0.0, 0.0),
            (2.2, 0.395, 0.06, 0.015),
        ];
        for (j, (a, b, c, d)) in week.into_iter().enumerate() {
            let x = &mut days[DAYS - 7 + j];
            x.wifi = (a * G, b * G);
            x.eth = (c * G, d * G);
            x.vpn = if j == 4 {
                (0.31 * G, 0.094 * G)
            } else {
                (0.0, 0.0)
            };
        }
        days[DAYS - 1].vpn = (0.312 * G, 0.071 * G);
        Self { days }
    }

    fn index(date: Date) -> Option<usize> {
        let i = (date - FIRST).get_days();
        usize::try_from(i).ok().filter(|&i| i < DAYS)
    }

    /// One day's bytes for a set of networks; nothing outside the fixture.
    pub fn day(&self, date: Date, nets: &[Net]) -> (u64, u64) {
        let Some(day) = Self::index(date).map(|i| self.days[i]) else {
            return (0, 0);
        };
        let (rx, tx) = nets.iter().fold((0.0, 0.0), |(rx, tx), net| {
            let (r, t) = match net {
                Net::Wifi => day.wifi,
                Net::Ethernet => day.eth,
                Net::Vpn => day.vpn,
            };
            (rx + r, tx + t)
        });
        (rx.round() as u64, tx.round() as u64)
    }

    /// One hour of a day: that day's bytes spread like today's shape, up to
    /// 14:00 today and over the first 15 hours of other days.
    pub fn hour(&self, date: Date, hour: u8, nets: &[Net]) -> (u64, u64) {
        let (rx, tx) = self.day(date, nets);
        let h = usize::from(hour);
        if h >= HOUR_DOWN.len() || (date == TODAY && hour > NOW_HOUR) {
            return (0, 0);
        }
        let share = |shape: &[f64; 15], v: u64| {
            (v as f64 * shape[h] / shape.iter().sum::<f64>()).round() as u64
        };
        (share(&HOUR_DOWN, rx), share(&HOUR_UP, tx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use netglance_core::units::total;

    const ALL: [Net; 2] = [Net::Wifi, Net::Ethernet];

    fn sum(f: &Fixture, from: Date, to: Date, nets: &[Net]) -> (String, String) {
        let mut d = from;
        let (mut rx, mut tx) = (0u64, 0u64);
        while d <= to {
            let (r, t) = f.day(d, nets);
            rx += r;
            tx += t;
            d = d.tomorrow().expect("day");
        }
        (total(rx), total(tx))
    }

    #[test]
    fn the_tiles_are_the_mockups() {
        let f = Fixture::new();
        let (rx, tx) = f.day(TODAY, &ALL);
        assert_eq!(
            (total(rx), total(tx), total(rx + tx)),
            ("2.26 GB".into(), "410 MB".into(), "2.67 GB".into())
        );
        assert_eq!(
            sum(&f, date(2026, 12, 10), TODAY, &ALL),
            ("28.8 GB".into(), "4.76 GB".into())
        );
        assert_eq!(
            sum(&f, date(2026, 11, 17), TODAY, &ALL),
            ("133 GB".into(), "23.3 GB".into())
        );
        assert_eq!(
            sum(&f, date(2026, 12, 1), TODAY, &ALL),
            ("68.1 GB".into(), "11.8 GB".into())
        );
    }

    #[test]
    fn the_sidebar_is_the_mockups() {
        let f = Fixture::new();
        let today = |nets: &[Net]| {
            let (rx, tx) = f.day(TODAY, nets);
            total(rx + tx)
        };
        assert_eq!(today(&[Net::Wifi]), "2.60 GB");
        assert_eq!(today(&[Net::Ethernet]), "75.0 MB");
        assert_eq!(today(&[Net::Vpn]), "383 MB");
    }

    #[test]
    fn todays_hours_add_up_and_stop_at_now() {
        let f = Fixture::new();
        let hours: Vec<(u64, u64)> = (0..24).map(|h| f.hour(TODAY, h, &ALL)).collect();
        let rx: u64 = hours.iter().map(|h| h.0).sum();
        assert!(rx.abs_diff(f.day(TODAY, &ALL).0) < 16, "{rx}");
        assert!(hours[15..].iter().all(|h| *h == (0, 0)));
    }

    #[test]
    fn outside_the_fixture_there_is_nothing() {
        let f = Fixture::new();
        assert_eq!(f.day(date(2025, 12, 31), &ALL), (0, 0));
        assert_eq!(f.day(date(2026, 12, 17), &ALL), (0, 0));
    }
}
