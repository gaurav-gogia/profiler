//! Metrics, warnings and the identity of the inputs, all calculated from the scans of one run.
use super::declare::Role;
use super::scan::{Size, State};
use crate::metrics::{self as m, Def, Metric, Quality};
use serde::Serialize;

/// A declared path with its size directly before and after the run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PathSizes {
    pub name: String,
    pub role: Role,
    pub path: String,
    pub before: Size,
    pub after: Size,
}

/// A value with its quality, or why there is none.
type Reading = Result<(f64, Quality), String>;

fn quality(size: &Size) -> Quality {
    let complete = matches!(size.state, State::Measured | State::Missing) && size.changed == 0;
    if complete { Quality::Exact } else { Quality::Estimated }
}

/// Sums what `read` returns for each path of a role.
fn total(paths: &[PathSizes], role: Role, read: impl Fn(&PathSizes) -> Reading) -> Reading {
    paths.iter().filter(|p| p.role == role).try_fold((0.0, Quality::Exact), |(sum, worst), p| {
        let (value, quality) = read(p)?;
        Ok((sum + value, worst.max(quality)))
    })
}

fn bytes(path: &PathSizes, size: &Size, value: Option<u64>) -> Reading {
    let unknown = || format!("the size of {} '{}' could not be read", path.role.as_str(), path.name);
    Ok((value.ok_or_else(unknown)? as f64, quality(size)))
}

fn combine(a: &Reading, b: &Reading, f: impl Fn(f64, f64) -> Reading) -> Reading {
    let ((a, qa), (b, qb)) = (a.clone()?, b.clone()?);
    let (value, quality) = f(a, b)?;
    Ok((value, quality.max(qa).max(qb)))
}

fn divide(a: &Reading, b: &Reading, zero: &str) -> Reading {
    combine(a, b, |a, b| if b > 0.0 { Ok((a / b, Quality::Exact)) } else { Err(zero.into()) })
}

fn reading(metrics: &[Metric], def: &Def) -> Reading {
    match metrics.iter().find(|x| x.def == def) {
        Some(x) => x.value().map(|v| (v, x.quality)).ok_or_else(|| x.source.to_string()),
        None => Err(format!("{} was not measured", def.id)),
    }
}

/// Totals and ratios. `still_writing` says that processes may have outlived the run.
pub fn metrics(paths: &[PathSizes], measured: &[Metric], still_writing: bool) -> Vec<Metric> {
    let mut out = Vec::new();
    let mut add = |def: &'static Def, value: Reading, source: &'static str| {
        out.push(match value {
            Ok((v, quality)) => Metric::new(def, v, quality, source),
            Err(reason) => Metric::missing(def, reason),
        });
    };
    let has = |role| paths.iter().any(|p| p.role == role);
    let late = if still_writing { Quality::Estimated } else { Quality::Exact };

    let input = total(paths, Role::Input, |p| {
        if p.before.state == State::Missing {
            return Err(format!("input '{}' did not exist", p.name));
        }
        bytes(p, &p.before, p.before.logical_bytes)
    });
    let after = |allocated: bool| {
        let value = move |s: &Size| if allocated { s.allocated_bytes } else { s.logical_bytes };
        let end = total(paths, Role::Output, move |p| bytes(p, &p.after, value(&p.after)));
        let start = total(paths, Role::Output, move |p| bytes(p, &p.before, value(&p.before)));
        // The file system may still change how much it sets aside, so this is never exact.
        let quality = if allocated { Quality::Estimated } else { late };
        let growth = combine(&end, &start, |a, b| Ok((a - b, quality)));
        (end.map(|(v, q)| (v, q.max(quality))), growth)
    };
    let ((output, growth), (allocated, allocated_growth)) = (after(false), after(true));

    if has(Role::Input) {
        add(m::SIZE_INPUT, input.clone(), "file lengths before the run");
    }
    if has(Role::Output) {
        add(m::SIZE_OUTPUT, output, "file lengths after the run");
        add(m::SIZE_OUTPUT_GROWTH, growth.clone(), "file lengths after and before the run");
        add(m::SIZE_OUTPUT_ALLOCATED, allocated, "space in use directly after the run");
        add(m::SIZE_OUTPUT_GROWTH_ALLOCATED, allocated_growth, "space in use directly after and before the run");
    }
    const EMPTY: &str = "the input is empty";
    if has(Role::Input) && has(Role::Output) {
        let grown = growth.clone().and_then(|(v, q)| {
            if v < 0.0 { Err("the output became smaller during the run".to_string()) } else { Ok((v, q)) }
        });
        let ratio = divide(&grown, &input, EMPTY);
        add(m::SIZE_GROWTH_PER_INPUT, ratio.clone(), "output growth / input size");
        add(m::SIZE_SAVED_PCT, ratio.map(|(v, q)| ((1.0 - v) * 100.0, q)), "1 - output growth / input size");
    }
    if has(Role::Input) {
        let seconds = reading(measured, m::TIME_WALL).map(|(ns, q)| (ns / 1e9, q));
        add(m::RATE_INPUT, divide(&input, &seconds, "the run took no time"), "input size / wall time");
        let cpu = reading(measured, m::CPU_TOTAL);
        add(m::CPU_PER_INPUT_BYTE, divide(&cpu, &input, EMPTY), "CPU time / input size");
    }
    if has(Role::Output) {
        let written = reading(measured, m::IO_WRITE_BYTES);
        let ratio = divide(&written, &growth, "the output did not grow");
        add(m::IO_WRITE_AMPLIFICATION, ratio, "bytes written to storage / output growth");
    }
    out
}

