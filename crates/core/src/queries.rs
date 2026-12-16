//! Reading the history back for the card and the window: daily rows, range
//! totals and series. Every answer covers one scope and can add the bytes
//! not written yet, so the screen is never behind the commit interval.

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rusqlite::params_from_iter;
use rusqlite::types::Value;

use crate::counters::Counters;
use crate::days::{day_key, month_key};
use crate::scope::Scope;
use crate::store::{Error, Pending, Store};

/// How finely a series is cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    FiveMinutes,
    /// Local hours: in a half-hour zone they start at half past the UTC hour.
    Hour,
}

/// What a query covers: a scope, the set "All" means now, and the bytes not
/// written yet (if any).
#[derive(Debug, Clone, Copy)]
pub struct Cover<'a> {
    pub scope: &'a Scope,
    pub all: &'a BTreeSet<String>,
    pub pending: Option<&'a Pending>,
}

impl Cover<'_> {
    /// The interface names the scope covers, for SQL.
    fn names(&self) -> Vec<String> {
        match self.scope {
            Scope::All => self.all.iter().cloned().collect(),
            Scope::One(name) => vec![name.clone()],
            Scope::Set(set) => set.iter().cloned().collect(),
        }
    }

    fn covers(&self, iface: &str) -> bool {
        self.scope.covers(iface, self.all)
    }
}

fn add(sum: &mut Counters, rx: u64, tx: u64) {
    sum.rx = sum.rx.saturating_add(rx);
    sum.tx = sum.tx.saturating_add(tx);
}

