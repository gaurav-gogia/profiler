//! Human-readable values and duration parsing.
use crate::metrics::Unit;

const GIB: f64 = (1u64 << 30) as f64;

pub fn duration(ns: f64) -> String {
    match ns {
        _ if ns >= 60e9 => format!("{:.0} m {:04.1} s", (ns / 60e9).floor(), ns % 60e9 / 1e9),
        _ if ns >= 1e9 => format!("{:.3} s", ns / 1e9),
        _ if ns >= 1e6 => format!("{:.2} ms", ns / 1e6),
        _ if ns >= 1e3 => format!("{:.1} us", ns / 1e3),
        _ => format!("{ns:.0} ns"),
    }
}

pub fn bytes(b: f64) -> String {
    if b < 0.0 {
        return format!("-{}", bytes(-b));
    }
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if b < 1024.0 {
        return format!("{b:.0} B");
    }
    let (mut v, mut i) = (b / 1024.0, 0);
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.2} {}", UNITS[i])
}

pub fn count(n: f64) -> String {
    let digits = format!("{n:.0}");
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn value(v: f64, unit: Unit) -> String {
    match unit {
        Unit::Nanoseconds => duration(v),
        Unit::Bytes => bytes(v),
        Unit::BytesPerSecond => format!("{}/s", bytes(v)),
        Unit::Count if v.fract() != 0.0 => format!("{v:.2}"),
        Unit::Count => count(v),
        Unit::Cores => format!("{v:.2} cores"),
        Unit::Percent => format!("{v:.2} %"),
        // Three digits would hide small ratios.
        Unit::Ratio if v != 0.0 && v.abs() < 0.1 => format!("{v:.5}"),
        Unit::Ratio => format!("{v:.3}"),
        Unit::NanosecondsPerByte => format!("{}/GiB", duration(v * GIB)),
    }
}

/// Parses `10ms`, `1.5s`, `250us`, `2m` or `1h` into nanoseconds.
pub fn parse_duration(s: &str) -> Result<u64, String> {
    let split = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
    let (number, unit) = s.split_at(split);
    let scale = match unit.trim() {
        "ns" => 1.0,
        "us" | "µs" => 1e3,
        "ms" => 1e6,
        "s" => 1e9,
        "m" | "min" => 60e9,
        "h" => 3600e9,
        "" => return Err("add a unit, for example 10ms or 2s".into()),
        u => return Err(format!("unknown unit '{u}'; use us, ms, s, m or h")),
    };
    let n: f64 = number.parse().map_err(|_| format!("'{number}' is not a number"))?;
    Ok((n * scale).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(duration(12_418_000_000.0), "12.418 s");
        assert_eq!(duration(125e9), "2 m 05.0 s");
        assert_eq!(duration(637_000.0), "637.0 us"); // must work with --ascii
        assert_eq!(bytes(1023.0), "1023 B");
        assert_eq!(bytes(1.5 * 1024.0 * 1024.0), "1.50 MiB");
        assert_eq!(bytes(-2048.0), "-2.00 KiB");
        assert_eq!(value(0.328, Unit::Ratio), "0.328");
        assert_eq!(value(0.0021, Unit::Ratio), "0.00210");
        assert_eq!(value(20.0, Unit::NanosecondsPerByte), "21.475 s/GiB");
        assert_eq!(count(1_234_567.0), "1,234,567");
        assert_eq!(count(12.0), "12");
    }

    #[test]
    fn parses_durations() {
        assert_eq!(parse_duration("10ms"), Ok(10_000_000));
        assert_eq!(parse_duration("1.5s"), Ok(1_500_000_000));
        assert!(parse_duration("10").unwrap_err().contains("unit"));
        assert!(parse_duration("ms").is_err());
        assert!(parse_duration("5 parsecs").is_err());
    }
}
