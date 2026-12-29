//! Where things go in a chart, as plain numbers. Nothing here knows about SVG.
use crate::ui::units;

/// Smaller spans, compared with the values, are widened. Otherwise the noise of equal runs would
/// fill the chart and look like a difference.
const SMALLEST_SPAN: f64 = 0.02;

/// A range of values along a line of pixels, with ticks at round numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct Axis {
    step: f64,
    /// The first tick is `first * step`.
    first: f64,
    steps: usize,
    decimals: usize,
    line: (f64, f64),
}

/// The smallest of 1, 2, 5, 10, 20, 50 and so on that is not below `least`, and the decimal places
/// it needs.
fn round_step(least: f64) -> (f64, usize) {
    let exponent = least.log10().floor() as i32;
    let unit = 10f64.powi(exponent);
    let factor = [1.0, 2.0, 5.0].into_iter().find(|f| f * unit >= least * (1.0 - 1e-9)).unwrap_or(10.0);
    let decimals = if factor == 10.0 { -exponent - 1 } else { -exponent };
    (factor * unit, decimals.max(0) as usize)
}

impl Axis {
    /// Covers all values. Starts at zero unless they fill less than half of the way from there.
    pub fn new(values: impl IntoIterator<Item = f64>, ticks: usize, line: (f64, f64)) -> Axis {
        let finite = values.into_iter().filter(|v| v.is_finite());
        let (low, high) = finite.fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| (l.min(v), h.max(v)));
        let (mut low, mut high) = if low > high { (0.0, 0.0) } else { (low, high) };
        if low >= 0.0 && low <= high / 2.0 {
            low = 0.0;
        } else if high <= 0.0 && high >= low / 2.0 {
            high = 0.0;
        }
        let least = SMALLEST_SPAN * low.abs().max(high.abs());
        if high - low < least {
            let middle = (low + high) / 2.0;
            (low, high) = (middle - least / 2.0, middle + least / 2.0);
        }
        if high <= low {
            high = low + 1.0;
        }
        Axis::over(low, high, round_step((high - low) / ticks.max(1) as f64), line)
    }

    /// From zero to `n`, with ticks at whole numbers.
    pub fn counting(n: usize, ticks: usize, line: (f64, f64)) -> Axis {
        let least = (n.max(1) as f64 / ticks.max(1) as f64).max(1.0);
        Axis::over(0.0, n.max(1) as f64, round_step(least), line)
    }

    fn over(low: f64, high: f64, (step, decimals): (f64, usize), line: (f64, f64)) -> Axis {
        // Rounding errors must not add an empty step at the ends.
        let (first, last) = ((low / step + 1e-9).floor(), (high / step - 1e-9).ceil());
        Axis { step, first, steps: (last - first).max(1.0) as usize, decimals, line }
    }

    fn end(&self) -> f64 {
        self.first + self.steps as f64
    }

    pub fn has_zero(&self) -> bool {
        self.first <= 0.0 && self.end() >= 0.0
    }

    /// The pixel of a value. Values outside end up at the nearer end.
    pub fn place(&self, value: f64) -> f64 {
        let part = ((value / self.step - self.first) / self.steps as f64).clamp(0.0, 1.0);
        self.line.0 + part * (self.line.1 - self.line.0)
    }

    /// Pixel and label of every tick.
    pub fn ticks(&self) -> Vec<(f64, String)> {
        let tick = |i| (self.first + i as f64) * self.step;
        (0..=self.steps).map(tick).map(|v| (self.place(v), self.label(v))).collect()
    }

    fn label(&self, value: f64) -> String {
        let digits = format!("{:.*}", self.decimals, value.abs());
        let (whole, fraction) = digits.split_once('.').unwrap_or((&digits, ""));
        let sign = if value < 0.0 && digits.contains(|c: char| ('1'..='9').contains(&c)) { "-" } else { "" };
        let dot = if fraction.is_empty() { "" } else { "." };
        format!("{sign}{}{dot}{fraction}", units::count(whole.parse().unwrap_or(0.0)))
    }
}

