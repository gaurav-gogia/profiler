//! Options that select stored runs, shared by every command that works on them.
use super::{Failure, USAGE};
use crate::record::{MarkKind, RunRecord};
use crate::store::{BootFilter, ExitFilter, ExperimentFilter, Filter, Query, Selector, Warmup};
use clap::ValueEnum;
use std::collections::BTreeSet;

pub const SELECTORS: &str = "\
Selecting runs:
  42 or #42   the run with this id
  40..57      all runs from 40 to 57
  last        the most recent run
  NAME        runs with this label (label:NAME if it looks like something else)
  tag:NAME    runs with this tag
  group:N     all repetitions started by one command
Several selectors add up. Filters then keep only the runs that fit all of them.
Warmup runs are left out unless selected by id or with --warmup.";

#[derive(clap::Args)]
#[command(next_help_heading = "Filters")]
pub struct Filters {
    /// Only programs whose name contains this text
    #[arg(long, value_name = "TEXT")]
    program: Option<String>,
    /// Only runs with this label. Repeat it to allow several
    #[arg(long, value_name = "NAME")]
    label: Vec<String>,
    /// Only runs with this tag. Repeat it to require several
    #[arg(long, value_name = "NAME")]
    tag: Vec<String>,
    /// Only runs started at or after this UTC time, for example 2026-12-23
    #[arg(long, value_name = "DATE", value_parser = date)]
    since: Option<String>,
    /// Only runs started before this UTC time
    #[arg(long, value_name = "DATE", value_parser = date)]
    until: Option<String>,
    /// Only runs from this machine; 'highwater list --by host' shows the numbers
    #[arg(long, value_name = "N")]
    host: Option<i64>,
    /// Only runs that succeeded or failed
    #[arg(long, value_name = "RESULT", value_enum, default_value = "any", hide_default_value = true)]
    exit: ExitFilter,
    /// Only runs that have this note, with this value if one is given (repeatable)
    #[arg(long, value_name = "KEY[=VALUE]", value_parser = note_filter)]
    note: Vec<(String, Option<String>)>,
    /// Only the first run of each command, or on each declared input, since the machine was
    /// booted, or only later ones
    #[arg(long, value_name = "WHICH", value_enum)]
    boot: Option<BootFilter>,
    /// Only runs of this experiment, by the name in its benchmark file or by its number
    #[arg(long, value_name = "NAME|N")]
    experiment: Option<ExperimentFilter>,
    /// Only runs of experiments with this value of a matrix key. Repeat it to require several
    #[arg(long, value_name = "NAME=VALUE", value_parser = factor)]
    factor: Vec<(String, String)>,
    /// What to do with warmup runs
    #[arg(long, value_name = "HOW", value_enum)]
    warmup: Option<Warmup>,
}

/// Dates are compared as text, so anything else would silently select the wrong runs.
fn date(s: &str) -> Result<String, String> {
    let shape = "0000-00-00T00:00:00";
    let digits_fit = |s: &str| {
        s.chars().zip(shape.chars()).all(|(c, expected)| match expected {
            '0' => c.is_ascii_digit(),
            'T' => c == 'T' || c == ' ',
            other => c == other,
        })
    };
    let plain = s.strip_suffix('Z').unwrap_or(s);
    if plain.len() >= 4 && plain.len() <= shape.len() && digits_fit(plain) {
        Ok(plain.into())
    } else {
        Err("expected a UTC time such as 2026-12-23 or 2026-12-23T10:00".into())
    }
}

fn note_filter(s: &str) -> Result<(String, Option<String>), String> {
    let (key, value) = s.split_once('=').map_or((s, None), |(k, v)| (k, Some(v.to_string())));
    if key.is_empty() { Err("expected KEY or KEY=VALUE".into()) } else { Ok((key.into(), value)) }
}

fn factor(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((name, value)) if !name.is_empty() => Ok((name.into(), value.into())),
        _ => Err("expected NAME=VALUE".into()),
    }
}

impl Filters {
    pub fn query(&self, selectors: Vec<Selector>, default: Warmup) -> Query {
        let warmup = self.warmup.unwrap_or(if selectors.is_empty() { default } else { Warmup::Exclude });
        Query { selectors, filter: self.filter(), warmup }
    }

