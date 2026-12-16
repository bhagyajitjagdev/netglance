//! Formatting speeds and totals: the rules of the mockup's script
//! (`ui-mockup.html`, "formatting rules"), which is the reference. The
//! strings must match it exactly; a test compares them with its output.
//!
//! - Three significant digits: `1.23`, `12.3`, `123`.
//! - Speeds in one of three families: bytes in thousands (`kB/s`, the
//!   default), bytes in 1024s (`KiB/s`), or bits (`kbit/s`).
//! - Auto steps up a unit at once when the rounded number would reach 1000,
//!   and down after 5 seconds below 0.9 of the unit, or at once below a tenth
//!   of it. It never goes below the family's first unit, so idle chatter
//!   reads `0.04 kB/s` and only a true zero reads `0.00`.
//! - Totals use bytes in thousands with the same three digits: `2.26 GB`.

/// Which units speeds are shown in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    /// Bytes counted in thousands: kB/s, MB/s, GB/s.
    Bytes,
    /// Bytes counted in 1024s: KiB/s, MiB/s, GiB/s.
    BinaryBytes,
    /// Bits counted in thousands: kbit/s, Mbit/s, Gbit/s.
    Bits,
}

impl Family {
    /// The settings' name for the family.
    pub fn key(self) -> &'static str {
        match self {
            Family::Bytes => "bytes",
            Family::BinaryBytes => "binary-bytes",
            Family::Bits => "bits",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "bytes" => Some(Family::Bytes),
            "binary-bytes" => Some(Family::BinaryBytes),
            "bits" => Some(Family::Bits),
            _ => None,
        }
    }

    /// Every rate unit of the family, smallest first.
    pub fn rate_units(self) -> [&'static str; 4] {
        match self {
            Family::Bytes => ["kB/s", "MB/s", "GB/s", "TB/s"],
            Family::BinaryBytes => ["KiB/s", "MiB/s", "GiB/s", "TiB/s"],
            Family::Bits => ["kbit/s", "Mbit/s", "Gbit/s", "Tbit/s"],
        }
    }

    fn step(self) -> f64 {
        match self {
            Family::BinaryBytes => 1024.0,
            Family::Bytes | Family::Bits => 1000.0,
        }
    }

    fn factor(self) -> f64 {
        match self {
            Family::Bits => 8.0,
            Family::Bytes | Family::BinaryBytes => 1.0,
        }
    }
}

/// The widest numbers a speed can show; the top bar sizes its number slot
/// for these (`Panel1.NumberSamples`).
pub const NUMBER_SAMPLES: [&str; 3] = ["8.88", "88.8", "888"];

/// Seconds below 0.9 of the unit before Auto steps down.
pub const STEP_DOWN_SECONDS: f64 = 5.0;
const TOP_LEVEL: usize = 3;

/// JavaScript's `toFixed`: the nearest number with `digits` decimals, the
/// larger one on an exact tie. Rust's own formatting rounds exact ties to
/// even (1.125 would give "1.12" where the mockup shows "1.13"), so the
/// rounding is done on the exact decimal expansion instead.
fn to_fixed(v: f64, digits: usize) -> String {
    let v = if v.is_finite() && v > 0.0 { v } else { 0.0 };
    let exact = format!("{v:.80}");
    let (int, frac) = exact.split_once('.').unwrap_or((&exact, ""));
    let kept: String = frac.chars().take(digits).collect();
    let next = frac.as_bytes().get(digits).copied().unwrap_or(b'0');
    let mut n: u128 = format!("{int}{kept}").parse().unwrap_or(0);
    if next >= b'5' {
        n += 1;
    }
    let text = format!("{n:0>width$}", width = digits + 1);
    if digits == 0 {
        return text;
    }
    let (whole, part) = text.split_at(text.len() - digits);
    format!("{whole}.{part}")
}

/// JavaScript's `Math.round` for numbers that are not negative.
fn js_round(v: f64) -> String {
    let v = if v.is_finite() && v > 0.0 { v } else { 0.0 };
    format!("{:.0}", (v + 0.5).floor())
}

/// Three significant digits: `9.99`, `10.0`, `123`.
pub fn number(v: f64) -> String {
    if v < 9.995 {
        to_fixed(v, 2)
    } else if v < 99.95 {
        to_fixed(v, 1)
    } else {
        js_round(v)
    }
}