/// An estimate that is rather too large, because the font is not known here.
pub fn text_width(text: &str, size: f64) -> f64 {
    let width = |c: char| match c {
        'i' | 'j' | 'l' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '|' | '\'' | ' ' | '(' | ')' => 0.36,
        'm' | 'w' | 'M' | 'W' | '%' | '@' => 0.95,
        'A'..='Z' => 0.72,
        c if c.is_ascii() => 0.59,
        _ => 1.05,
    };
    text.chars().map(width).sum::<f64>() * size
}

/// Shortens a text to a width in pixels, marking the cut.
pub fn shorten(text: &str, width: f64, size: f64) -> String {
    const CUT: &str = "...";
    if text_width(text, size) <= width {
        return text.into();
    }
    let mut kept = String::new();
    for c in text.chars() {
        kept.push(c);
        if text_width(&kept, size) + text_width(CUT, size) > width {
            kept.pop();
            break;
        }
    }
    kept.trim_end().to_string() + CUT
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn labels(axis: &Axis) -> Vec<String> {
        axis.ticks().into_iter().map(|t| t.1).collect()
    }

    #[test]
    fn ticks_are_round() {
        let axis = |values: &[f64]| Axis::new(values.iter().copied(), 5, (0.0, 100.0));
        assert_eq!(labels(&axis(&[3.0, 9.3])), ["0", "2", "4", "6", "8", "10"]);
        assert_eq!(labels(&axis(&[0.1, 0.52])), ["0.0", "0.2", "0.4", "0.6"]);
        assert_eq!(labels(&axis(&[9_000.0, 12_000.0])), ["9,000", "10,000", "11,000", "12,000"]);
        assert_eq!(labels(&axis(&[-3.0, 1.0])), ["-3", "-2", "-1", "0", "1"]);
        assert_eq!(labels(&axis(&[0.0])).first().unwrap(), "0.0");
        assert_eq!(labels(&axis(&[])).last().unwrap(), "1.0");
        assert_eq!(labels(&Axis::counting(3, 8, (0.0, 1.0))), ["0", "1", "2", "3"]);
        assert_eq!(labels(&Axis::counting(33, 8, (0.0, 1.0))).last().unwrap(), "35");
    }

    #[test]
    fn small_differences_do_not_fill_the_chart() {
        let axis = Axis::new([5.0, 5.0001], 5, (0.0, 100.0));
        assert!(!axis.has_zero() && Axis::new([1.0, 5.0], 5, (0.0, 1.0)).has_zero());
        assert!((axis.place(5.0001) - axis.place(5.0)).abs() < 0.2, "{axis:?}");
    }

    #[test]
    fn texts_are_shortened() {
        assert_eq!(shorten("short", 100.0, 12.0), "short");
        let long = shorten("a very long name of a configuration", 100.0, 12.0);
        assert!(long.ends_with("...") && text_width(&long, 12.0) <= 100.0, "{long}");
        assert_eq!(shorten("漢漢漢漢漢漢漢漢漢漢", 60.0, 12.0), "漢漢漢...");
    }

    proptest! {
        #[test]
        fn ticks_cover_the_values(
            values in proptest::collection::vec(prop_oneof![-1e12..1e12f64, -1.0..1.0f64, 0.0..1e-9f64], 1..20),
            ticks in 1usize..12,
        ) {
            let axis = Axis::new(values.iter().copied(), ticks, (50.0, 700.0));
            let (low, high) = (axis.first * axis.step, axis.end() * axis.step);
            let room = axis.step * 1e-6;
            for v in &values {
                prop_assert!(low - room <= *v && *v <= high + room, "{v} is outside of {low} to {high}");
                prop_assert!((50.0..=700.0).contains(&axis.place(*v)));
            }
            let found = axis.ticks();
            prop_assert!((2..=ticks + 3).contains(&found.len()), "{} ticks", found.len());
            prop_assert!(found.windows(2).all(|t| t[0].0 < t[1].0 && t[0].1 != t[1].1), "{found:?}");
        }
    }
}