    /// Whether warmup runs were asked for and not only let through.
    pub fn wants_warmups(&self) -> bool {
        matches!(self.warmup, Some(Warmup::Include | Warmup::Only))
    }

    /// The selection as it could stand on the command line.
    pub fn describe(&self, selectors: &[Selector]) -> String {
        let mut out: Vec<String> = selectors.iter().map(Selector::to_string).collect();
        let mut add = |name: &str, value: &dyn std::fmt::Display| out.push(format!("--{name} {value}"));
        let word = |v: Option<clap::builder::PossibleValue>| v.map(|v| v.get_name().to_string()).unwrap_or_default();
        self.program.iter().for_each(|v| add("program", v));
        self.label.iter().for_each(|v| add("label", v));
        self.tag.iter().for_each(|v| add("tag", v));
        self.since.iter().for_each(|v| add("since", v));
        self.until.iter().for_each(|v| add("until", v));
        self.host.iter().for_each(|v| add("host", v));
        if self.exit != ExitFilter::Any {
            add("exit", &word(self.exit.to_possible_value()));
        }
        for (key, value) in &self.note {
            add("note", &value.as_ref().map_or(key.clone(), |v| format!("{key}={v}")));
        }
        self.boot.iter().for_each(|v| add("boot", &word(v.to_possible_value())));
        self.experiment.iter().for_each(|v| add("experiment", v));
        self.factor.iter().for_each(|(name, value)| add("factor", &format!("{name}={value}")));
        self.warmup.iter().for_each(|v| add("warmup", &word(v.to_possible_value())));
        if out.is_empty() { "all runs".into() } else { out.join(" ") }
    }

    /// Whether nothing narrows the selection.
    pub fn is_empty(&self) -> bool {
        let Filter { program, labels, tags, since, until, host, exit, notes, boot, experiment, factors } =
            self.filter();
        program.is_none()
            && labels.is_empty()
            && tags.is_empty()
            && since.is_none()
            && until.is_none()
            && host.is_none()
            && exit == ExitFilter::Any
            && notes.is_empty()
            && boot.is_none()
            && experiment.is_none()
            && factors.is_empty()
    }

    fn filter(&self) -> Filter {
        Filter {
            program: self.program.clone(),
            labels: self.label.clone(),
            tags: self.tag.clone(),
            since: self.since.clone(),
            until: self.until.clone(),
            host: self.host,
            exit: self.exit,
            notes: self.note.clone(),
            boot: self.boot,
            experiment: self.experiment.clone(),
            factors: self.factor.clone(),
        }
    }
}

/// For commands that change runs: changing everything needs an explicit choice.
pub fn required(selectors: &[Selector], filters: &Filters) -> Result<(), Failure> {
    if selectors.is_empty() && filters.is_empty() {
        return Err(Failure {
            message: "no runs selected".into(),
            hint: Some("name runs such as 42, 40..57 or a label, or give a filter such as --program".into()),
            code: USAGE,
        });
    }
    Ok(())
}

/// For commands that calculate with runs.
#[derive(clap::Args)]
pub struct Include {
    /// Also use runs marked faulty or stale
    #[arg(long, value_name = "MARKS", value_enum, value_delimiter = ',')]
    include: Vec<MarkKind>,
}

/// Why a run does not count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Marked(MarkKind),
    /// A later run took its position in the experiment.
    Repeated,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Marked(kind) => kind.as_str(),
            Reason::Repeated => "repeated later",
        }
    }
}

/// Runs that were left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOut {
    pub faulty: usize,
    pub stale: usize,
    pub repeated: usize,
}

impl LeftOut {
    fn count(&mut self, reason: Reason) {
        *match reason {
            Reason::Marked(MarkKind::Faulty) => &mut self.faulty,
            Reason::Marked(MarkKind::Stale) => &mut self.stale,
            Reason::Repeated => &mut self.repeated,
        } += 1;
    }