fn uint(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

/// `?, ?, ?` for an `IN` list of `n` names.
fn marks(n: usize) -> String {
    vec!["?"; n.max(1)].join(", ")
}

impl Store {
    /// Totals per local day for the given days, in the order given. Days with
    /// nothing recorded are zero.
    pub fn daily(&self, days: &[Date], cover: Cover<'_>) -> Result<Vec<(Date, Counters)>, Error> {
        let keys: Vec<String> = days.iter().map(|d| day_key(*d)).collect();
        let mut sums: BTreeMap<String, Counters> = keys
            .iter()
            .map(|k| (k.clone(), Counters::default()))
            .collect();
        let names = cover.names();
        if !names.is_empty() && !keys.is_empty() {
            let sql = format!(
                "SELECT d.day, sum(d.rx), sum(d.tx) FROM daily d JOIN iface i ON i.id = d.iface_id
                 WHERE d.day IN ({}) AND i.name IN ({}) GROUP BY d.day",
                marks(keys.len()),
                marks(names.len())
            );
            let values = keys.iter().chain(names.iter()).cloned().map(Value::Text);
            let mut stmt = self.conn().prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(values), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            for row in rows {
                let (day, rx, tx) = row?;
                if let Some(sum) = sums.get_mut(&day) {
                    add(sum, uint(rx), uint(tx));
                }
            }
        }
        if let Some(pending) = cover.pending {
            for ((day, slot), bytes) in &pending.days {
                if cover.covers(&slot.iface)
                    && let Some(sum) = sums.get_mut(day)
                {
                    add(sum, bytes.rx, bytes.tx);
                }
            }
        }
        Ok(days
            .iter()
            .zip(keys.iter())
            .map(|(d, k)| (*d, sums.get(k).copied().unwrap_or_default()))
            .collect())
    }

    /// Totals per calendar month (`2026-12`) for the given months, in order.
    pub fn monthly(
        &self,
        months: &[String],
        cover: Cover<'_>,
    ) -> Result<Vec<(String, Counters)>, Error> {
        let mut sums: BTreeMap<String, Counters> = months
            .iter()
            .map(|m| (m.clone(), Counters::default()))
            .collect();
        let names = cover.names();
        if !names.is_empty() && !months.is_empty() {
            let sql = format!(
                "SELECT substr(d.day, 1, 7) AS month, sum(d.rx), sum(d.tx) FROM daily d
                 JOIN iface i ON i.id = d.iface_id
                 WHERE month IN ({}) AND i.name IN ({}) GROUP BY month",
                marks(months.len()),
                marks(names.len())
            );
            let values = months.iter().chain(names.iter()).cloned().map(Value::Text);
            let mut stmt = self.conn().prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(values), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            for row in rows {
                let (month, rx, tx) = row?;
                if let Some(sum) = sums.get_mut(&month) {
                    add(sum, uint(rx), uint(tx));
                }
            }
        }
        if let Some(pending) = cover.pending {
            for ((day, slot), bytes) in &pending.days {
                if cover.covers(&slot.iface)
                    && let Some(sum) = sums.get_mut(day.get(..7).unwrap_or(day))
                {
                    add(sum, bytes.rx, bytes.tx);
                }
            }
        }
        Ok(months
            .iter()
            .map(|m| (m.clone(), sums.get(m).copied().unwrap_or_default()))
            .collect())
    }

    /// Bytes between two moments (UTC seconds, `from` included, `to` not), from
    /// the 5-minute buckets.
    pub fn totals(&self, from: i64, to: i64, cover: Cover<'_>) -> Result<Counters, Error> {
        let mut sum = Counters::default();
        for (_, bytes) in self.buckets(from, to, cover)? {
            add(&mut sum, bytes.rx, bytes.tx);
        }
        Ok(sum)
    }

    /// A series between two moments: 5-minute buckets, or local hours. Every
    /// step in the range is present, zero when nothing was recorded.
    pub fn series(
        &self,
        from: i64,
        to: i64,
        step: Step,
        tz: &TimeZone,
        cover: Cover<'_>,
    ) -> Result<Vec<(i64, Counters)>, Error> {
        let start_of = |ts: i64| match step {
            Step::FiveMinutes => crate::days::bucket_start(ts),
            Step::Hour => local_hour_start(ts, tz),
        };
        let mut points: BTreeMap<i64, Counters> = BTreeMap::new();
        let mut t = start_of(from);
        while t < to {
            points.insert(t, Counters::default());
            let next = match step {
                Step::FiveMinutes => t + crate::days::BUCKET_SECONDS,
                Step::Hour => local_hour_start(t + 3600 + 60, tz),
            };
            if next <= t {
                break;
            }
            t = next;
        }
        for (ts, bytes) in self.buckets(from, to, cover)? {
            add(points.entry(start_of(ts)).or_default(), bytes.rx, bytes.tx);
        }
        Ok(points.into_iter().collect())
    }

    /// Bucket totals per bucket start in a range, written and pending.
    fn buckets(
        &self,
        from: i64,
        to: i64,
        cover: Cover<'_>,
    ) -> Result<BTreeMap<i64, Counters>, Error> {
        let mut out: BTreeMap<i64, Counters> = BTreeMap::new();
        let names = cover.names();
        if !names.is_empty() {
            let sql = format!(
                "SELECT b.ts, sum(b.rx), sum(b.tx) FROM bucket b JOIN iface i ON i.id = b.iface_id
                 WHERE b.ts >= ? AND b.ts < ? AND i.name IN ({}) GROUP BY b.ts",
                marks(names.len())
            );
            let values = [Value::Integer(from), Value::Integer(to)]
                .into_iter()
                .chain(names.into_iter().map(Value::Text));
            let mut stmt = self.conn().prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(values), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })?;
            for row in rows {
                let (ts, rx, tx) = row?;
                add(out.entry(ts).or_default(), uint(rx), uint(tx));
            }
        }
        if let Some(pending) = cover.pending {
            for ((ts, slot), bytes) in &pending.buckets {
                if *ts >= from && *ts < to && cover.covers(&slot.iface) {
                    add(out.entry(*ts).or_default(), bytes.rx, bytes.tx);
                }
            }
        }
        Ok(out)
    }
}

/// The UTC start of the local hour holding a moment.
pub fn local_hour_start(ts: i64, tz: &TimeZone) -> i64 {
    let offset = Timestamp::from_second(ts)
        .map(|t| i64::from(tz.to_offset(t).seconds()))
        .unwrap_or(0);
    let local = ts + offset;
    local - local.rem_euclid(3600) - offset
}

/// The month keys of the `n` months ending with the one holding `last`.
pub fn last_months(last: Date, n: usize) -> Vec<String> {
    let mut months = Vec::with_capacity(n);
    let (mut year, mut month) = (last.year(), last.month());
    for _ in 0..n {
        months.push(format!("{year:04}-{month:02}"));
        if month == 1 {
            year -= 1;
            month = 12;
        } else {
            month -= 1;
        }
    }
    months.reverse();
    months
}

