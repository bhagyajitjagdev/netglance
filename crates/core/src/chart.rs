//! The arithmetic of the history charts, kept free of GTK so it can be
//! tested: a scale with round tick values, bar rectangles in a plot, and the
//! bar under a pointer. The widget in the app only draws what this returns.
//! The rules are the mockup's (`ui-mockup.html`, "charts"): ticks step by 1,
//! 2, 2.5 or 5 times a power of ten; download and upload sit side by side,
//! 2 px apart; bars are at most 24 px wide, and a value above zero is at
//! least 1.5 px tall. Evidence: app 2.2.

/// A vertical scale in bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Scale {
    /// The top of the scale: the last tick.
    pub top: f64,
    /// Tick values from 0 to `top`, evenly spaced.
    pub ticks: Vec<f64>,
}

/// A scale of about four steps that holds `max`.
pub fn scale(max: u64) -> Scale {
    let max = (max as f64).max(1.0);
    let raw = max / 4.0;
    let power = 10f64.powf(raw.log10().floor());
    let m = raw / power;
    let step = power
        * if m <= 1.0 {
            1.0
        } else if m <= 2.0 {
            2.0
        } else if m <= 2.5 {
            2.5
        } else if m <= 5.0 {
            5.0
        } else {
            10.0
        };
    let mut ticks = Vec::new();
    let mut i = 0u32;
    loop {
        let v = step * f64::from(i);
        ticks.push(v);
        if v >= max - step * 0.001 || i > 100 {
            break;
        }
        i += 1;
    }
    let top = ticks.last().copied().unwrap_or(max);
    Scale { top, ticks }
}

/// A tick label in the unit the scale's top calls for: `2 GB`, `0.25 kB`.
/// `per` is appended to the unit (`"/s"` for speeds).
pub fn tick_label(v: f64, top: f64, per: &str) -> String {
    if v == 0.0 {
        return "0".to_owned();
    }
    const UNITS: [&str; 4] = ["kB", "MB", "GB", "TB"];
    let mut level = 0;
    while level < UNITS.len() - 1 && top >= 999.5 * 1000f64.powi(level as i32 + 1) {
        level += 1;
    }
    let value = v / 1000f64.powi(level as i32 + 1);
    // Two decimals at most, without trailing zeros: 0.25, 2.5, 2.
    let text = format!("{value:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text} {}{per}", UNITS[level])
}

/// A rectangle in plot coordinates: x from the plot's left, y from its top.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The two bars of one column; `None` where the value is zero.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Column {
    /// The column's centre.
    pub centre: f64,
    pub down: Option<Rect>,
    pub up: Option<Rect>,
}

/// Bars are never wider than this, in pixels.
pub const MAX_BAR: f64 = 24.0;
/// The gap between a column's two bars.
const PAIR_GAP: f64 = 2.0;
/// The shortest bar for a value above zero.
const MIN_HEIGHT: f64 = 1.5;

/// The width of each bar for `n` columns in a plot `width` wide, `cap` at most.
pub fn bar_width(n: usize, width: f64, cap: f64) -> f64 {
    let band = width / n.max(1) as f64;
    let air = 12f64.min(band * 0.34);
    ((band - PAIR_GAP - air) / 2.0).floor().clamp(2.0, cap)
}

/// Lays out one column per value pair (download, upload) in a plot of the
/// given size, against `scale`.
pub fn columns(
    values: &[(u64, u64)],
    width: f64,
    height: f64,
    scale: &Scale,
    cap: f64,
) -> Vec<Column> {
    let n = values.len().max(1);
    let band = width / n as f64;
    let bw = bar_width(n, width, cap);
    let bar = |x: f64, v: u64| -> Option<Rect> {
        if v == 0 || scale.top <= 0.0 {
            return None;
        }
        let h = (v as f64 / scale.top * height).clamp(MIN_HEIGHT, height);
        Some(Rect {
            x,
            y: height - h,
            width: bw,
            height: h,
        })
    };
    values
        .iter()
        .enumerate()
        .map(|(i, &(down, up))| {
            let centre = band * i as f64 + band / 2.0;
            Column {
                centre,
                down: bar(centre - bw - PAIR_GAP / 2.0, down),
                up: bar(centre + PAIR_GAP / 2.0, up),
            }
        })
        .collect()
}