/// A speed in a fixed unit: `level` 0 is the family's first unit (kB/s).
pub fn fixed(bytes_per_sec: f64, family: Family, level: usize) -> (String, &'static str) {
    let level = level.min(TOP_LEVEL);
    let v = bytes_per_sec * family.factor() / family.step().powi(level as i32 + 1);
    (number(v), family.rate_units()[level])
}

/// Picks the unit as the speed changes, without flickering between two.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutoUnit {
    level: usize,
    /// Seconds spent below 0.9 of the current unit.
    below: f64,
}

impl AutoUnit {
    pub fn new() -> Self {
        Self::default()
    }

    /// Formats one speed; `seconds` is the time since the previous one.
    pub fn format(
        &mut self,
        bytes_per_sec: f64,
        family: Family,
        seconds: f64,
    ) -> (String, &'static str) {
        let step = family.step();
        let mut v = bytes_per_sec * family.factor() / step.powi(self.level as i32 + 1);
        while v >= 999.5 && self.level < TOP_LEVEL {
            self.level += 1;
            v /= step;
            self.below = 0.0;
        }
        if self.level > 0 && v < 0.9 {
            self.below += seconds;
            if v < 0.1 || self.below >= STEP_DOWN_SECONDS {
                while self.level > 0 && v < 0.9 {
                    self.level -= 1;
                    v *= step;
                }
                self.below = 0.0;
            }
        } else {
            self.below = 0.0;
        }
        (number(v), family.rate_units()[self.level])
    }
}

