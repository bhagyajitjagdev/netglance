//! What the history window shows, worked out without GTK: periods and
//! their ranges, the bars and their labels, the summary tiles. Wording and
//! formats are the "History window" section of `ui-mockup.html`.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use netglance_core::days::day_bounds;

/// How much history one chart covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    /// 24 local hours (23 or 25 on the days the clocks change).
    Day,
    /// Seven days ending with the anchor.
    Week,
    /// The anchor's calendar month.
    Month,
    /// The anchor's calendar year, by month.
    Year,
}

impl Period {
    pub const ALL: [Period; 4] = [Period::Day, Period::Week, Period::Month, Period::Year];

    pub fn key(self) -> &'static str {
        match self {
            Period::Day => "day",
            Period::Week => "week",
            Period::Month => "month",
            Period::Year => "year",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    /// The toggle's label.
    pub fn name(self) -> &'static str {
        match self {
            Period::Day => "Day",
            Period::Week => "Week",
            Period::Month => "Month",
            Period::Year => "Year",
        }
    }

    /// The chart's title.
    pub fn title(self) -> &'static str {
        match self {
            Period::Day => "Usage by hour",
            Period::Week | Period::Month => "Usage by day",
            Period::Year => "Usage by month",
        }
    }

    /// The table's first column.
    pub fn column(self) -> &'static str {
        match self {
            Period::Day => "Hour",
            Period::Week | Period::Month => "Day",
            Period::Year => "Month",
        }
    }

    /// The recorder's step for `GetSeries`.
    pub fn step(self) -> &'static str {
        match self {
            Period::Day => "hour",
            Period::Week | Period::Month => "day",
            Period::Year => "month",
        }
    }
}

/// One period's time range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub period: Period,
    pub first: Date,
    pub last: Date,
    /// UTC seconds: the first day's start and the day after the last's start.
    pub from_utc: i64,
    pub to_utc: i64,
    /// "Wed 16 Dec", "10 – 16 Dec", "December 2026", "2026".
    pub range: String,
}

fn fmt(d: Date, f: &str) -> String {
    d.strftime(f).to_string()
}

fn month_last(d: Date) -> Date {
    d.last_of_month()
}

/// The range a period covers around an anchor day.
/// "Last seen today", "Last seen yesterday", "Last seen 2 Dec" (or
/// "2 December" when `long`), with the year when it is not this one.
pub fn last_seen(utc: i64, today: Date, tz: &TimeZone, long: bool) -> String {
    let Ok(t) = jiff::Timestamp::from_second(utc) else {
        return "Not connected".into();
    };
    let day = t.to_zoned_datetime(tz.clone()).date();
    if day == today {
        return "Last seen today".into();
    }
    if today.yesterday().is_ok_and(|y| y == day) {
        return "Last seen yesterday".into();
    }
    let month = if long { "%B" } else { "%b" };
    let format = if day.year() == today.year() {
        format!("%-d {month}")
    } else {
        format!("%-d {month} %Y")
    };
    format!("Last seen {}", day.strftime(&format))
}

pub fn span(period: Period, anchor: Date, tz: &TimeZone) -> Span {
    let (first, last) = match period {
        Period::Day => (anchor, anchor),
        Period::Week => (anchor.saturating_sub(jiff::Span::new().days(6)), anchor),
        Period::Month => (anchor.first_of_month(), month_last(anchor)),
        Period::Year => (anchor.first_of_year(), anchor.last_of_year()),
    };
    let range = match period {
        Period::Day => fmt(anchor, "%a %-d %b"),
        Period::Week if first.year() != last.year() => {
            format!("{} – {}", fmt(first, "%-d %b %Y"), fmt(last, "%-d %b %Y"))
        }
        Period::Week if first.month() != last.month() => {
            format!("{} – {}", fmt(first, "%-d %b"), fmt(last, "%-d %b"))
        }
        Period::Week => format!("{} – {}", fmt(first, "%-d"), fmt(last, "%-d %b")),
        Period::Month => fmt(anchor, "%B %Y"),
        Period::Year => fmt(anchor, "%Y"),
    };
    let from_utc = day_bounds(first, tz).map_or(0, |b| b.0);
    let to_utc = day_bounds(last, tz).map_or(0, |b| b.1);
    Span {
        period,
        first,
        last,
        from_utc,
        to_utc,
        range,
    }
}

/// The anchor one step earlier or later.
pub fn shift(period: Period, anchor: Date, steps: i64) -> Date {
    let span = match period {
        Period::Day => jiff::Span::new().days(steps),
        Period::Week => jiff::Span::new().days(7 * steps),
        Period::Month => jiff::Span::new().months(steps),
        Period::Year => jiff::Span::new().years(steps),
    };
    anchor.checked_add(span).unwrap_or(anchor)
}

/// Whether a later period would start after today: nothing to show there.
pub fn at_latest(period: Period, anchor: Date, today: Date, tz: &TimeZone) -> bool {
    span(period, shift(period, anchor, 1), tz).first > today
}

