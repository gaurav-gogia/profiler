use super::{Failure, INTERNAL, Output};
use crate::engine::{self, RunConfig};
use crate::metrics::{self as m, Def};
use crate::platform::{BackendChoice, Exit, LaunchSpec, OrphanPolicy};
use crate::stats::across::{median, ratio_interval};
use crate::ui::{overview, theme, units};
use std::ffi::OsString;
use std::io::Write;
use std::process::Stdio;

/// Coarsest first. The first one is the reference for the running time.
const INTERVALS_MS: [u64; 7] = [250, 100, 50, 20, 10, 5, 2];
/// Peaks this close to those of the finest usable interval count as stable.
const STABLE_PERCENT: f64 = 5.0;

/// Find a sampling interval for a program on this machine
///
/// Runs the program at several intervals in rotating order. Recommends the longest interval
/// whose CPU and memory peaks match those of the finest interval that does not slow the
/// program down. 'highwater run --interval auto' then uses the result.
#[derive(clap::Args)]
pub struct CalibrateArgs {
    /// Runs per interval
    #[arg(short = 'n', long, value_name = "N", default_value_t = 10, value_parser = clap::value_parser!(u32).range(3..))]
    runs: u32,
    /// Largest acceptable slowdown in percent
    #[arg(long, value_name = "PERCENT", default_value_t = 2.0)]
    max_slowdown: f64,
    /// The program and its arguments, after '--'. Its output is discarded
    #[arg(last = true, required = true, value_name = "PROGRAM")]
    command: Vec<OsString>,
}

#[derive(Default)]
struct Level {
    wall: Vec<f64>,
    cpu_peak: Vec<f64>,
    rss_peak: Vec<f64>,
    own_cpu: Vec<f64>,
}

#[derive(Clone, Debug)]
struct Row {
    ms: u64,
    slowdown: f64,
    slowdown_low: f64,
    cpu_peak: Option<f64>,
    rss_peak: Option<f64>,
}

/// Picks an interval from finest to coarsest. `None` if every interval slows the program down.
fn choose(rows: &[Row], max_slowdown: f64) -> Option<u64> {
    // Reject only what is clearly too slow: noise must not rule out an interval.
    let usable: Vec<&Row> = rows.iter().filter(|r| r.slowdown <= max_slowdown || r.slowdown_low <= 0.0).collect();
    let finest = usable.iter().min_by_key(|r| r.ms)?;
    let close = |a: Option<f64>, b: Option<f64>| match (a, b) {
        (Some(a), Some(b)) => (a - b).abs() <= b.abs() * STABLE_PERCENT / 100.0,
        (None, None) => true,
        _ => false,
    };
    // Every interval between the choice and the finest must agree, so one lucky match is not enough.
    let mut ordered = usable.clone();
    ordered.sort_by_key(|r| r.ms);
    let stable =
        ordered.iter().take_while(|r| close(r.cpu_peak, finest.cpu_peak) && close(r.rss_peak, finest.rss_peak));
    stable.last().map(|r| r.ms)
}

