//! Splits runs into groups by what is known about them.
use crate::experiment::Level;
use crate::record::RunRecord;
use crate::report::redact::file_name;
use std::collections::BTreeMap;
use std::path::Path;
use std::str::FromStr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Label,
    Program,
    /// Program, arguments, directory and content of the declared inputs: identical runs.
    Command,
    Host,
    Boot,
    Note(String),
    /// A key of the matrix of a benchmark file.
    Factor(String),
    Experiment,
}

impl FromStr for Key {
    type Err = String;
    fn from_str(s: &str) -> Result<Key, String> {
        Ok(match s {
            "label" => Key::Label,
            "program" => Key::Program,
            "command" => Key::Command,
            "host" => Key::Host,
            "boot" => Key::Boot,
            "experiment" => Key::Experiment,
            _ => match s.split_once(':') {
                Some(("note", key)) if !key.is_empty() => Key::Note(key.into()),
                Some(("factor", name)) if !name.is_empty() => Key::Factor(name.into()),
                _ => {
                    let keys = "label, program, command, host, boot, experiment, factor:NAME or note:KEY";
                    return Err(format!("expected {keys}"));
                }
            },
        })
    }
}

impl Key {
    pub fn heading(&self) -> &str {
        match self {
            Key::Label => "Label",
            Key::Program => "Program",
            Key::Command => "Command",
            Key::Host => "Host",
            Key::Boot => "Boot",
            Key::Note(key) | Key::Factor(key) => key,
            Key::Experiment => "Experiment",
        }
    }

    fn value(&self, run: &RunRecord) -> Value {
        let text = |t: Option<&String>| t.map_or(Value::Missing, |t| Value::Text(t.clone()));
        match self {
            Key::Label => text(run.label.as_ref()),
            Key::Program => Value::Text(run.program.clone()),
            Key::Command => {
                let (program, args, cwd) = (run.program.clone(), run.args.clone(), run.cwd.clone());
                Value::Command { program, args, cwd, input: run.input_key() }
            }
            Key::Host => run.host_id.map_or(Value::Missing, Value::Host),
            Key::Boot => text(run.boot.as_ref().and_then(|b| b.id.as_ref())),
            Key::Note(key) => text(run.annotations.get(key)),
            Key::Factor(name) => match run.factors.iter().find(|f| f.name == *name).map(|f| &f.level) {
                None => Value::Missing,
                Some(Level { text, number: Some(n) }) => Value::Number { rank: rank(*n), text: text.clone() },
                Some(Level { text, number: None }) => Value::Text(text.clone()),
            },
            Key::Experiment => match &run.place {
                Some(p) => Value::Experiment { id: p.experiment, name: p.name.clone() },
                None => Value::Missing,
            },
        }
    }
}

/// An integer with the same order as the number, because floats have no total order of their
/// own. The same steps as in `f64::total_cmp`.
fn rank(number: f64) -> i64 {
    let bits = number.to_bits() as i64;
    bits ^ (((bits >> 63) as u64) >> 1) as i64
}

/// Ordered, so that the same runs always give the same list of groups.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Value {
    Missing,
    /// `2` comes before `10`.
    Number {
        rank: i64,
        text: String,
    },
    Text(String),
    Command {
        program: String,
        args: Vec<String>,
        cwd: Option<String>,
        input: Option<String>,
    },
    Host(i64),
    Experiment {
        id: i64,
        name: String,
    },
}

impl std::fmt::Display for Value {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Value::Missing => write!(f, "-"),
            Value::Text(text) | Value::Number { text, .. } => write!(f, "{text}"),
            Value::Experiment { id, name } => write!(f, "{name} (#{id})"),
            Value::Command { program, args, .. } => {
                let name = Path::new(program).file_name().map_or(program.into(), |n| n.to_string_lossy());
                write!(f, "{name}")?;
                args.iter().try_for_each(|a| write!(f, " {a}"))
            }
            Value::Host(id) => write!(f, "{id}"),
        }
    }
}

pub struct Group<'a> {
    /// One per key.
    pub values: Vec<Value>,
    /// In the order they were given.
    pub runs: Vec<&'a RunRecord>,
}

pub fn group<'a>(runs: impl IntoIterator<Item = &'a RunRecord>, keys: &[Key]) -> Vec<Group<'a>> {
    let mut groups: BTreeMap<Vec<Value>, Vec<&RunRecord>> = BTreeMap::new();
    for run in runs {
        groups.entry(keys.iter().map(|k| k.value(run)).collect()).or_default().push(run);
    }
    groups.into_iter().map(|(values, runs)| Group { values, runs }).collect()
}