/// The key of the month a date falls in, as `monthly` expects.
pub fn month_of(date: Date) -> String {
    month_key(date)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::days::{day_bounds, last_days, local_date};
    use crate::interfaces::Kind;
    use crate::store::tests::{Folder, Rng};
    use crate::store::{Batch, IfaceInfo, Slot};
    use jiff::civil::date;

    fn india() -> TimeZone {
        TimeZone::posix("IST-5:30").expect("zone")
    }

    fn utc(s: &str) -> i64 {
        s.parse::<Timestamp>().expect("timestamp").as_second()
    }

    fn all() -> BTreeSet<String> {
        BTreeSet::from(["wlan0".to_owned(), "eth0".to_owned()])
    }

    /// A small history with known sums, in India's zone:
    /// 15 Dec: wlan0 1000/100 at 10:00 local.
    /// 16 Dec: wlan0 2000/200 at 00:10 and 3000/300 at 23:50 local; eth0 400/40 at 12:00;
    ///         wg0 (a tunnel, not in All) 9000/900 at 12:00.
    fn fixture() -> Store {
        let tz = india();
        let mut store = Store::open_in_memory().expect("open");
        let mut pending = Pending::default();
        let mut put = |when: &str, iface: &str, rx: u64, tx: u64| {
            let t = utc(when);
            let day = day_key(local_date(t, &tz).expect("date"));
            pending.add(t, &day, &Slot::new(iface, None), Counters { rx, tx });
        };
        put("2026-12-15T04:30:00Z", "wlan0", 1000, 100);
        put("2026-12-15T18:40:00Z", "wlan0", 2000, 200);
        put("2026-12-16T18:20:00Z", "wlan0", 3000, 300);
        put("2026-12-16T06:30:00Z", "eth0", 400, 40);
        put("2026-12-16T06:30:00Z", "wg0", 9000, 900);
        let ifaces = [
            IfaceInfo {
                name: "wlan0".into(),
                kind: Kind::Wifi,
                usb: false,
            },
            IfaceInfo {
                name: "eth0".into(),
                kind: Kind::Ethernet,
                usb: false,
            },
            IfaceInfo {
                name: "wg0".into(),
                kind: Kind::WireGuard,
                usb: false,
            },
        ];
        store
            .commit(&Batch {
                now: 0,
                pending: Some(&pending),
                ifaces: &ifaces,
                ..Default::default()
            })
            .expect("commit");
        store
    }

    fn cover<'a>(
        scope: &'a Scope,
        all: &'a BTreeSet<String>,
        pending: Option<&'a Pending>,
    ) -> Cover<'a> {
        Cover {
            scope,
            all,
            pending,
        }
    }

    #[test]
    fn daily_rows_follow_the_scope_and_fill_empty_days() {
        let store = fixture();
        let all = all();
        let days = last_days(date(2026, 12, 16), 3);
        let rows = store
            .daily(&days, cover(&Scope::All, &all, None))
            .expect("daily");
        assert_eq!(
            rows,
            [
                (date(2026, 12, 14), Counters { rx: 0, tx: 0 }),
                (date(2026, 12, 15), Counters { rx: 1000, tx: 100 }),
                (date(2026, 12, 16), Counters { rx: 5400, tx: 540 }),
            ]
        );
        let vpn = Scope::One("wg0".into());
        let rows = store.daily(&days, cover(&vpn, &all, None)).expect("daily");
        assert_eq!(rows[2].1, Counters { rx: 9000, tx: 900 });
    }

    #[test]
    fn bytes_not_written_yet_are_added_in() {
        let store = fixture();
        let all = all();
        let mut pending = Pending::default();
        pending.add(
            utc("2026-12-16T12:00:00Z"),
            "2026-12-16",
            &Slot::new("wlan0", None),
            Counters { rx: 7, tx: 3 },
        );
        pending.add(
            utc("2026-12-16T12:00:00Z"),
            "2026-12-16",
            &Slot::new("wg0", None),
            Counters { rx: 99, tx: 99 },
        );
        let rows = store
            .daily(
                &[date(2026, 12, 16)],
                cover(&Scope::All, &all, Some(&pending)),
            )
            .expect("daily");
        assert_eq!(rows[0].1, Counters { rx: 5407, tx: 543 });
        let (from, to) = day_bounds(date(2026, 12, 16), &india()).expect("bounds");
        let total = store
            .totals(from, to, cover(&Scope::All, &all, Some(&pending)))
            .expect("totals");
        assert_eq!(total, Counters { rx: 5407, tx: 543 });
    }

    #[test]
    fn range_totals_count_a_moment_at_the_start_not_the_end() {
        let store = fixture();
        let all = all();
        let at = utc("2026-12-16T18:20:00Z");
        let c = cover(&Scope::All, &all, None);
        assert_eq!(store.totals(at, at + 300, c).expect("totals").rx, 3000);
        assert_eq!(store.totals(at - 300, at, c).expect("totals").rx, 0);
    }

    #[test]
    fn an_hourly_series_uses_local_hours() {
        let store = fixture();
        let all = all();
        let tz = india();
        let (from, to) = day_bounds(date(2026, 12, 16), &tz).expect("bounds");
        let series = store
            .series(from, to, Step::Hour, &tz, cover(&Scope::All, &all, None))
            .expect("series");
        assert_eq!(series.len(), 24);
        // Local hours start at half past the UTC hour in India.
        assert_eq!(series[0].0, utc("2026-12-15T18:30:00Z"));
        assert_eq!(series[0].1.rx, 2000); // 00:10 local
        assert_eq!(series[12].1.rx, 400); // 12:00 local, eth0
        assert_eq!(series[23].1.rx, 3000); // 23:50 local
        let sum: u64 = series.iter().map(|p| p.1.rx).sum();
        assert_eq!(sum, 5400);
    }

    #[test]
    fn a_five_minute_series_has_every_bucket() {
        let store = fixture();
        let all = all();
        let at = utc("2026-12-16T18:20:00Z");
        let series = store
            .series(
                at - 600,
                at + 600,
                Step::FiveMinutes,
                &india(),
                cover(&Scope::All, &all, None),
            )
            .expect("series");
        assert_eq!(
            series.iter().map(|p| p.0).collect::<Vec<_>>(),
            [at - 600, at - 300, at, at + 300]
        );
        assert_eq!(series[2].1.rx, 3000);
    }

    #[test]
    fn monthly_totals_add_the_days() {
        let store = fixture();
        let all = all();
        let months = last_months(date(2026, 12, 16), 2);
        assert_eq!(months, ["2026-11", "2026-12"]);
        let rows = store
            .monthly(&months, cover(&Scope::All, &all, None))
            .expect("monthly");
        assert_eq!(rows[0].1, Counters::default());
        assert_eq!(rows[1].1, Counters { rx: 6400, tx: 640 });
    }

    #[test]
    fn last_months_cross_a_year() {
        assert_eq!(
            last_months(date(2027, 2, 1), 3),
            ["2026-12", "2027-01", "2027-02"]
        );
    }

    #[test]
    fn an_empty_scope_gives_zeros() {
        let store = fixture();
        let empty = BTreeSet::new();
        let rows = store
            .daily(&[date(2026, 12, 16)], cover(&Scope::All, &empty, None))
            .expect("daily");
        assert_eq!(rows[0].1, Counters::default());
    }

    #[test]
    fn a_twelve_month_series_from_five_years_is_quick() {
        let folder = Folder::new();
        let mut store = Store::open(&folder.file()).expect("open");
        let tz = india();
        let mut rng = Rng(42);
        let mut pending = Pending::default();
        let today = date(2026, 12, 16);
        // Five years of daily totals for three interfaces, and 400 days of
        // 5-minute buckets for the busiest one.
        let mut day = today;
        for n in 0..(5 * 365) {
            let (start, _) = day_bounds(day, &tz).expect("bounds");
            for iface in ["wlan0", "eth0", "wg0"] {
                let bytes = Counters {
                    rx: rng.below(5_000_000_000),
                    tx: rng.below(500_000_000),
                };
                pending
                    .days
                    .insert((day_key(day), Slot::new(iface, None)), bytes);
            }
            if n < 400 {
                for b in 0..288 {
                    let bytes = Counters {
                        rx: rng.below(20_000_000),
                        tx: rng.below(2_000_000),
                    };
                    pending
                        .buckets
                        .insert((start + b * 300, Slot::new("wlan0", None)), bytes);
                }
            }
            day = day.yesterday().expect("day");
        }
        store
            .commit(&Batch {
                now: 0,
                pending: Some(&pending),
                ..Default::default()
            })
            .expect("commit");

        let all = all();
        let months = last_months(today, 12);
        let started = std::time::Instant::now();
        let rows = store
            .monthly(&months, cover(&Scope::All, &all, None))
            .expect("monthly");
        let took = started.elapsed();
        assert_eq!(rows.len(), 12);
        assert!(rows.iter().all(|r| r.1.rx > 0));
        eprintln!("12-month series from 5 years of history took {took:?}");
        assert!(took < std::time::Duration::from_millis(50), "took {took:?}");
    }
}