pub fn calibrate(args: CalibrateArgs, output: &Output) -> Result<u8, Failure> {
    let mut store = output.create_or_open_store()?;
    let program = args.command[0].to_string_lossy().into_owned();
    let mut levels: Vec<Level> = INTERVALS_MS.iter().map(|_| Level::default()).collect();
    let total = args.runs as usize * INTERVALS_MS.len();
    for i in 0..total {
        // Rotating the order spreads slow drift of the machine over all intervals.
        let round = i / INTERVALS_MS.len();
        let level = (i + round) % INTERVALS_MS.len();
        let spec = LaunchSpec {
            program: args.command[0].clone(),
            args: args.command[1..].to_vec(),
            cwd: None,
            env: Vec::new(),
            env_clear: false,
            stdin: Stdio::null(),
            stdout: Stdio::null(),
            stderr: Stdio::null(),
            backend: BackendChoice::Auto,
            processes: true, // as in the runs that will use the result
        };
        let config = RunConfig {
            interval_ns: INTERVALS_MS[level] * 1_000_000,
            timeout_ns: None,
            kill_after_ns: 0,
            orphans: OrphanPolicy::Kill,
        };
        let run = engine::run(spec, &config, None)?;
        if run.partial {
            return Ok(130);
        }
        if run.exit != Exit::Code(0) {
            return Err(Failure {
                message: format!("the program failed during calibration: {}", crate::ui::report::exit_text(run.exit)),
                hint: Some("calibration needs a program that succeeds every time".into()),
                code: INTERNAL,
            });
        }
        let value = |d: &Def| run.metrics.iter().find(|x| x.def == d).and_then(|x| x.value());
        let l = &mut levels[level];
        for (list, def) in [
            (&mut l.wall, m::TIME_WALL),
            (&mut l.cpu_peak, m::CPU_PEAK_CORES),
            (&mut l.rss_peak, m::RSS_TREE_PEAK),
            (&mut l.own_cpu, m::PROFILER_CPU_PCT),
        ] {
            list.extend(value(def));
        }
        if i == 0 && !output.quiet {
            let one = value(m::TIME_WALL).unwrap_or(0.0);
            crate::ui::term::status(format_args!(
                " {total} runs, about {} in total",
                units::duration(one * total as f64)
            ));
        }
    }

    let rows: Vec<Row> = INTERVALS_MS
        .iter()
        .zip(&levels)
        .map(|(&ms, l)| {
            let base = &levels[0].wall;
            let ratio = median(&l.wall).unwrap_or(1.0) / median(base).unwrap_or(1.0);
            let low = if ms == INTERVALS_MS[0] { 1.0 } else { ratio_interval(base, &l.wall).0 };
            Row {
                ms,
                slowdown: (ratio - 1.0) * 100.0,
                slowdown_low: (low - 1.0) * 100.0,
                cpu_peak: median(&l.cpu_peak),
                rss_peak: median(&l.rss_peak),
            }
        })
        .collect();
    let choice = choose(&rows, args.max_slowdown);
    if !output.quiet {
        super::data::print(
            false,
            |w, layout| {
                let cells: Vec<Vec<String>> = rows
                    .iter()
                    .zip(&levels)
                    .map(|(r, l)| {
                        let show = |v: Option<f64>, u| v.map_or("n/a".into(), |v| units::value(v, u));
                        vec![
                            format!("{} ms", r.ms),
                            show(median(&l.wall), m::Unit::Nanoseconds),
                            format!("{:+.1} %", r.slowdown),
                            show(r.cpu_peak, m::Unit::Cores),
                            show(r.rss_peak, m::Unit::Bytes),
                            show(median(&l.own_cpu), m::Unit::Percent),
                            if Some(r.ms) == choice { "recommended".into() } else { String::new() },
                        ]
                    })
                    .collect();
                let head = ["Interval", "Wall", "Slowdown", "CPU peak", "RSS peak", "Profiler CPU", ""];
                std::io::Write::write_all(w, b"\n")?;
                overview::aligned(w, &head, &cells, 0, layout.width)?;
                std::io::Write::write_all(w, b"\n")
            },
            output,
        );
    }
    let Some(ms) = choice else {
        return Err(Failure {
            message: "every interval slows this program down by more than the limit".into(),
            hint: Some("raise --max-slowdown, or measure on a quieter machine".into()),
            code: INTERNAL,
        });
    };
    let details = serde_json::json!({ "runs": args.runs, "max_slowdown_pct": args.max_slowdown, "levels": rows.iter().map(|r| {
        serde_json::json!({ "interval_ms": r.ms, "slowdown_pct": r.slowdown, "cpu_peak_cores": r.cpu_peak, "rss_peak": r.rss_peak })
    }).collect::<Vec<_>>() });
    store.save_calibration(&program, ms * 1_000_000, &jiff::Timestamp::now().to_string(), &details.to_string())?;
    if !output.quiet {
        // A closed pipe is not worth an error.
        let _ = writeln!(
            crate::ui::term::stdout(),
            " {}{ms}ms{:#} is saved for {program}; use it with: highwater run --interval auto -- {program}",
            theme::TITLE,
            theme::TITLE
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(ms: u64, slowdown: f64, peak: f64) -> Row {
        Row { ms, slowdown, slowdown_low: slowdown - 0.5, cpu_peak: Some(peak), rss_peak: Some(100.0) }
    }

    #[test]
    fn picks_the_longest_stable_interval() {
        let rows = [row(250, 0.0, 1.0), row(100, 0.1, 2.0), row(50, 0.1, 3.9), row(20, 0.3, 4.0), row(10, 0.4, 4.0)];
        assert_eq!(choose(&rows, 2.0), Some(50));
    }

    #[test]
    fn skips_intervals_that_slow_the_program() {
        let rows = [row(250, 0.0, 1.0), row(50, 0.5, 3.0), row(10, 9.0, 4.0)];
        assert_eq!(choose(&rows, 2.0), Some(50));
        // A large but uncertain slowdown is noise.
        let rows = [row(250, 0.0, 4.0), Row { slowdown_low: -3.0, ..row(10, 5.0, 4.0) }];
        assert_eq!(choose(&rows, 2.0), Some(250));
    }

    #[test]
    fn a_lucky_match_at_a_coarse_interval_does_not_count() {
        let rows = [row(250, 0.0, 4.0), row(50, 0.0, 3.0), row(10, 0.0, 4.0)];
        assert_eq!(choose(&rows, 2.0), Some(10));
    }
}
