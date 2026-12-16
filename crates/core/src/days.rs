//! Time for the history: 5-minute buckets in UTC, and local calendar days.
//!
//! Every UTC offset in use is a multiple of 15 minutes, so a 5-minute UTC
//! bucket always lies inside one local day, in any zone and on days that
//! gain or lose an hour. A day runs from local midnight to the next local
//! midnight, which is 23 or 25 hours on those days. The zone is passed in:
//! daily totals use the zone in force when they are written.
//! Evidence: storage 2.3 ("Time semantics").

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

/// The length of a history bucket.
pub const BUCKET_SECONDS: i64 = 300;

/// The start of the 5-minute bucket holding a moment, in UTC seconds.
pub fn bucket_start(utc: i64) -> i64 {
    utc - utc.rem_euclid(BUCKET_SECONDS)
}

/// The local calendar date of a moment, or `None` far outside the calendar.
pub fn local_date(utc: i64, tz: &TimeZone) -> Option<Date> {
    Timestamp::from_second(utc)
        .ok()
        .map(|t| t.to_zoned_datetime(tz.clone()).date())
}

/// A local day's start and end in UTC seconds: from its midnight to the next.
pub fn day_bounds(date: Date, tz: &TimeZone) -> Option<(i64, i64)> {
    // The start of a day is its first moment, which is not midnight when a
    // zone skips that hour.
    let start = |d: Date| -> Option<i64> {
        Some(
            d.to_zoned_datetime(tz.clone())
                .ok()?
                .timestamp()
                .as_second(),
        )
    };
    Some((start(date)?, start(date.tomorrow().ok()?)?))
}

/// `n` days ending with `today`, oldest first: "last 7 days" is today and
/// the six days before it.
pub fn last_days(today: Date, n: usize) -> Vec<Date> {
    let mut days = Vec::with_capacity(n);
    let mut day = today;
    for _ in 0..n {
        days.push(day);
        match day.yesterday() {
            Ok(d) => day = d,
            Err(_) => break,
        }
    }
    days.reverse();
    days
}

/// The key of a day in the daily table: `2026-12-16`.
pub fn day_key(date: Date) -> String {
    date.to_string()
}

/// The key of a month: `2026-12`.
pub fn month_key(date: Date) -> String {
    format!("{:04}-{:02}", date.year(), date.month())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn zone(posix: &str) -> TimeZone {
        TimeZone::posix(posix).expect("zone")
    }

    /// India: UTC+5:30, the owner's zone.
    fn india() -> TimeZone {
        zone("IST-5:30")
    }

    /// Nepal: UTC+5:45.
    fn nepal() -> TimeZone {
        zone("<+0545>-5:45")
    }

    /// Central Europe, with summer time: 2026 loses an hour on 29 March
    /// and gains one on 25 October.
    fn berlin() -> TimeZone {
        zone("CET-1CEST,M3.5.0,M10.5.0/3")
    }

    fn utc(s: &str) -> i64 {
        s.parse::<Timestamp>().expect("timestamp").as_second()
    }

    #[test]
    fn buckets_start_on_five_minute_marks() {
        assert_eq!(
            bucket_start(utc("2026-12-16T08:47:59Z")),
            utc("2026-12-16T08:45:00Z")
        );
        assert_eq!(
            bucket_start(utc("2026-12-16T08:45:00Z")),
            utc("2026-12-16T08:45:00Z")
        );
        assert_eq!(bucket_start(-1), -300);
    }

    #[test]
    fn a_half_hour_zone_puts_late_evening_utc_on_the_next_day() {
        // 18:29 UTC is 23:59 in India; 18:30 UTC is midnight.
        assert_eq!(
            local_date(utc("2026-12-16T18:29:59Z"), &india()),
            Some(date(2026, 12, 16))
        );
        assert_eq!(
            local_date(utc("2026-12-16T18:30:00Z"), &india()),
            Some(date(2026, 12, 17))
        );
        assert_eq!(
            day_bounds(date(2026, 12, 17), &india()),
            Some((utc("2026-12-16T18:30:00Z"), utc("2026-12-17T18:30:00Z")))
        );
    }

    #[test]
    fn a_45_minute_zone() {
        assert_eq!(
            local_date(utc("2026-12-16T18:14:59Z"), &nepal()),
            Some(date(2026, 12, 16))
        );
        assert_eq!(
            local_date(utc("2026-12-16T18:15:00Z"), &nepal()),
            Some(date(2026, 12, 17))
        );
    }

    #[test]
    fn a_day_that_loses_an_hour_is_23_hours_long() {
        let (start, end) = day_bounds(date(2026, 3, 29), &berlin()).expect("bounds");
        assert_eq!(end - start, 23 * 3600);
    }

    #[test]
    fn a_day_that_gains_an_hour_is_25_hours_long() {
        let (start, end) = day_bounds(date(2026, 10, 25), &berlin()).expect("bounds");
        assert_eq!(end - start, 25 * 3600);
    }

    #[test]
    fn every_bucket_lies_inside_one_local_day() {
        let cases = [
            (india(), date(2026, 12, 16)),
            (nepal(), date(2026, 12, 16)),
            (berlin(), date(2026, 3, 29)),
            (berlin(), date(2026, 10, 25)),
        ];
        for (tz, day) in cases {
            let (start, end) = day_bounds(day, &tz).expect("bounds");
            assert_eq!(start % BUCKET_SECONDS, 0, "{day} starts on a bucket mark");
            let mut b = start;
            while b < end {
                assert_eq!(local_date(b, &tz), Some(day));
                assert_eq!(local_date(b + BUCKET_SECONDS - 1, &tz), Some(day));
                b += BUCKET_SECONDS;
            }
        }
    }

    #[test]
    fn a_zone_change_in_the_middle_of_a_day_moves_later_moments() {
        // The same afternoon moment is still the 16th in Berlin but already
        // the 17th in Nepal: totals written after the change use the new zone.
        let moment = utc("2026-12-16T19:00:00Z");
        assert_eq!(local_date(moment, &berlin()), Some(date(2026, 12, 16)));
        assert_eq!(local_date(moment, &nepal()), Some(date(2026, 12, 17)));
        let earlier = utc("2026-12-16T10:00:00Z");
        assert_eq!(
            local_date(earlier, &berlin()),
            local_date(earlier, &nepal())
        );
    }

    #[test]
    fn last_seven_days_is_today_and_the_six_before_oldest_first() {
        let days = last_days(date(2026, 12, 16), 7);
        assert_eq!(days.first(), Some(&date(2026, 12, 10)));
        assert_eq!(days.last(), Some(&date(2026, 12, 16)));
        assert_eq!(days.len(), 7);
        let across = last_days(date(2026, 3, 2), 3);
        assert_eq!(
            across,
            [date(2026, 2, 28), date(2026, 3, 1), date(2026, 3, 2)]
        );
    }

    #[test]
    fn keys() {
        assert_eq!(day_key(date(2026, 12, 6)), "2026-12-06");
        assert_eq!(month_key(date(2026, 3, 29)), "2026-03");
    }
}
