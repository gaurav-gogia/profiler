use super::{Failure, Output};
use crate::boot;
use crate::host::{self, Host};
use crate::platform::Timer;
use crate::ui::report::{fit, paint, wrap};
use crate::ui::{theme, units};

#[cfg_attr(target_os = "linux", path = "doctor/linux.rs")]
#[cfg_attr(target_os = "macos", path = "doctor/macos.rs")]
#[cfg_attr(windows, path = "doctor/windows.rs")]
mod system;

enum State {
    Good,
    /// Works, but results are less precise or less complete.
    Limited,
    Missing,
}

struct Check {
    name: &'static str,
    state: State,
    finding: String,
    remedy: Option<String>,
}

fn check(name: &'static str, state: State, finding: impl Into<String>, remedy: Option<&str>) -> Check {
    Check { name, state, finding: finding.into(), remedy: remedy.map(Into::into) }
}

pub fn doctor(output: &Output) -> Result<u8, Failure> {
    let host = host::detect();
    let mut checks = system::accounting();
    checks.push(timer());
    checks.push(system::load());
    checks.push(system::frequency(&host));
    checks.push(last_boot(&host));
    if host.virtual_machine {
        let text = "virtual machine: timers are less precise and other guests add noise";
        checks.push(check("Hardware", State::Limited, text, Some("use a physical machine for final numbers")));
    }

    super::data::print(
        false,
        |w, layout| {
            use std::io::Write;
            let g = layout.glyphs;
            let about = format!("{}, kernel {}, {}, {} CPUs", host.os, host.kernel, host.cpu_model, host.cpus);
            writeln!(
                w,
                "\n {}  {}\n",
                paint(theme::TITLE, "highwater doctor"),
                fit(&about, layout.width.saturating_sub(20))
            )?;
            for c in &checks {
                let (mark, style) = match c.state {
                    State::Good => (g.ok, theme::GOOD),
                    State::Limited => (g.warn, theme::CAUTION),
                    State::Missing => (g.fail, theme::BAD),
                };
                let lines = wrap(&c.finding, layout.width.saturating_sub(23).max(20));
                for (i, line) in lines.iter().enumerate() {
                    let (mark, name) = if i == 0 { (mark, c.name) } else { ("", "") };
                    writeln!(w, " {} {name:<16} {line}", paint(style, format!("{mark:<2}")))?;
                }
                if let Some(r) = &c.remedy {
                    writeln!(w, " {:<19} {} {r}", "", paint(theme::NOTE, "fix:"))?;
                }
            }
            writeln!(w)
        },
        output,
    );
    Ok(0)
}

/// Caches from earlier runs are gone only after a real reboot.
fn last_boot(host: &Host) -> Check {
    let boot = boot::detect();
    if boot.id.is_none() {
        let text = format!("{}, so highwater cannot tell whether the machine was rebooted between runs", boot.source);
        return check("Last boot", State::Missing, text, None);
    }
    let since = match boot.uptime_ns.map(|t| t / 60_000_000_000) {
        None => "at an unknown time".into(),
        Some(minutes) if minutes < 120 => format!("{minutes} minutes ago"),
        Some(minutes) => format!("{} hours ago", minutes / 60),
    };
    let (text, remedy) = if let Some((why, remedy)) = system::reboot_is_incomplete() {
        (why, Some(remedy))
    } else if host.virtual_machine {
        ("rebooting a virtual machine does not empty the caches of its host", Some("reboot the host as well"))
    } else {
        return check("Last boot", State::Good, since, None);
    };
    check("Last boot", State::Limited, format!("{since}; {text}"), remedy)
}

/// Half a second at the shortest supported interval.
fn timer() -> Check {
    const TICKS: u64 = 500;
    let Ok(timer) = Timer::new(1_000_000) else {
        return check("Timer", State::Missing, "the system timer does not work", None);
    };
    let (mut elapsed, mut missed, mut late) = (0, 0, Vec::with_capacity(TICKS as usize));
    while elapsed < TICKS {
        let Ok(tick) = timer.wait(&mut elapsed) else { break };
        missed += tick.missed;
        late.push(tick.late_ns);
    }
    late.sort();
    let p99 = late.get(late.len() * 99 / 100).copied().unwrap_or(0);
    let text = format!("at 1 ms: 99 % of ticks within {}, {missed} of {TICKS} missed", units::duration(p99 as f64));
    if p99 < 500_000 && missed < TICKS / 100 {
        check("Timer", State::Good, text, None)
    } else {
        check("Timer", State::Limited, text, Some("use an interval of 10 ms or more, and stop other programs"))
    }
}