/// What the user must know before trusting the sizes.
pub fn warnings(paths: &[PathSizes]) -> Vec<String> {
    let mut out = Vec::new();
    for p in paths {
        let what = format!("{} '{}'", p.role.as_str(), p.name);
        for (moment, size) in [("before", &p.before), ("after", &p.after)] {
            let detail = size.detail.as_deref().unwrap_or("no reason given");
            match size.state {
                State::Unreadable => {
                    out.push(format!("the size of {what} {moment} the run is unknown: {detail}"));
                }
                State::Partial => out.push(format!(
                    "the size of {what} {moment} the run is too small: {} entries could not be read, the first is {detail}",
                    size.errors
                )),
                State::Measured | State::Missing => {}
            }
            if size.changed > 0 {
                out.push(format!(
                    "{} entries of {what} disappeared while its size {moment} the run was measured",
                    size.changed
                ));
            }
        }
        let content = |s: &Size| (s.state, s.logical_bytes, s.files, s.newest_mtime_ns);
        if p.role == Role::Input && content(&p.before) != content(&p.after) {
            out.push(format!("{what} changed during the run"));
        }
    }
    out
}

/// Identifies the content of the inputs without reading it. `None` if there are no inputs or if
/// one of them is not fully known.
pub fn input_key<'a>(inputs: impl Iterator<Item = (&'a str, &'a Size)>) -> Option<String> {
    let mut parts = Vec::new();
    for (path, size) in inputs {
        if quality(size) != Quality::Exact || size.state == State::Missing {
            return None;
        }
        parts.push(serde_json::json!([path, size.logical_bytes, size.files, size.newest_mtime_ns]));
    }
    (!parts.is_empty()).then(|| serde_json::Value::from(parts).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sizes::Kind;

    fn size(bytes: u64) -> Size {
        Size {
            state: State::Measured,
            kind: Some(Kind::File),
            logical_bytes: Some(bytes),
            allocated_bytes: Some(bytes.next_multiple_of(4096)),
            files: 1,
            directories: 0,
            links: 0,
            others: 0,
            shared_links: 0,
            newest_mtime_ns: Some(7),
            errors: 0,
            changed: 0,
            scan_ns: 1,
            detail: None,
        }
    }

    fn missing() -> Size {
        let nothing = Size { allocated_bytes: Some(0), newest_mtime_ns: None, ..size(0) };
        Size { state: State::Missing, kind: None, files: 0, ..nothing }
    }

    fn unreadable() -> Size {
        let detail = Some("x: denied".into());
        Size { state: State::Unreadable, logical_bytes: None, allocated_bytes: None, errors: 1, detail, ..missing() }
    }

    fn path(role: Role, before: Size, after: Size) -> PathSizes {
        PathSizes { name: role.as_str().into(), role, path: "/p".into(), before, after }
    }

    fn measured() -> Vec<Metric> {
        vec![
            Metric::new(m::TIME_WALL, 2e9, Quality::Exact, "x"),
            Metric::new(m::CPU_TOTAL, 4000.0, Quality::Exact, "x"),
            Metric::missing(m::IO_WRITE_BYTES, "no counter on this system"),
        ]
    }

    #[track_caller]
    fn check(metrics: &[Metric], def: &Def, value: f64, quality: Quality) {
        let found = metrics.iter().find(|x| x.def == def).unwrap();
        assert_eq!((found.value(), found.quality), (Some(value), quality), "{}: {}", def.id, found.source);
    }

    #[track_caller]
    fn reason(metrics: &[Metric], def: &Def) -> String {
        let found = metrics.iter().find(|x| x.def == def).unwrap();
        assert_eq!(found.value(), None, "{}", def.id);
        found.source.to_string()
    }

    #[test]
    fn growth_counts_and_not_the_total() {
        let paths = [path(Role::Input, size(1000), size(1000)), path(Role::Output, size(500), size(750))];
        let all = metrics(&paths, &measured(), false);
        check(&all, m::SIZE_INPUT, 1000.0, Quality::Exact);
        check(&all, m::SIZE_OUTPUT, 750.0, Quality::Exact);
        check(&all, m::SIZE_OUTPUT_GROWTH, 250.0, Quality::Exact);
        check(&all, m::SIZE_OUTPUT_ALLOCATED, 4096.0, Quality::Estimated);
        check(&all, m::SIZE_OUTPUT_GROWTH_ALLOCATED, 0.0, Quality::Estimated);
        check(&all, m::SIZE_GROWTH_PER_INPUT, 0.25, Quality::Exact);
        check(&all, m::SIZE_SAVED_PCT, 75.0, Quality::Exact);
        check(&all, m::RATE_INPUT, 500.0, Quality::Exact);
        check(&all, m::CPU_PER_INPUT_BYTE, 4.0, Quality::Exact);
        assert_eq!(reason(&all, m::IO_WRITE_AMPLIFICATION), "no counter on this system");
        assert_eq!(all.len(), m::SIZES.len());
        assert!(warnings(&paths).is_empty());
    }

    #[test]
    fn only_what_was_declared_is_reported() {
        let ids = |role| -> Vec<_> {
            metrics(&[path(role, size(1), size(1))], &measured(), false).iter().map(|x| x.def.id).collect()
        };
        assert_eq!(ids(Role::Input), ["size.input", "rate.input", "cpu.per_input_byte"]);
        assert!(!ids(Role::Output).contains(&"size.growth_per_input"));
        assert!(metrics(&[], &measured(), false).is_empty());
    }

    #[test]
    fn a_new_output_grows_from_zero() {
        let paths = [path(Role::Input, size(100), size(100)), path(Role::Output, missing(), size(50))];
        let all = metrics(&paths, &measured(), false);
        check(&all, m::SIZE_OUTPUT_GROWTH, 50.0, Quality::Exact);
        check(&all, m::SIZE_GROWTH_PER_INPUT, 0.5, Quality::Exact);
    }

    #[test]
    fn nothing_is_divided_by_zero() {
        let paths = [path(Role::Input, size(0), size(0)), path(Role::Output, size(9), size(9))];
        let written = vec![Metric::new(m::IO_WRITE_BYTES, 5.0, Quality::Exact, "x")];
        let all = metrics(&paths, &written, false);
        assert_eq!(reason(&all, m::SIZE_GROWTH_PER_INPUT), "the input is empty");
        assert_eq!(reason(&all, m::SIZE_SAVED_PCT), "the input is empty");
        assert_eq!(reason(&all, m::IO_WRITE_AMPLIFICATION), "the output did not grow");
        assert!(reason(&all, m::RATE_INPUT).contains("time.wall"));

        let shrunk = [path(Role::Input, size(9), size(9)), path(Role::Output, size(9), size(1))];
        let all = metrics(&shrunk, &written, false);
        check(&all, m::SIZE_OUTPUT_GROWTH, -8.0, Quality::Exact);
        assert!(reason(&all, m::SIZE_SAVED_PCT).contains("smaller"));
    }

    #[test]
    fn doubt_is_passed_on() {
        let partial = Size { state: State::Partial, errors: 2, detail: Some("a: denied".into()), ..size(40) };
        let paths = [path(Role::Input, size(100), size(100)), path(Role::Output, missing(), partial)];
        let all = metrics(&paths, &measured(), false);
        check(&all, m::SIZE_GROWTH_PER_INPUT, 0.4, Quality::Estimated);
        check(&all, m::RATE_INPUT, 50.0, Quality::Exact);
        assert!(warnings(&paths)[0].contains("2 entries could not be read, the first is a: denied"));

        let paths = [path(Role::Input, size(100), size(100)), path(Role::Output, missing(), unreadable())];
        let all = metrics(&paths, &measured(), false);
        assert!(reason(&all, m::SIZE_OUTPUT_GROWTH).contains("could not be read"));
        assert!(reason(&all, m::SIZE_GROWTH_PER_INPUT).contains("could not be read"));
        assert!(warnings(&paths)[0].contains("is unknown: x: denied"));

        let paths = [path(Role::Output, missing(), size(1))];
        check(&metrics(&paths, &measured(), true), m::SIZE_OUTPUT_GROWTH, 1.0, Quality::Estimated);
    }

    #[test]
    fn a_changed_input_is_reported() {
        let later = Size { newest_mtime_ns: Some(8), ..size(5) };
        assert_eq!(warnings(&[path(Role::Input, size(5), later.clone())]), ["input 'input' changed during the run"]);
        assert!(warnings(&[path(Role::Output, size(5), later)]).is_empty());
    }

    #[test]
    fn the_key_changes_with_the_content() {
        let key = |path: &str, size: &Size| input_key([(path, size)].into_iter());
        let base = key("/a", &size(5)).unwrap();
        assert_eq!(key("/a", &Size { scan_ns: 99, ..size(5) }).unwrap(), base);
        assert_ne!(key("/b", &size(5)).unwrap(), base);
        assert_ne!(key("/a", &size(6)).unwrap(), base);
        assert_ne!(key("/a", &Size { newest_mtime_ns: Some(8), ..size(5) }).unwrap(), base);
        assert_eq!(key("/a", &unreadable()), None);
        assert_eq!(key("/a", &missing()), None);
        assert_eq!(input_key(std::iter::empty()), None);
    }
}
