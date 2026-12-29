//! Which runs a command applies to.
use crate::record::RunRecord;
use rusqlite::types::Value;
use std::str::FromStr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selector {
    /// The most recent run.
    Last,
    Run(i64),
    /// Both ends belong to it.
    Range(i64, i64),
    Group(i64),
    Label(String),
    Tag(String),
}

impl FromStr for Selector {
    type Err = String;
    fn from_str(s: &str) -> Result<Selector, String> {
        let id = |n: &str| n.parse().map_err(|_| format!("'{n}' is not a number"));
        let is_number = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        if let Some((from, to)) = s.split_once("..")
            && is_number(from)
            && is_number(to)
        {
            let (from, to) = (id(from)?, id(to)?);
            return if from <= to { Ok(Selector::Range(from, to)) } else { Err(format!("write it as {to}..{from}")) };
        }
        Ok(match s.split_once(':') {
            Some(("group", n)) => Selector::Group(id(n)?),
            Some(("tag", t)) => Selector::Tag(t.into()),
            Some(("label", l)) => Selector::Label(l.into()),
            _ if s == "last" => Selector::Last,
            _ if s.starts_with('#') => Selector::Run(id(&s[1..])?),
            _ if is_number(s) => Selector::Run(id(s)?),
            _ if s.is_empty() => return Err("empty selector".into()),
            _ => Selector::Label(s.into()),
        })
    }
}

impl std::fmt::Display for Selector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Selector::Last => write!(f, "last"),
            Selector::Run(n) => write!(f, "#{n}"),
            Selector::Range(from, to) => write!(f, "{from}..{to}"),
            Selector::Group(n) => write!(f, "group:{n}"),
            Selector::Label(l) => write!(f, "{l}"),
            Selector::Tag(t) => write!(f, "tag:{t}"),
        }
    }
}

