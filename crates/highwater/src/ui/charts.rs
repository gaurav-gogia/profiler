//! Small text charts.

/// Averages `points` into at most `width` equal time slots. Empty slots repeat the last value.
fn slots(points: &[(u64, f64)], width: usize) -> Vec<f64> {
    let (Some(first), Some(last)) = (points.first(), points.last()) else { return Vec::new() };
    let width = width.min(points.len());
    let span = u128::from((last.0 - first.0).max(1));
    let mut sums = vec![(0.0, 0u32); width];
    for (t, v) in points {
        let i = ((u128::from(t - first.0) * width as u128 / span) as usize).min(width - 1);
        sums[i].0 += v;
        sums[i].1 += 1;
    }
    let mut previous = 0.0;
    let fill = |(sum, n): (f64, u32)| {
        if n > 0 {
            previous = sum / f64::from(n);
        }
        previous
    };
    sums.into_iter().map(fill).collect()
}

/// One line, scaled from zero to the maximum.
pub fn sparkline(points: &[(u64, f64)], width: usize, bars: &[char; 8]) -> String {
    let values = slots(points, width);
    let max = values.iter().copied().fold(0.0, f64::max);
    let bar = |v: &f64| if max > 0.0 { bars[((v / max * 7.0).round() as usize).min(7)] } else { bars[0] };
    values.iter().map(bar).collect()
}

/// Several lines from top to bottom, scaled from zero to the highest point.
pub fn area(points: &[(u64, f64)], width: usize, height: usize, bars: &[char; 8]) -> Vec<String> {
    let values = slots(points, width);
    let max = points.iter().map(|p| p.1).fold(0.0, f64::max);
    if max <= 0.0 {
        return Vec::new();
    }
    let eighths: Vec<usize> = values.iter().map(|v| (v / max * (height * 8) as f64).round() as usize).collect();
    (0..height)
        .rev()
        .map(|row| {
            let cell = |e: &usize| match e.saturating_sub(row * 8) {
                0 => ' ',
                n => bars[n.min(8) - 1],
            };
            eighths.iter().map(cell).collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::UNICODE;

    #[test]
    fn scales_from_zero() {
        let p = [(0, 0.0), (10, 50.0), (20, 100.0)];
        assert_eq!(sparkline(&p, 3, &UNICODE.bars), "▁▅█");
        assert_eq!(sparkline(&[], 10, &UNICODE.bars), "");
        assert_eq!(sparkline(&[(5, 0.0)], 10, &UNICODE.bars), "▁");
    }

    #[test]
    fn area_fills_from_the_bottom() {
        let p = [(0, 0.0), (10, 50.0), (20, 100.0)];
        assert_eq!(area(&p, 3, 2, &UNICODE.bars), ["  █", " ██"]);
        assert!(area(&[(0, 0.0)], 3, 2, &UNICODE.bars).is_empty());
    }
}