    pub fn text(self) -> Option<String> {
        let marked = self.faulty + self.stale;
        let total = marked + self.repeated;
        let parts: Vec<_> = [
            (self.faulty, MarkKind::Faulty.as_str()),
            (self.stale, MarkKind::Stale.as_str()),
            (self.repeated, Reason::Repeated.as_str()),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        let runs = if total == 1 { "run" } else { "runs" };
        let hint = if marked > 0 { "; see --include" } else { "" };
        (total > 0).then(|| format!("{total} {runs} left out: {}{hint}", parts.join(", ")))
    }
}

impl std::ops::Add for LeftOut {
    type Output = LeftOut;
    fn add(self, other: LeftOut) -> LeftOut {
        LeftOut {
            faulty: self.faulty + other.faulty,
            stale: self.stale + other.stale,
            repeated: self.repeated + other.repeated,
        }
    }
}

/// Ids that the user named directly or as `last`. Marks do not take them out.
pub fn named(runs: &[RunRecord], selectors: &[Selector]) -> BTreeSet<i64> {
    let last = runs.iter().rev().find(|r| !r.warmup).and_then(|r| r.id);
    let id = |s: &Selector| match s {
        Selector::Last => last,
        Selector::Run(id) => Some(*id),
        _ => None,
    };
    selectors.iter().filter_map(id).collect()
}

impl Include {
    pub fn excludes(&self, run: &RunRecord) -> Option<Reason> {
        let mark = MarkKind::ALL.into_iter().find(|kind| run.has_mark(*kind) && !self.include.contains(kind));
        mark.map(Reason::Marked).or(run.repeated_later().then_some(Reason::Repeated))
    }

    /// Removes runs that do not count, except those that the user named by id or as `last`.
    pub fn apply(&self, runs: Vec<RunRecord>, selectors: &[Selector]) -> Result<(Vec<RunRecord>, LeftOut), Failure> {
        let named = named(&runs, selectors);
        let mut out = LeftOut::default();
        let kept: Vec<_> = runs
            .into_iter()
            .filter(|r| {
                let reason = if r.id.is_some_and(|id| named.contains(&id)) { None } else { self.excludes(r) };
                if let Some(reason) = reason {
                    out.count(reason);
                }
                reason.is_none()
            })
            .collect();
        if kept.is_empty() && out != LeftOut::default() {
            let marked = out.faulty + out.stale > 0;
            let (message, hint) = if marked {
                ("every matching run is marked faulty or stale", "add --include faulty,stale to use them")
            } else {
                ("every matching run was repeated later in its experiment", "name the run by its number to use it")
            };
            return Err(Failure { message: message.into(), hint: Some(hint.into()), code: super::INTERNAL });
        }
        Ok((kept, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::Mark;

    #[test]
    fn dates() {
        for good in ["2026", "2026-12-23", "2026-12-23T10:00", "2026-12-23 10:00:01", "2026-12-23T10:00:00Z"] {
            assert!(date(good).is_ok(), "{good}");
        }
        for bad in ["yesterday", "23.12.2026", "202", "2026-12-23T10:00:00+01:00", "2026/12/23", "２０２６"] {
            assert!(date(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn marked_runs_are_left_out_and_counted_once() {
        let run = |id, kinds: &[MarkKind]| RunRecord {
            id: Some(id),
            marks: kinds.iter().map(|&mark| Mark { mark, reason: None, marked_at: String::new() }).collect(),
            ..Default::default()
        };
        use MarkKind::{Faulty, Stale};
        let runs = || vec![run(1, &[]), run(2, &[Faulty, Stale]), run(3, &[Stale]), run(4, &[Faulty])];
        let apply = |include: &[MarkKind], selectors: &[Selector]| {
            let (kept, out) = Include { include: include.to_vec() }.apply(runs(), selectors).unwrap();
            (kept.iter().filter_map(|r| r.id).collect::<Vec<_>>(), out)
        };
        assert_eq!(apply(&[], &[]), (vec![1], LeftOut { faulty: 2, stale: 1, repeated: 0 }));
        assert_eq!(apply(&[Stale], &[]), (vec![1, 3], LeftOut { faulty: 2, stale: 0, repeated: 0 }));
        assert_eq!(apply(&[Stale, Faulty], &[]).0, [1, 2, 3, 4]);
        assert_eq!(apply(&[], &[Selector::Run(3), Selector::Last]).0, [1, 3, 4]);
        let text = |faulty, stale, repeated| LeftOut { faulty, stale, repeated }.text().unwrap();
        assert_eq!(text(2, 1, 1), "4 runs left out: 2 faulty, 1 stale, 1 repeated later; see --include");
        assert_eq!(text(0, 0, 1), "1 run left out: 1 repeated later");
        assert!(Include { include: vec![] }.apply(vec![run(2, &[Faulty])], &[]).is_err());
    }
}