/// A total: `410 MB`, `2.26 GB`, `999 B`.
pub fn total(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 999.5 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    let text = if i == 0 { js_round(v) } else { number(v) };
    format!("{text} {}", UNITS[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mockup's output for its own traces, made by running its script
    /// (see the fixture's history in the Phase 1 Build notes).
    const MOCKUP: &str = include_str!("../fixtures/mockup-format.tsv");

    fn family(key: &str) -> Family {
        match key {
            "si" => Family::Bytes,
            "iec" => Family::BinaryBytes,
            "bit" => Family::Bits,
            other => panic!("unknown family {other}"),
        }
    }

    #[test]
    fn auto_matches_the_mockup_on_its_traces() {
        let mut runs: Vec<(String, AutoUnit, AutoUnit)> = Vec::new();
        let mut checked = 0;
        for line in MOCKUP.lines().filter(|l| l.starts_with("auto\t")) {
            let f: Vec<&str> = line.split('\t').collect();
            let run = format!("{}-{}", f[1], f[2]);
            if runs.last().map(|r| &r.0) != Some(&run) {
                runs.push((run.clone(), AutoUnit::new(), AutoUnit::new()));
            }
            let (_, down, up) = runs.last_mut().expect("run");
            let fam = family(f[1]);
            let rx: f64 = f[4].parse().expect("rx");
            let tx: f64 = f[5].parse().expect("tx");
            let (dn, du) = down.format(rx, fam, 1.0);
            let (un, uu) = up.format(tx, fam, 1.0);
            assert_eq!(
                (dn.as_str(), du, un.as_str(), uu),
                (f[6], f[7], f[8], f[9]),
                "{run} step {}",
                f[3]
            );
            checked += 1;
        }
        assert_eq!(checked, 3 * (36 + 11));
    }

    #[test]
    fn fixed_units_totals_and_numbers_match_the_mockup() {
        let mut checked = 0;
        for line in MOCKUP.lines() {
            let f: Vec<&str> = line.split('\t').collect();
            match f[0] {
                "fixed" => {
                    let level: usize = f[2].parse().expect("level");
                    let bps: f64 = f[3].parse().expect("bps");
                    let (n, u) = fixed(bps, family(f[1]), level);
                    assert_eq!((n.as_str(), u), (f[4], f[5]), "{line}");
                }
                "total" => {
                    let bytes: f64 = f[1].parse().expect("bytes");
                    assert_eq!(total(bytes as u64), f[2], "{line}");
                }
                "number" => {
                    let v: f64 = f[1].parse().expect("v");
                    assert_eq!(number(v), f[2], "{line}");
                }
                _ => continue,
            }
            checked += 1;
        }
        assert_eq!(checked, 3 * 3 * 11 + 15 + 14);
    }

    #[test]
    fn rounding_edges() {
        assert_eq!(number(9.994), "9.99");
        assert_eq!(number(9.995), "10.0");
        assert_eq!(number(99.94), "99.9");
        assert_eq!(number(99.95), "100");
        assert_eq!(number(999.4), "999");
        assert_eq!(number(1.125), "1.13");
        assert_eq!(number(0.0), "0.00");
    }

    #[test]
    fn auto_steps_up_at_once() {
        let mut a = AutoUnit::new();
        assert_eq!(
            a.format(999_400.0, Family::Bytes, 1.0),
            ("999".into(), "kB/s")
        );
        assert_eq!(
            a.format(999_500.0, Family::Bytes, 1.0),
            ("1.00".into(), "MB/s")
        );
    }

    #[test]
    fn auto_steps_down_after_five_seconds_below_nine_tenths() {
        let mut a = AutoUnit::new();
        a.format(2_000_000.0, Family::Bytes, 1.0);
        for second in 1..=4 {
            assert_eq!(
                a.format(500_000.0, Family::Bytes, 1.0),
                ("0.50".into(), "MB/s"),
                "second {second}"
            );
        }
        assert_eq!(
            a.format(500_000.0, Family::Bytes, 1.0),
            ("500".into(), "kB/s")
        );
    }

    #[test]
    fn the_delay_counts_seconds_not_samples() {
        let mut a = AutoUnit::new();
        a.format(2_000_000.0, Family::Bytes, 2.0);
        assert_eq!(a.format(500_000.0, Family::Bytes, 2.0).1, "MB/s");
        assert_eq!(a.format(500_000.0, Family::Bytes, 2.0).1, "MB/s");
        assert_eq!(a.format(500_000.0, Family::Bytes, 2.0).1, "kB/s");
    }

    #[test]
    fn auto_steps_down_at_once_below_a_tenth() {
        let mut a = AutoUnit::new();
        a.format(2_000_000.0, Family::Bytes, 1.0);
        assert_eq!(
            a.format(64_000.0, Family::Bytes, 1.0),
            ("64.0".into(), "kB/s")
        );
    }

    #[test]
    fn going_back_up_resets_the_delay() {
        let mut a = AutoUnit::new();
        a.format(2_000_000.0, Family::Bytes, 1.0);
        for _ in 0..4 {
            a.format(500_000.0, Family::Bytes, 1.0);
        }
        a.format(950_000.0, Family::Bytes, 1.0);
        assert_eq!(a.format(500_000.0, Family::Bytes, 1.0).1, "MB/s");
    }

    #[test]
    fn auto_never_goes_below_the_first_unit() {
        let mut a = AutoUnit::new();
        assert_eq!(a.format(40.0, Family::Bytes, 1.0), ("0.04".into(), "kB/s"));
        assert_eq!(a.format(0.0, Family::Bytes, 1.0), ("0.00".into(), "kB/s"));
    }

    #[test]
    fn every_family_has_its_own_units_and_base() {
        let mut bits = AutoUnit::new();
        assert_eq!(
            bits.format(12_300_000.0, Family::Bits, 1.0),
            ("98.4".into(), "Mbit/s")
        );
        let mut binary = AutoUnit::new();
        assert_eq!(
            binary.format(1_048_576.0, Family::BinaryBytes, 1.0),
            ("1.00".into(), "MiB/s")
        );
        let mut bytes = AutoUnit::new();
        assert_eq!(
            bytes.format(12_300_000.0, Family::Bytes, 1.0),
            ("12.3".into(), "MB/s")
        );
    }

    #[test]
    fn auto_numbers_are_never_more_than_four_characters() {
        for family in [Family::Bytes, Family::BinaryBytes, Family::Bits] {
            let mut a = AutoUnit::new();
            let mut bps = 1.0;
            while bps < 1e13 {
                let (n, _) = a.format(bps, family, 1.0);
                assert!(n.len() <= 4, "{family:?} {bps}: {n}");
                bps *= 1.07;
            }
        }
    }

    #[test]
    fn family_keys_round_trip() {
        for f in [Family::Bytes, Family::BinaryBytes, Family::Bits] {
            assert_eq!(Family::from_key(f.key()), Some(f));
        }
        assert_eq!(Family::from_key("furlongs"), None);
    }

    #[test]
    fn totals() {
        assert_eq!(total(410_000_000), "410 MB");
        assert_eq!(total(2_260_000_000), "2.26 GB");
        assert_eq!(total(999), "999 B");
        assert_eq!(total(0), "0 B");
    }
}