/// The text of every group. Commands that would look the same are written in full.
pub fn names(groups: &[Group]) -> Vec<Vec<String>> {
    let short: Vec<Vec<String>> = groups.iter().map(|g| g.values.iter().map(Value::to_string).collect()).collect();
    let mut seen: BTreeMap<&[String], usize> = BTreeMap::new();
    short.iter().for_each(|names| *seen.entry(names).or_default() += 1);
    let full = |value: &Value| match value {
        Value::Command { program, args, cwd, input } => {
            let on = input.as_ref().map(|key| format!(" on {key}")).unwrap_or_default();
            format!("{program} {args:?} in {}{on}", cwd.as_deref().unwrap_or("an unknown directory"))
        }
        other => other.to_string(),
    };
    let name = |(g, names): (&Group, &Vec<String>)| {
        if seen[&names[..]] > 1 { g.values.iter().map(full).collect() } else { names.clone() }
    };
    groups.iter().zip(&short).map(name).collect()
}

/// Like `names`, but without arguments and folders. Commands are numbered instead.
pub fn redacted_names(groups: &[Group], keys: &[Key]) -> Vec<Vec<String>> {
    let mut commands: Vec<&Value> = groups.iter().flat_map(|g| &g.values).collect();
    commands.retain(|v| matches!(v, Value::Command { .. }));
    commands.sort();
    commands.dedup();
    let name = |(key, value): (&Key, &Value)| match value {
        Value::Command { program, .. } => {
            let number = commands.partition_point(|c| *c < value) + 1;
            format!("{} (configuration {number})", file_name(program))
        }
        Value::Text(path) if matches!(key, Key::Program | Key::Factor(_)) => file_name(path).into(),
        other => other.to_string(),
    };
    groups.iter().map(|g| keys.iter().zip(&g.values).map(name).collect()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacted_groups_stay_apart_without_their_arguments() {
        let runs = [run(Some("a"), &["--key=x"], "/x"), run(Some("a"), &["--key=y"], "/x"), run(None, &["z"], "/x")];
        let keys = [Key::Label, Key::Command];
        let names = redacted_names(&group(&runs, &keys), &keys);
        assert_eq!(names, [["-", "p (configuration 3)"], ["a", "p (configuration 1)"], ["a", "p (configuration 2)"]]);
    }

    fn run(label: Option<&str>, args: &[&str], cwd: &str) -> RunRecord {
        RunRecord {
            label: label.map(Into::into),
            program: "p".into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: Some(cwd.into()),
            ..Default::default()
        }
    }

    #[test]
    fn groups_by_several_keys_in_a_fixed_order() {
        let runs = [run(Some("b"), &["1"], "/x"), run(None, &["1"], "/x"), run(Some("b"), &["1"], "/x")];
        let groups = group(&runs, &[Key::Label, Key::Program]);
        assert_eq!(names(&groups), [["-", "p"], ["b", "p"]]);
        assert_eq!(groups.iter().map(|g| g.runs.len()).collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn commands_that_look_the_same_stay_apart() {
        let runs = [run(None, &["a b"], "/x"), run(None, &["a", "b"], "/x"), run(None, &["c"], "/x")];
        assert_eq!(group(&runs, &[Key::Command]).len(), 3);
        let runs = [run(None, &["1"], "/x"), run(None, &["1"], "/y"), run(None, &["2"], "/x")];
        assert_eq!(names(&group(&runs, &[Key::Command])), [["p [\"1\"] in /x"], ["p [\"1\"] in /y"], ["p 2"]]);
    }

    #[test]
    fn numbers_are_sorted_as_numbers() {
        use crate::experiment::Factor;
        let with = |text: &str| RunRecord {
            factors: vec![Factor { name: "n".into(), level: Level { text: text.into(), number: text.parse().ok() } }],
            ..Default::default()
        };
        let runs = [with("10"), with("x"), with("2"), with("-1.5"), run(None, &[], "/"), with("-3")];
        let key = [Key::Factor("n".into())];
        assert_eq!(names(&group(&runs, &key)).concat(), ["-", "-3", "-1.5", "2", "10", "x"]);
        let folder = [with("/home/me/corpus")];
        assert_eq!(redacted_names(&group(&folder, &key), &key).concat(), ["corpus"]);
    }

    #[test]
    fn keys() {
        assert_eq!("note:a:b".parse(), Ok(Key::Note("a:b".into())));
        assert_eq!("factor:level".parse(), Ok(Key::Factor("level".into())));
        for wrong in ["", "note:", "factor:", "tag", "Label"] {
            assert!(wrong.parse::<Key>().is_err(), "{wrong}");
        }
    }
}