/// The column under a pointer at `x` (from the plot's left), if any.
pub fn column_at(x: f64, n: usize, width: f64) -> Option<usize> {
    if n == 0 || !(0.0..width).contains(&x) {
        return None;
    }
    let i = (x / (width / n as f64)).floor() as usize;
    (i < n).then_some(i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_from_bytes_to_terabytes() {
        let s = scale(800);
        assert_eq!(s.ticks, [0.0, 200.0, 400.0, 600.0, 800.0]);
        assert_eq!(tick_label(200.0, s.top, ""), "0.2 kB");

        let s = scale(7_950_000_000);
        assert_eq!(s.top, 8e9);
        assert_eq!(s.ticks.len(), 5);
        assert_eq!(tick_label(2e9, s.top, ""), "2 GB");

        let s = scale(5_100_000_000_000);
        assert_eq!(s.top, 6e12);
        assert_eq!(tick_label(2e12, s.top, ""), "2 TB");

        let s = scale(14_100_000);
        assert_eq!(s.top, 15e6);
        assert_eq!(tick_label(5e6, s.top, "/s"), "5 MB/s");
    }

    #[test]
    fn ticks_are_evenly_spaced_and_round() {
        for max in [1u64, 7, 99, 1234, 456_789, 98_765_432_100] {
            let s = scale(max);
            assert!(s.top >= max as f64, "{max}: top {}", s.top);
            assert!((4..=6).contains(&s.ticks.len()), "{max}: {:?}", s.ticks);
            let step = s.ticks[1];
            let mantissa = step / 10f64.powf(step.log10().floor());
            assert!(
                [1.0, 2.0, 2.5, 5.0]
                    .iter()
                    .any(|m| (m - mantissa).abs() < 1e-9),
                "{max}: step {step}"
            );
            for pair in s.ticks.windows(2) {
                assert!((pair[1] - pair[0] - step).abs() < step * 1e-9);
            }
        }
    }

    #[test]
    fn all_zero_data_draws_no_bars() {
        let s = scale(0);
        assert_eq!(s.top, 1.0);
        let cols = columns(&[(0, 0); 7], 300.0, 100.0, &s, MAX_BAR);
        assert!(cols.iter().all(|c| c.down.is_none() && c.up.is_none()));
    }

    #[test]
    fn one_bar_is_capped_and_centred() {
        let s = scale(100);
        let cols = columns(&[(100, 50)], 500.0, 200.0, &s, MAX_BAR);
        let c = cols[0];
        assert_eq!(c.centre, 250.0);
        let down = c.down.expect("down");
        let up = c.up.expect("up");
        assert_eq!(down.width, MAX_BAR);
        assert_eq!(down.height, 200.0);
        assert_eq!(up.height, 100.0);
        assert_eq!(up.x - (down.x + down.width), 2.0);
        assert!((c.centre - (down.x + down.width + 1.0)).abs() < 1e-9);
    }

    #[test]
    fn thirty_one_bars_fit_in_their_bands() {
        let values: Vec<(u64, u64)> = (0..31).map(|i| (1000 + i * 100, 300 + i * 10)).collect();
        let s = scale(4000);
        let width = 500.0;
        let cols = columns(&values, width, 218.0, &s, MAX_BAR);
        let band = width / 31.0;
        for (i, c) in cols.iter().enumerate() {
            let (down, up) = (c.down.expect("down"), c.up.expect("up"));
            assert!(down.x >= band * i as f64, "column {i}");
            assert!(up.x + up.width <= band * (i + 1) as f64, "column {i}");
            assert!(down.width >= 2.0 && down.width <= MAX_BAR);
        }
    }

    #[test]
    fn a_tiny_value_is_still_visible_and_no_bar_overflows() {
        let s = scale(8_000_000_000);
        let cols = columns(&[(1, 9_000_000_000)], 100.0, 100.0, &s, 12.0);
        assert_eq!(cols[0].down.expect("down").height, 1.5);
        assert_eq!(cols[0].up.expect("up").height, 100.0);
    }

    #[test]
    fn a_position_finds_its_column() {
        assert_eq!(column_at(0.0, 7, 350.0), Some(0));
        assert_eq!(column_at(349.9, 7, 350.0), Some(6));
        assert_eq!(column_at(175.0, 7, 350.0), Some(3));
        assert_eq!(column_at(350.0, 7, 350.0), None);
        assert_eq!(column_at(-1.0, 7, 350.0), None);
        assert_eq!(column_at(10.0, 0, 350.0), None);
    }
}