/// One bar of the chart, and one row of the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bar {
    /// Under the bar: "14", "Thu 10", "5", "Jan".
    pub axis: String,
    /// Whether the axis label is shown (every third hour, every fifth day).
    pub tick: bool,
    /// The table's and the tooltip's: "14:00 to 15:00", "Thu 10 Dec", "Today".
    pub label: String,
    pub rx: u64,
    pub tx: u64,
    /// Still to come: no bar and no row.
    pub none: bool,
    /// What a click on it opens.
    pub open: Option<(Period, Date)>,
}

/// Bars for a span from the recorder's series (start in UTC seconds,
/// received, sent): one per point, labelled in local time.
pub fn bars(
    span: &Span,
    points: &[(i64, u64, u64)],
    today: Date,
    now_utc: i64,
    tz: &TimeZone,
) -> Vec<Bar> {
    let local = |t: i64| jiff::Timestamp::from_second(t).map(|ts| ts.to_zoned_datetime(tz.clone()));
    points
        .iter()
        .filter_map(|&(start, rx, tx)| {
            let z = local(start).ok()?;
            let date = z.date();
            Some(match span.period {
                Period::Day => {
                    let hour = z.hour();
                    Bar {
                        axis: format!("{hour:02}"),
                        tick: hour % 3 == 0,
                        label: format!("{hour:02}:00 to {:02}:00", (hour + 1) % 24),
                        rx,
                        tx,
                        none: start > now_utc,
                        open: None,
                    }
                }
                Period::Week => Bar {
                    axis: fmt(date, "%a %-d"),
                    tick: true,
                    label: if date == today {
                        "Today".to_owned()
                    } else {
                        fmt(date, "%a %-d %b")
                    },
                    rx,
                    tx,
                    none: date > today,
                    open: Some((Period::Day, date)),
                },
                Period::Month => {
                    let day = date.day();
                    Bar {
                        axis: day.to_string(),
                        tick: day == 1 || day % 5 == 0,
                        label: fmt(date, "%a %-d %b"),
                        rx,
                        tx,
                        none: date > today,
                        open: Some((Period::Day, date)),
                    }
                }
                Period::Year => Bar {
                    axis: fmt(date, "%b"),
                    tick: true,
                    label: fmt(date, "%B %Y"),
                    rx,
                    tx,
                    none: date > today,
                    open: Some((Period::Month, date)),
                },
            })
        })
        .collect()
}

/// The four summary tiles: received and sent each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Tiles {
    pub today: (u64, u64),
    pub week: (u64, u64),
    pub thirty: (u64, u64),
    pub month: (u64, u64),
}