impl Selector {
    /// `last` must be resolved to an id before.
    pub(super) fn matches(&self, run: &RunRecord) -> bool {
        match self {
            Selector::Last => false,
            Selector::Run(n) => run.id == Some(*n),
            Selector::Range(from, to) => run.id.is_some_and(|id| (*from..=*to).contains(&id)),
            Selector::Group(n) => run.group == Some(*n),
            Selector::Label(l) => run.label.as_ref() == Some(l),
            Selector::Tag(t) => run.tags.contains(t),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum ExitFilter {
    /// The program exited with 0 and was neither interrupted nor timed out.
    Ok,
    /// Everything else, except imported runs, whose exit code is unknown.
    Failed,
    #[default]
    Any,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum BootFilter {
    /// First run of its command since the machine was booted.
    First,
    /// The command already ran since the machine was booted.
    Repeat,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExperimentFilter {
    Id(i64),
    /// All experiments with this name.
    Name(String),
}

impl FromStr for ExperimentFilter {
    type Err = String;
    fn from_str(s: &str) -> Result<ExperimentFilter, String> {
        let number = s.strip_prefix('#').unwrap_or(s);
        if number.is_empty() {
            return Err("expected the name or the number of an experiment".into());
        }
        // The names of experiments never look like a number.
        if number != s || number.bytes().all(|b| b.is_ascii_digit()) {
            return number.parse().map(ExperimentFilter::Id).map_err(|_| format!("'{number}' is not a number"));
        }
        Ok(ExperimentFilter::Name(s.into()))
    }
}

impl std::fmt::Display for ExperimentFilter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExperimentFilter::Id(n) => write!(f, "{n}"),
            ExperimentFilter::Name(name) => write!(f, "{name}"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Warmup {
    #[default]
    Exclude,
    Include,
    Only,
}

/// Every condition must hold.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub program: Option<String>,
    /// Any of these.
    pub labels: Vec<String>,
    /// All of these.
    pub tags: Vec<String>,
    /// Compared with the start time as text, so any prefix of an RFC 3339 date works.
    pub since: Option<String>,
    pub until: Option<String>,
    pub host: Option<i64>,
    pub exit: ExitFilter,
    /// The key must exist, and have this value if one is given.
    pub notes: Vec<(String, Option<String>)>,
    pub boot: Option<BootFilter>,
    pub experiment: Option<ExperimentFilter>,
    /// All of these, with the value as text.
    pub factors: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct Query {
    /// A run must match one of these. Empty means every run.
    pub selectors: Vec<Selector>,
    pub filter: Filter,
    /// A run selected by its id is never left out as a warmup, except with `Only`.
    pub warmup: Warmup,
}

/// An SQL condition over `runs` and its `v1_runs` row `v`. Values are always bound, never
/// part of the text.
#[derive(Default)]
pub(super) struct Conditions {
    sql: Vec<String>,
    pub values: Vec<Value>,
}

const SUCCEEDED: &str = "(v.exit_code = 0 AND runs.timed_out = 0 AND runs.partial = 0)";

impl Conditions {
    fn add(&mut self, sql: impl Into<String>, values: impl IntoIterator<Item = Value>) {
        self.sql.push(sql.into());
        self.values.extend(values);
    }

    pub fn sql(&self) -> String {
        if self.sql.is_empty() { "1 = 1".into() } else { self.sql.join(" AND ") }
    }

    pub fn filter(filter: &Filter) -> Conditions {
        let mut c = Conditions::default();
        if let Some(p) = &filter.program {
            c.add("instr(runs.program, ?) > 0", [p.clone().into()]);
        }
        if !filter.labels.is_empty() {
            let places = vec!["?"; filter.labels.len()].join(", ");
            c.add(format!("runs.label IN ({places})"), filter.labels.iter().map(|l| l.clone().into()));
        }
        for tag in &filter.tags {
            c.add("runs.id IN (SELECT run_id FROM tags WHERE tag = ?)", [tag.clone().into()]);
        }
        // Imported runs separate date and time with a space.
        for (date, comparison) in [(&filter.since, ">="), (&filter.until, "<")] {
            if let Some(date) = date {
                let sql = format!("replace(runs.started_at, ' ', 'T') {comparison} ?");
                c.add(sql, [date.replace(' ', "T").into()]);
            }
        }
        if let Some(host) = filter.host {
            c.add("runs.host_id = ?", [host.into()]);
        }
        match filter.exit {
            ExitFilter::Any => {}
            ExitFilter::Ok => c.add(SUCCEEDED, []),
            ExitFilter::Failed => c.add(format!("runs.exit IS NOT NULL AND {SUCCEEDED} IS NOT TRUE"), []),
        }
        for (key, value) in &filter.notes {
            let same_key = "SELECT run_id FROM annotations WHERE key = ?";
            match value {
                Some(v) => {
                    c.add(format!("runs.id IN ({same_key} AND value = ?)"), [key.clone().into(), v.clone().into()])
                }
                None => c.add(format!("runs.id IN ({same_key})"), [key.clone().into()]),
            }
        }
        match filter.boot {
            None => {}
            Some(BootFilter::First) => c.add("v.boot_repeat = 1", []),
            Some(BootFilter::Repeat) => c.add("v.boot_repeat > 1", []),
        }
        let of_experiment = "SELECT run_id FROM experiment_runs WHERE experiment_id";
        match &filter.experiment {
            None => {}
            Some(ExperimentFilter::Id(n)) => c.add(format!("runs.id IN ({of_experiment} = ?)"), [(*n).into()]),
            Some(ExperimentFilter::Name(name)) => {
                let named = "SELECT id FROM experiments WHERE name = ?";
                c.add(format!("runs.id IN ({of_experiment} IN ({named}))"), [name.clone().into()]);
            }
        }
        for (name, value) in &filter.factors {
            let sql = "runs.id IN (SELECT run_id FROM factors WHERE name = ? AND value = ?)";
            c.add(sql, [name.clone().into(), value.clone().into()]);
        }
        c
    }

    /// `last` must be resolved to an id before.
    pub fn select(mut self, selectors: &[Selector], warmup: Warmup) -> Conditions {
        let mut any: Vec<&str> = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        let mut named: Vec<Value> = Vec::new();
        for s in selectors {
            let (sql, value): (&str, Vec<Value>) = match s {
                Selector::Last => continue,
                Selector::Run(n) => {
                    named.push((*n).into());
                    ("runs.id = ?", vec![(*n).into()])
                }
                Selector::Range(from, to) => ("runs.id BETWEEN ? AND ?", vec![(*from).into(), (*to).into()]),
                Selector::Group(n) => ("runs.group_id = ?", vec![(*n).into()]),
                Selector::Label(l) => ("runs.label = ?", vec![l.clone().into()]),
                Selector::Tag(t) => ("runs.id IN (SELECT run_id FROM tags WHERE tag = ?)", vec![t.clone().into()]),
            };
            any.push(sql);
            values.extend(value);
        }
        if !selectors.is_empty() {
            let any = if any.is_empty() { "0".into() } else { any.join(" OR ") };
            self.add(format!("({any})"), values);
        }
        match warmup {
            Warmup::Include => {}
            Warmup::Only => self.add("runs.warmup = 1", []),
            Warmup::Exclude => {
                let places = vec!["?"; named.len()].join(", ");
                self.add(format!("(runs.warmup = 0 OR runs.id IN ({places}))"), named);
            }
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn grammar() {
        for (text, expected) in [
            ("42", Selector::Run(42)),
            ("#42", Selector::Run(42)),
            ("40..57", Selector::Range(40, 57)),
            ("last", Selector::Last),
            ("group:3", Selector::Group(3)),
            ("tag:a:b", Selector::Tag("a:b".into())),
            ("label:40..57", Selector::Label("40..57".into())),
            ("label:last", Selector::Label("last".into())),
            ("v1..v2", Selector::Label("v1..v2".into())),
            ("..5", Selector::Label("..5".into())),
            ("a:b", Selector::Label("a:b".into())),
        ] {
            assert_eq!(text.parse(), Ok(expected), "{text}");
        }
        for wrong in ["", "#x", "group:x", "9..3", "99999999999999999999", "1..99999999999999999999"] {
            assert!(wrong.parse::<Selector>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn experiments_by_name_or_number() {
        for (text, expected) in [
            ("3", ExperimentFilter::Id(3)),
            ("#3", ExperimentFilter::Id(3)),
            ("dues-3", ExperimentFilter::Name("dues-3".into())),
        ] {
            assert_eq!(text.parse(), Ok(expected), "{text}");
        }
        for wrong in ["", "#", "#x", "99999999999999999999"] {
            assert!(wrong.parse::<ExperimentFilter>().is_err(), "{wrong}");
        }
    }

    proptest! {
        #[test]
        fn any_text_is_a_selector_or_an_error(s in "\\PC{0,20}") {
            let _ = s.parse::<Selector>();
        }

        #[test]
        fn every_label_can_be_selected(s in "\\PC{0,20}") {
            prop_assert_eq!(format!("label:{s}").parse(), Ok(Selector::Label(s)));
        }
    }
}