/// The tiles from the last 31 days (date, received, sent), oldest first,
/// today last.
pub fn tiles(days: &[(Date, u64, u64)]) -> Tiles {
    let sum = |rows: &[(Date, u64, u64)]| {
        rows.iter().fold((0u64, 0u64), |s, r| {
            (s.0.saturating_add(r.1), s.1.saturating_add(r.2))
        })
    };
    let n = days.len();
    let tail = |k: usize| &days[n.saturating_sub(k)..];
    let month_start = days.last().map(|d| d.0.first_of_month());
    let month: Vec<_> = days
        .iter()
        .filter(|d| Some(d.0) >= month_start)
        .copied()
        .collect();
    Tiles {
        today: sum(tail(1)),
        week: sum(tail(7)),
        thirty: sum(tail(30)),
        month: sum(&month),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn utc() -> TimeZone {
        TimeZone::UTC
    }

    #[test]
    fn last_seen_reads_naturally() {
        let india = TimeZone::posix("IST-5:30").expect("zone");
        let today = date(2026, 12, 16);
        // 16 Dec 10:13 UTC is 15:43 in India.
        assert_eq!(
            last_seen(1_797_416_000, today, &india, false),
            "Last seen today"
        );
        assert_eq!(
            last_seen(1_797_416_000 - 86_400, today, &india, false),
            "Last seen yesterday"
        );
        // 2 Dec 09:40 UTC.
        assert_eq!(
            last_seen(1_796_204_400, today, &india, false),
            "Last seen 2 Dec"
        );
        assert_eq!(
            last_seen(1_796_204_400, today, &india, true),
            "Last seen 2 December"
        );
        assert_eq!(
            last_seen(1_796_204_400 - 365 * 86_400, today, &india, false),
            "Last seen 2 Dec 2025"
        );
        // 15 Dec 20:00 UTC is already 16 Dec in India: today, not yesterday.
        assert_eq!(
            last_seen(1_797_364_800, today, &india, false),
            "Last seen today"
        );
    }

    #[test]
    fn ranges_read_as_the_mockup() {
        let today = date(2026, 12, 16);
        assert_eq!(span(Period::Day, today, &utc()).range, "Wed 16 Dec");
        assert_eq!(span(Period::Week, today, &utc()).range, "10 – 16 Dec");
        assert_eq!(
            span(Period::Week, date(2026, 12, 3), &utc()).range,
            "27 Nov – 3 Dec"
        );
        assert_eq!(
            span(Period::Week, date(2027, 1, 2), &utc()).range,
            "27 Dec 2026 – 2 Jan 2027"
        );
        assert_eq!(span(Period::Month, today, &utc()).range, "December 2026");
        assert_eq!(span(Period::Year, today, &utc()).range, "2026");
    }

    #[test]
    fn spans_cover_whole_local_days() {
        let s = span(Period::Month, date(2026, 2, 10), &utc());
        assert_eq!((s.first, s.last), (date(2026, 2, 1), date(2026, 2, 28)));
        assert_eq!(s.to_utc - s.from_utc, 28 * 86_400);
        let india = TimeZone::posix("IST-5:30").expect("zone");
        let d = span(Period::Day, date(2026, 12, 16), &india);
        assert_eq!(d.from_utc % 86_400, 86_400 - 5 * 3600 - 1800);
    }

    #[test]
    fn earlier_and_later_move_by_the_period() {
        let today = date(2026, 12, 16);
        assert_eq!(shift(Period::Week, today, -1), date(2026, 12, 9));
        assert_eq!(
            shift(Period::Month, date(2026, 3, 31), -1),
            date(2026, 2, 28)
        );
        assert!(at_latest(Period::Day, today, today, &utc()));
        assert!(at_latest(Period::Month, today, today, &utc()));
        assert!(!at_latest(Period::Month, date(2026, 11, 3), today, &utc()));
    }

    #[test]
    fn week_bars_name_their_days_and_open_them() {
        let today = date(2026, 12, 16);
        let s = span(Period::Week, today, &utc());
        let points: Vec<_> = (0..7).map(|i| (s.from_utc + i * 86_400, 1, 2)).collect();
        let b = bars(&s, &points, today, s.to_utc, &utc());
        assert_eq!(b[0].axis, "Thu 10");
        assert_eq!(b[0].label, "Thu 10 Dec");
        assert_eq!(b[6].label, "Today");
        assert_eq!(b[0].open, Some((Period::Day, date(2026, 12, 10))));
    }

    #[test]
    fn hours_after_now_and_days_after_today_are_left_empty() {
        let today = date(2026, 12, 16);
        let day = span(Period::Day, today, &utc());
        let points: Vec<_> = (0..24).map(|h| (day.from_utc + h * 3600, 1, 1)).collect();
        let now = day.from_utc + 14 * 3600 + 120;
        let b = bars(&day, &points, today, now, &utc());
        assert_eq!(b.iter().filter(|b| !b.none).count(), 15);
        assert_eq!(b[14].label, "14:00 to 15:00");
        assert!(b[3].tick && !b[4].tick);
        let month = span(Period::Month, today, &utc());
        let points: Vec<_> = (0..31)
            .map(|d| (month.from_utc + d * 86_400, 1, 1))
            .collect();
        let b = bars(&month, &points, today, now, &utc());
        assert_eq!(b.iter().filter(|b| !b.none).count(), 16);
        let ticks: Vec<_> = b
            .iter()
            .filter(|b| b.tick)
            .map(|b| b.axis.as_str())
            .collect();
        assert_eq!(ticks, ["1", "5", "10", "15", "20", "25", "30"]);
    }

    #[test]
    fn a_day_that_gains_an_hour_has_25_bars() {
        let berlin = TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").expect("zone");
        let day = date(2026, 10, 25);
        let s = span(Period::Day, day, &berlin);
        assert_eq!(s.to_utc - s.from_utc, 25 * 3600);
        let points: Vec<_> = (0..25).map(|h| (s.from_utc + h * 3600, 1, 1)).collect();
        let b = bars(&s, &points, day, s.to_utc, &berlin);
        let axis: Vec<_> = b.iter().map(|b| b.axis.as_str()).collect();
        assert_eq!(&axis[..5], ["00", "01", "02", "02", "03"]);
    }

    #[test]
    fn year_bars_open_their_month() {
        let today = date(2026, 12, 16);
        let s = span(Period::Year, today, &utc());
        let points: Vec<_> = (1..=12)
            .map(|m| (day_bounds(date(2026, m, 1), &utc()).expect("b").0, 1, 1))
            .collect();
        let b = bars(&s, &points, today, 0, &utc());
        assert_eq!(
            (b[0].axis.as_str(), b[0].label.as_str()),
            ("Jan", "January 2026")
        );
        assert_eq!(b[11].open, Some((Period::Month, date(2026, 12, 1))));
        assert!(b.iter().all(|b| !b.none));
    }

    #[test]
    fn tiles_add_the_right_days() {
        let today = date(2026, 12, 16);
        let days: Vec<_> = (0..31)
            .map(|i| {
                (
                    today.saturating_sub(jiff::Span::new().days(30 - i)),
                    1u64,
                    10u64,
                )
            })
            .collect();
        let t = tiles(&days);
        assert_eq!(t.today, (1, 10));
        assert_eq!(t.week, (7, 70));
        assert_eq!(t.thirty, (30, 300));
        assert_eq!(t.month, (16, 160));
    }
}
