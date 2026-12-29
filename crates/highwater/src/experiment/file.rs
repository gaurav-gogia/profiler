//! The benchmark file: TOML that describes configurations and how often to run them.
use super::{Factor, Level, Order, Reboot};
use crate::engine::{DEFAULT_INTERVAL_NS, check_interval};
use crate::metrics::{self, Def};
use crate::sizes::{Argument, Declared, Replacement, Role, declare, expand, is_name, replacements};
use crate::ui::units::parse_duration;
use std::ffi::OsString;
use std::fmt::Display;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use toml::Spanned;
use toml::de::{DeArray, DeTable, DeValue};

const VERSION: i128 = 1;
/// A larger file is not a benchmark file.
const MOST_BYTES: u64 = 1 << 20;
/// More runs than anyone waits for. Protects from a matrix that multiplies without limit.
const MOST_RUNS: usize = 100_000;

/// A valid benchmark file with all its configurations.
#[derive(Clone, Debug, PartialEq)]
pub struct Benchmark {
    pub name: String,
    /// The folder of the file. Programs run in it. Absolute.
    pub directory: PathBuf,
    /// Measured runs per configuration.
    pub runs: u32,
    pub warmup: u32,
    pub order: Order,
    pub seed: Option<u64>,
    pub reboot: Reboot,
    pub interval_ns: u64,
    pub timeout_ns: Option<u64>,
    pub primary: Vec<&'static Def>,
    /// Position of the configuration that the others are compared with.
    pub baseline: Option<usize>,
    pub configurations: Vec<Configuration>,
    /// `inherit`, `null` or an absolute path.
    pub stdin: PathBuf,
    pub stdout: PathBuf,
    pub stderr: PathBuf,
    /// What is allowed, but probably not meant.
    pub warnings: Vec<String>,
}

/// One combination of the matrix, with every placeholder replaced.
#[derive(Clone, Debug, PartialEq)]
pub struct Configuration {
    /// In the order of the file. Empty without a matrix.
    pub factors: Vec<Factor>,
    pub paths: Vec<Declared>,
    pub prepare: Vec<Vec<OsString>>,
    pub run: Vec<OsString>,
}

struct Invalid {
    /// Offset in the text.
    at: Option<usize>,
    message: String,
}

type Checked<T> = Result<T, Invalid>;
type Value<'t> = Spanned<DeValue<'t>>;

fn invalid<T>(at: usize, message: impl Into<String>) -> Checked<T> {
    Err(Invalid { at: Some(at), message: message.into() })
}

/// Reads and checks a file. Also returns its text, which is stored with the experiment.
pub fn read(path: &Path) -> Result<(String, Benchmark), String> {
    let shown = path.display();
    let failed = |e: &dyn Display| format!("cannot read '{shown}': {e}");
    let mut text = String::new();
    let file = File::open(path).map_err(|e| failed(&e))?;
    let bytes = file.take(MOST_BYTES + 1).read_to_string(&mut text).map_err(|e| failed(&e))?;
    if bytes as u64 > MOST_BYTES {
        return Err(failed(&"it is larger than 1 MiB"));
    }
    let absolute = std::path::absolute(path).map_err(|e| failed(&e))?;
    let directory = absolute.parent().unwrap_or(&absolute);
    let benchmark = parse(&text, directory).map_err(|e| format!("{shown}:{e}"))?;
    let inputs = benchmark.configurations.iter().flat_map(|c| &c.paths).filter(|p| p.role == Role::Input);
    for input in inputs {
        if matches!(input.path.try_exists(), Ok(false)) {
            return Err(format!("{shown}: inputs.{} '{}' does not exist", input.name, input.typed.display()));
        }
    }
    Ok((text, benchmark))
}

/// The error starts with line and column, if they are known.
pub fn parse(text: &str, directory: &Path) -> Result<Benchmark, String> {
    check(text, directory).map_err(|e| match e.at {
        Some(at) => {
            let before = text.get(..at).unwrap_or(text);
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().unwrap_or(before).chars().count() + 1;
            format!("{line}:{column}: {}", e.message)
        }
        None => format!(" {}", e.message),
    })
}

/// A table whose keys are in the order of the file.
struct Table<'t> {
    name: String,
    at: usize,
    entries: Vec<(&'t str, usize, &'t Value<'t>)>,
}

impl<'t> Table<'t> {
    fn new(name: String, at: usize, table: &'t DeTable<'t>) -> Table<'t> {
        let mut entries: Vec<_> = table.iter().map(|(k, v)| (&**k.get_ref(), k.span().start, v)).collect();
        entries.sort_by_key(|(_, at, _)| *at);
        Table { name, at, entries }
    }

    fn get(&self, key: &str) -> Option<&'t Value<'t>> {
        self.entries.iter().find(|(name, ..)| *name == key).map(|(.., value)| *value)
    }

    fn key_at(&self, key: &str) -> usize {
        self.entries.iter().find(|(name, ..)| *name == key).map_or(self.at, |(_, at, _)| *at)
    }

    fn required(&self, key: &str) -> Checked<&'t Value<'t>> {
        match self.get(key) {
            Some(value) => Ok(value),
            None => invalid(self.at, format!("[{}] needs the key '{key}'", self.name)),
        }
    }

    fn only(&self, known: &[&str]) -> Checked<()> {
        for (key, at, _) in &self.entries {
            if !known.contains(key) {
                let place = if self.name.is_empty() { String::new() } else { format!(" in [{}]", self.name) };
                let hint = near(key, known.iter().copied()).map(|n| format!("; did you mean '{n}'?"));
                return invalid(*at, format!("unknown key '{key}'{place}{}", hint.unwrap_or_default()));
            }
        }
        Ok(())
    }

    /// Empty if the section is missing.
    fn section(&self, name: &str) -> Checked<Table<'t>> {
        let Some(value) = self.get(name) else {
            return Ok(Table { name: name.into(), at: 0, entries: Vec::new() });
        };
        match value.get_ref().as_table() {
            Some(table) => Ok(Table::new(name.into(), self.key_at(name), table)),
            None => wrong_type(value, name, "a table"),
        }
    }
}

fn wrong_type<T>(value: &Value, name: &str, wanted: &str) -> Checked<T> {
    let found = value.get_ref().type_str();
    let article = if found.starts_with(['a', 'i']) { "an" } else { "a" };
    invalid(value.span().start, format!("{name} must be {wanted}, not {article} {found}"))
}

fn string<'t>(value: &'t Value<'t>, name: &str) -> Checked<&'t str> {
    match value.get_ref().as_str() {
        // No system can pass it to a program or use it in a path.
        Some(text) if text.contains('\0') => invalid(value.span().start, format!("{name} contains a zero byte")),
        Some(text) => Ok(text),
        None => wrong_type(value, name, "a string"),
    }
}

fn list<'t>(value: &'t Value<'t>, name: &str) -> Checked<&'t DeArray<'t>> {
    value.get_ref().as_array().map_or_else(|| wrong_type(value, name, "a list"), Ok)
}

fn integer(value: &Value) -> Option<i128> {
    value.get_ref().as_integer().and_then(|i| i128::from_str_radix(i.as_str(), i.radix()).ok())
}

fn whole<T: TryFrom<i128>>(value: &Value, name: &str) -> Checked<T> {
    match integer(value).map(T::try_from) {
        Some(Ok(number)) => Ok(number),
        Some(Err(_)) => invalid(value.span().start, format!("{name} is out of range")),
        None => wrong_type(value, name, "a whole number"),
    }
}

fn choice<T>(value: &Value, name: &str, parse: impl Fn(&str) -> Option<T>, known: &[&str]) -> Checked<T> {
    let text = string(value, name)?;
    match parse(text) {
        Some(found) => Ok(found),
        None => invalid(value.span().start, format!("{name} must be {}, not '{text}'", known.join(", "))),
    }
}

fn duration(value: &Value, name: &str) -> Checked<u64> {
    match parse_duration(string(value, name)?) {
        Ok(ns) => Ok(ns),
        Err(e) => invalid(value.span().start, format!("{name}: {e}")),
    }
}

fn level(value: &Value, name: &str) -> Checked<Level> {
    let (text, number) = match value.get_ref() {
        DeValue::String(_) => (string(value, name)?.to_string(), None),
        DeValue::Boolean(b) => (b.to_string(), None),
        DeValue::Integer(_) => match integer(value) {
            Some(n) if i64::try_from(n).is_ok() => (n.to_string(), Some(n as f64)),
            _ => return invalid(value.span().start, format!("{name} has a number that is out of range")),
        },
        DeValue::Float(f) => match f.as_str().parse::<f64>() {
            Ok(number) if number.is_finite() => (f.as_str().to_string(), Some(number)),
            _ => return invalid(value.span().start, format!("{name} has a number that is not finite")),
        },
        _ => return wrong_type(value, &format!("every value of {name}"), "a string, a number or a boolean"),
    };
    Ok(Level { text, number })
}

fn command(value: &Value, name: &str) -> Checked<Vec<String>> {
    let words = list(value, name)?;
    if words.is_empty() {
        return invalid(value.span().start, format!("{name} is empty"));
    }
    words.iter().map(|w| Ok(string(w, &format!("every part of {name}"))?.to_string())).collect()
}

/// One command, or a list of them.
fn commands(value: &Value, name: &str) -> Checked<Vec<Vec<String>>> {
    let parts = list(value, name)?;
    match parts.first() {
        Some(first) if first.get_ref().is_array() => parts.iter().map(|c| command(c, name)).collect(),
        Some(_) => Ok(vec![command(value, name)?]),
        None => Ok(Vec::new()),
    }
}

/// The known word that was probably meant.
fn near<'a>(word: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    const MOST_CHANGES: usize = 2;
    let word = word.to_lowercase();
    known
        .map(|k| (distance(&word, &k.to_lowercase()), k))
        .filter(|(d, k)| *d <= MOST_CHANGES && *d < k.chars().count())
        .min_by_key(|(d, _)| *d)
        .map(|(_, k)| k)
}

/// Fewest insertions, deletions and replacements of one letter that turn `a` into `b`.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let replaced = diagonal + usize::from(x != *y);
            diagonal = row[j + 1];
            row[j + 1] = replaced.min(row[j] + 1).min(diagonal + 1);
        }
    }
    row[b.len()]
}

/// Names in braces that nothing replaces.
fn unknown_placeholders<'t>(text: &'t str, known: &[&str]) -> Vec<&'t str> {
    let inner = text.split('{').skip(1).filter_map(|rest| rest.split_once('}'));
    inner.map(|(name, _)| name).filter(|name| is_name(name) && !known.contains(name)).collect()
}

struct Matrix {
    /// With the position of the key in the text.
    keys: Vec<(String, usize)>,
    levels: Vec<Vec<Level>>,
}

impl Matrix {
    fn read(table: &Table) -> Checked<Matrix> {
        let mut matrix = Matrix { keys: Vec::new(), levels: Vec::new() };
        for (key, at, value) in &table.entries {
            let name = format!("matrix.{key}");
            let mut levels: Vec<Level> = Vec::new();
            for item in list(value, &name)?.iter() {
                let level = level(item, &name)?;
                if levels.iter().any(|l| l.text == level.text) {
                    return invalid(item.span().start, format!("{name} has the value '{}' twice", level.text));
                }
                levels.push(level);
            }
            if levels.is_empty() {
                return invalid(value.span().start, format!("{name} is empty"));
            }
            matrix.keys.push((key.to_string(), *at));
            matrix.levels.push(levels);
        }
        Ok(matrix)
    }

    /// Number of combinations, if it can be counted.
    fn size(&self) -> Option<usize> {
        self.levels.iter().try_fold(1usize, |n, l| n.checked_mul(l.len()))
    }

    /// All combinations. The last key changes fastest.
    fn combinations(&self) -> Vec<Vec<Factor>> {
        let mut all: Vec<Vec<Factor>> = vec![Vec::new()];
        for ((name, _), levels) in self.keys.iter().zip(&self.levels) {
            let with = |start: &Vec<Factor>, level: &Level| {
                let factor = Factor { name: name.clone(), level: level.clone() };
                start.iter().cloned().chain([factor]).collect::<Vec<_>>()
            };
            all = all.iter().flat_map(|start| levels.iter().map(move |l| with(start, l))).collect();
        }
        all
    }

    /// Position of the combination that `value` describes.
    fn baseline(&self, value: &Value, combinations: &[Vec<Factor>]) -> Checked<usize> {
        let Some(table) = value.get_ref().as_table() else {
            return wrong_type(value, "baseline", "a table such as { key = \"value\" }");
        };
        let at = value.span().start;
        let table = Table::new("experiment.baseline".into(), at, table);
        if self.keys.is_empty() {
            return invalid(at, "baseline needs a [matrix]");
        }
        table.only(&self.keys.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>())?;
        let mut wanted = Vec::new();
        for ((key, _), levels) in self.keys.iter().zip(&self.levels) {
            let Some(value) = table.get(key) else {
                return invalid(at, format!("baseline must also name a value of matrix.{key}"));
            };
            let level = level(value, "baseline")?;
            if !levels.iter().any(|l| l.text == level.text) {
                let message = format!("baseline has {key} = '{}', which is not in matrix.{key}", level.text);
                return invalid(value.span().start, message);
            }
            wanted.push(level.text);
        }
        let is_wanted = |c: &Vec<Factor>| c.iter().zip(&wanted).all(|(f, w)| f.level.text == *w);
        Ok(combinations.iter().position(is_wanted).expect("every combination exists"))
    }
}

/// The paths of `[inputs]` or `[outputs]`, before placeholders are replaced.
fn paths(table: &Table) -> Checked<Vec<(String, String)>> {
    let one = |(key, _, value): &(&str, usize, &Value)| {
        let name = format!("{}.{key}", table.name);
        match string(value, &name)? {
            "" => invalid(value.span().start, format!("{name} is empty")),
            path => Ok((key.to_string(), path.to_string())),
        }
    };
    table.entries.iter().map(one).collect()
}

fn unique_names(tables: [&Table; 3]) -> Checked<()> {
    let mut seen: Vec<(&str, &str)> = Vec::new();
    for table in tables {
        for (key, at, _) in &table.entries {
            if !is_name(key) {
                let rule = "must start with a letter and contain only letters, digits and '_'";
                return invalid(*at, format!("the name '{key}' {rule}"));
            }
            if let Some((_, other)) = seen.iter().find(|(name, _)| name == key) {
                return invalid(*at, format!("the name '{key}' is used in [{}] and in [{other}]", table.name));
            }
            seen.push((key, &table.name));
        }
    }
    Ok(())
}

/// A program given as a relative path is meant from the folder of the file, but systems
/// disagree on what it is relative to.
fn locate(mut words: Vec<OsString>, directory: &Path) -> Vec<OsString> {
    let program = Path::new(&words[0]);
    if program.is_relative() && program.components().count() > 1 {
        let joined = directory.join(program);
        words[0] = std::path::absolute(&joined).unwrap_or(joined).into();
    }
    words
}

fn redirection(table: &Table, key: &str, default: &str, directory: &Path) -> Checked<PathBuf> {
    match table.get(key).map(|v| string(v, key)).transpose()?.unwrap_or(default) {
        "" => invalid(table.key_at(key), format!("{key} is empty")),
        word @ ("inherit" | "null") => Ok(word.into()),
        path => Ok(directory.join(path)),
    }
}

fn check(text: &str, directory: &Path) -> Checked<Benchmark> {
    let parsed =
        DeTable::parse(text).map_err(|e| Invalid { at: e.span().map(|s| s.start), message: e.message().into() })?;
    let root = Table::new(String::new(), 0, parsed.get_ref());
    // First, because another version can have other keys.
    match root.get("version") {
        None => return invalid(0, "the file needs a first line with: version = 1"),
        Some(value) => match whole::<i128>(value, "version")? {
            VERSION => {}
            newer if newer > VERSION => {
                let message = format!("version {newer} is newer than this highwater understands ({VERSION})");
                return invalid(value.span().start, message);
            }
            other => return invalid(value.span().start, format!("version {other} does not exist")),
        },
    }
    root.only(&["version", "experiment", "inputs", "outputs", "matrix", "command"])?;
    for needed in ["experiment", "command"] {
        if root.get(needed).is_none() {
            return invalid(0, format!("the section [{needed}] is missing"));
        }
    }
    let experiment = root.section("experiment")?;
    experiment.only(&["name", "runs", "warmup", "order", "seed", "reboot", "baseline", "primary", "interval"])?;
    let actions = root.section("command")?;
    actions.only(&["prepare", "run", "timeout", "stdin", "stdout", "stderr"])?;
    let (inputs, outputs, factors) = (root.section("inputs")?, root.section("outputs")?, root.section("matrix")?);
    unique_names([&inputs, &outputs, &factors])?;

    let name = experiment.required("name")?;
    let name_at = name.span().start;
    let name = string(name, "name")?.trim();
    if name.is_empty() {
        return invalid(name_at, "name is empty");
    }
    if name.starts_with('#') || name.bytes().all(|b| b.is_ascii_digit()) {
        return invalid(name_at, format!("the name '{name}' looks like the number of an experiment"));
    }

    let runs = experiment.required("runs")?;
    let runs_at = runs.span().start;
    let runs: u32 = match integer(runs) {
        Some(n) if n < 1 => return invalid(runs_at, "runs must be at least 1"),
        _ => whole(runs, "runs")?,
    };
    let warmup: u32 = experiment.get("warmup").map(|v| whole(v, "warmup")).transpose()?.unwrap_or(0);
    let orders = Order::ALL.map(Order::as_str);
    let order = experiment.get("order").map(|v| choice(v, "order", Order::parse, &orders)).transpose()?;
    let order = order.unwrap_or(Order::Interleaved);
    let seed = match experiment.get("seed") {
        Some(_) if order != Order::Random => {
            return invalid(experiment.key_at("seed"), "seed is only used with order = \"random\"");
        }
        // The store keeps signed numbers.
        Some(value) => match whole::<i64>(value, "seed")? {
            negative if negative < 0 => return invalid(value.span().start, "seed must not be negative"),
            seed => Some(seed as u64),
        },
        None => None,
    };
    let rules = Reboot::ALL.map(Reboot::as_str);
    let reboot = experiment.get("reboot").map(|v| choice(v, "reboot", Reboot::parse, &rules)).transpose()?;
    let reboot = reboot.unwrap_or(Reboot::Experiment);
    if reboot == Reboot::Run && warmup > 0 {
        let message = format!(
            "reboot = \"run\" cannot be combined with warmup = {warmup}: a warmup would fill the caches that the \
             reboot emptied"
        );
        return invalid(experiment.key_at("reboot"), message);
    }
    let interval_ns = match experiment.get("interval") {
        Some(value) => match check_interval(duration(value, "interval")?) {
            Ok(ns) => ns,
            Err(e) => return invalid(value.span().start, format!("interval: {e}")),
        },
        None => DEFAULT_INTERVAL_NS,
    };
    let mut primary: Vec<&'static Def> = Vec::new();
    if let Some(value) = experiment.get("primary") {
        for item in list(value, "primary")?.iter() {
            let id = string(item, "every value of primary")?;
            match metrics::lookup(id) {
                Ok(def) if primary.contains(&def) => {}
                Ok(def) => primary.push(def),
                Err(hint) => {
                    let hint = if hint.starts_with("did") { format!("; {hint}") } else { String::new() };
                    return invalid(item.span().start, format!("unknown metric '{id}'{hint}"));
                }
            }
        }
    }

    let matrix = Matrix::read(&factors)?;
    let per_round = warmup.checked_add(runs).map(|n| n as usize);
    match matrix.size().zip(per_round).and_then(|(c, n)| c.checked_mul(n)) {
        Some(total) if total <= MOST_RUNS => {}
        _ => return invalid(runs_at, format!("the experiment has more than {MOST_RUNS} runs")),
    }
    let combinations = matrix.combinations();
    let baseline = experiment.get("baseline").map(|v| matrix.baseline(v, &combinations)).transpose()?;

    let prepare = actions.get("prepare").map(|v| commands(v, "prepare")).transpose()?.unwrap_or_default();
    let run = command(actions.required("run")?, "run")?;
    let timeout_ns = match actions.get("timeout") {
        Some(value) => match duration(value, "timeout")? {
            0 => return invalid(value.span().start, "timeout must be longer than zero"),
            ns => Some(ns),
        },
        None => None,
    };
    let (inputs, outputs) = (paths(&inputs)?, paths(&outputs)?);

    let factor_names: Vec<&str> = matrix.keys.iter().map(|(k, _)| k.as_str()).collect();
    let path_names = inputs.iter().chain(&outputs).map(|(name, _)| name.as_str());
    let names: Vec<&str> = factor_names.iter().copied().chain(path_names).collect();
    let mut warnings: Vec<String> = Vec::new();
    let mut warn = |text: String| {
        if !warnings.contains(&text) {
            warnings.push(text);
        }
    };
    for (_, path) in inputs.iter().chain(&outputs) {
        for unknown in unknown_placeholders(path, &factor_names) {
            warn(format!("the path '{path}' keeps the text {{{unknown}}}; only names of [matrix] are replaced there"));
        }
    }
    for word in prepare.iter().flatten().chain(&run) {
        for unknown in unknown_placeholders(word, &names) {
            let hint = near(unknown, names.iter().copied()).map(|n| format!("; did you mean {{{n}}}?"));
            let hint = hint.unwrap_or_default();
            warn(format!("the argument '{word}' keeps the text {{{unknown}}}, which names nothing{hint}"));
        }
    }
    if !outputs.is_empty() && prepare.is_empty() {
        warn("there are outputs but no prepare command, so a run starts with what the last one left".into());
    }
    if order == Order::Sequential && combinations.len() > 1 {
        warn("with order = \"sequential\", slow changes of the machine look like differences".into());
    }

    let configure = |factors: Vec<Factor>| -> Checked<Configuration> {
        let mut all: Vec<Replacement> = factors.iter().map(|f| (f.name.clone(), f.level.text.clone().into())).collect();
        let argument = |(name, path): &(String, String)| Argument::named(name, expand(path.as_ref(), &all).into());
        let (inputs, outputs): (Vec<_>, Vec<_>) =
            (inputs.iter().map(argument).collect(), outputs.iter().map(argument).collect());
        let paths = declare(&inputs, &outputs, Some(directory)).map_err(|message| Invalid { at: None, message })?;
        all.extend(replacements(&paths));
        let words = |words: &Vec<String>| locate(words.iter().map(|w| expand(w.as_ref(), &all)).collect(), directory);
        Ok(Configuration { prepare: prepare.iter().map(words).collect(), run: words(&run), factors, paths })
    };
    let configurations = combinations.into_iter().map(configure).collect::<Checked<Vec<_>>>()?;
    Ok(Benchmark {
        name: name.into(),
        directory: directory.into(),
        runs,
        warmup,
        order,
        seed,
        reboot,
        interval_ns,
        timeout_ns,
        primary,
        baseline,
        configurations,
        // A measured program that waits for a person cannot be repeated.
        stdin: redirection(&actions, "stdin", "null", directory)?,
        stdout: redirection(&actions, "stdout", "inherit", directory)?,
        stderr: redirection(&actions, "stderr", "inherit", directory)?,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const DUES: &str = r#"version = 1

[experiment]
name = "dues-compression"
runs = 10
warmup = 1
order = "random"
seed = 7
baseline = { level = "best", workers = 4 }
primary = ["time.wall", "size.output_growth"]

[inputs]
evidence = "data/evidence.bin"

[outputs]
db = "work/{level}"

[matrix]
level = ["fast", "best"]
workers = [1, 4]

[command]
prepare = ["rm", "-rf", "{db}"]
run = ["./dues", "store", "{evidence}", "--dbpath={db}", "-j{workers}", "{{level}}"]
timeout = "30m"
stdout = "null"
"#;

    fn folder() -> PathBuf {
        std::path::absolute("somewhere").unwrap()
    }

    fn error(text: &str) -> String {
        parse(text, &folder()).unwrap_err()
    }

    fn texts(words: &[OsString]) -> Vec<&str> {
        words.iter().map(|w| w.to_str().unwrap()).collect()
    }

    #[test]
    fn a_complete_file() {
        let b = parse(DUES, &folder()).unwrap();
        assert_eq!((b.name.as_str(), b.runs, b.warmup, b.seed), ("dues-compression", 10, 1, Some(7)));
        assert_eq!((b.order, b.reboot, b.interval_ns), (Order::Random, Reboot::Experiment, 10_000_000));
        assert_eq!(b.timeout_ns, Some(1_800_000_000_000));
        assert_eq!(b.primary, [metrics::TIME_WALL, metrics::find("size.output_growth").unwrap()]);
        assert_eq!((&b.stdin, &b.stdout, &b.stderr), (&"null".into(), &"null".into(), &"inherit".into()));
        assert_eq!(b.warnings, [""; 0]);
        // The order of the file, not of the alphabet. The last key changes fastest.
        let levels = |c: &Configuration| c.factors.iter().map(|f| f.level.text.clone()).collect::<Vec<_>>().join(" ");
        assert_eq!(b.configurations.iter().map(levels).collect::<Vec<_>>(), ["fast 1", "fast 4", "best 1", "best 4"]);
        assert_eq!(b.baseline, Some(3));

        let last = &b.configurations[3];
        assert_eq!(last.factors[1].level, Level { text: "4".into(), number: Some(4.0) });
        assert_eq!(texts(&last.prepare[0]), ["rm", "-rf", "work/best"]);
        assert_eq!(texts(&last.run[1..]), ["store", "data/evidence.bin", "--dbpath=work/best", "-j4", "{level}"]);
        assert_eq!(PathBuf::from(&last.run[0]), folder().join("dues"));
        assert_eq!(last.paths[1].path, folder().join("work/best"));
    }

    #[test]
    fn a_small_file_has_defaults() {
        let b = parse("version=1\nexperiment={name='x',runs=1}\ncommand={run=['x']}", &folder()).unwrap();
        assert_eq!((b.order, b.reboot, b.warmup, b.baseline), (Order::Interleaved, Reboot::Experiment, 0, None));
        assert_eq!((b.configurations.len(), b.configurations[0].factors.len()), (1, 0));
        assert_eq!(texts(&b.configurations[0].run), ["x"]);
        let marked = "\u{feff}version = 1\r\n[experiment]\r\nname = 'x'\r\nruns = 1\r\n[command]\r\nrun = ['x']\r\n";
        assert!(parse(marked, &folder()).is_ok(), "a file as Windows editors write it");
    }

    #[test]
    fn every_mistake_is_explained_at_its_place() {
        for (from, to, expected) in [
            ("runs = 10", "run = 10", "5:1: unknown key 'run' in [experiment]; did you mean 'runs'?"),
            ("[matrix]", "[matrx]", "18:2: unknown key 'matrx'; did you mean 'matrix'?"),
            ("timeout", "zebra", "25:1: unknown key 'zebra' in [command]"),
            ("version = 1", "version = 2", "1:11: version 2 is newer than this highwater understands (1)"),
            ("version = 1", "version = 0", "1:11: version 0 does not exist"),
            ("version = 1", "", "1:1: the file needs a first line with: version = 1"),
            ("runs = 10", "runs = 0", "5:8: runs must be at least 1"),
            ("runs = 10", "runs = -3", "5:8: runs must be at least 1"),
            ("runs = 10", "runs = '10'", "5:8: runs must be a whole number, not a string"),
            ("runs = 10", "runs = 10.0", "5:8: runs must be a whole number, not a float"),
            ("runs = 10", "runs = 5_000_000_000", "5:8: runs is out of range"),
            ("runs = 10", "runs = 99999", "5:8: the experiment has more than 100000 runs"),
            ("runs = 10", "", "3:2: [experiment] needs the key 'runs'"),
            ("warmup = 1", "warmup = -1", "6:10: warmup is out of range"),
            ("name = \"dues-compression\"", "name = ' '", "4:8: name is empty"),
            ("name = \"dues-compression\"", "name = '12'", "4:8: the name '12' looks like the number of an experiment"),
            ("\"random\"", "\"rnd\"", "7:9: order must be interleaved, random, sequential, not 'rnd'"),
            ("\"random\"", "\"interleaved\"", "8:1: seed is only used with order = \"random\""),
            ("seed = 7", "seed = -7", "8:8: seed must not be negative"),
            ("seed = 7", "reboot = 'never'", "8:10: reboot must be experiment, run, off, not 'never'"),
            (
                "seed = 7",
                "reboot = 'run'",
                "8:1: reboot = \"run\" cannot be combined with warmup = 1: a warmup would fill the caches that the \
                 reboot emptied",
            ),
            ("seed = 7", "interval = '1us'", "8:12: interval: the shortest supported interval is 1ms"),
            ("seed = 7", "interval = '10'", "8:12: interval: add a unit, for example 10ms or 2s"),
            ("level = \"best\"", "level = \"max\"", "9:22: baseline has level = 'max', which is not in matrix.level"),
            (", workers = 4 }", " }", "9:12: baseline must also name a value of matrix.workers"),
            (
                "workers = 4 }",
                "worker = 4 }",
                "9:30: unknown key 'worker' in [experiment.baseline]; did you mean 'workers'?",
            ),
            (
                "{ level = \"best\", workers = 4 }",
                "'best'",
                "9:12: baseline must be a table such as { key = \"value\" }, not a string",
            ),
            ("\"time.wall\"", "\"time.wal\"", "10:12: unknown metric 'time.wal'; did you mean time.wall?"),
            ("\"time.wall\"", "\"speed\"", "10:12: unknown metric 'speed'"),
            ("\"data/evidence.bin\"", "\"\"", "13:12: inputs.evidence is empty"),
            (
                "db = \"work/{level}\"",
                "level = \"work\"",
                "19:1: the name 'level' is used in [matrix] and in [outputs]",
            ),
            (
                "db = \"work/{level}\"",
                "d-b = \"work\"",
                "16:1: the name 'd-b' must start with a letter and contain only letters, digits and '_'",
            ),
            ("[\"fast\", \"best\"]", "[]", "19:9: matrix.level is empty"),
            ("[\"fast\", \"best\"]", "\"best\"", "19:9: matrix.level must be a list, not a string"),
            ("[1, 4]", "[1, 4, \"4\"]", "20:18: matrix.workers has the value '4' twice"),
            ("[1, 4]", "[4, inf]", "20:15: matrix.workers has a number that is not finite"),
            (
                "[1, 4]",
                "[4, 2026-01-01]",
                "20:15: every value of matrix.workers must be a string, a number or a boolean, not a datetime",
            ),
            ("[\"rm\", \"-rf\", \"{db}\"]", "\"rm\"", "23:11: prepare must be a list, not a string"),
            ("[\"rm\", \"-rf\", \"{db}\"]", "[[\"rm\"], []]", "23:20: prepare is empty"),
            ("\"30m\"", "\"0s\"", "25:11: timeout must be longer than zero"),
            ("\"-j{workers}\"", "4", "24:58: every part of run must be a string, not an integer"),
            ("\"./dues\"", "\"du\\u0000es\"", "24:8: every part of run contains a zero byte"),
            (
                "work/{level}",
                "data",
                " input 'data/evidence.bin' lies inside output 'data', so its size would count twice",
            ),
        ] {
            assert!(DUES.contains(from), "{from}");
            assert_eq!(error(&DUES.replacen(from, to, 1)), expected, "{to}");
        }
        assert_eq!(error("version = 1\n[command]\nrun=['x']"), "1:1: the section [experiment] is missing");
        assert!(error("version = 1\nö = ").starts_with("2:"));
        let huge: String = (0..40).map(|i| format!("k{i} = [1, 2, 3, 4]\n")).collect();
        assert!(error(&DUES.replace("[matrix]", &format!("[matrix]\n{huge}"))).contains("more than 100000 runs"));
    }

    #[test]
    fn suspicious_files_get_warnings() {
        let warnings = |from: &str, to: &str| parse(&DUES.replacen(from, to, 1), &folder()).unwrap().warnings;
        assert_eq!(
            warnings("-j{workers}", "-j{worker}"),
            ["the argument '-j{worker}' keeps the text {worker}, which names nothing; did you mean {workers}?"]
        );
        assert!(warnings("work/{level}", "{evidence}.db")[0].contains("only names of [matrix]"));
        assert!(warnings("prepare = [\"rm\", \"-rf\", \"{db}\"]", "")[0].contains("what the last one left"));
        assert!(warnings("\"random\"\nseed = 7", "\"sequential\"")[0].contains("slow changes"));
        assert_eq!(warnings("store", "{} {{.ID}} {"), [""; 0]);
    }

    #[test]
    fn the_files_in_the_documentation_are_valid() {
        let guide = include_str!("../../../../docs/benchmarking.md");
        for (text, examples) in [(guide, 2), (include_str!("../../../../README.md"), 1)] {
            let text = text.replace("\r\n", "\n");
            let files: Vec<_> = text.split("```toml\n").filter(|part| part.starts_with("version")).collect();
            assert_eq!(files.len(), examples);
            for file in files {
                let benchmark = parse(file.split("```").next().unwrap(), &folder()).unwrap();
                assert_eq!(benchmark.warnings, [""; 0], "{file}");
            }
        }
    }

    #[test]
    fn a_missing_input_is_found_before_anything_runs() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dues.toml");
        std::fs::write(&path, DUES).unwrap();
        assert!(read(&path).unwrap_err().ends_with("dues.toml: inputs.evidence 'data/evidence.bin' does not exist"));
        std::fs::create_dir(dir.path().join("data")).unwrap();
        std::fs::write(dir.path().join("data/evidence.bin"), "x").unwrap();
        let (text, benchmark) = read(&path).unwrap();
        assert_eq!((text.as_str(), benchmark.directory.as_path()), (DUES, dir.path()));
        assert!(read(&dir.path().join("none.toml")).unwrap_err().starts_with("cannot read"));
        std::fs::write(&path, "#".repeat(MOST_BYTES as usize + 1)).unwrap();
        assert!(read(&path).unwrap_err().contains("larger than 1 MiB"));
    }

    proptest! {
        #[test]
        fn no_text_makes_the_parser_panic(text in "\\PC*") {
            let _ = parse(&text, &folder());
        }

        #[test]
        fn no_damaged_file_makes_the_parser_panic(at in 0..DUES.len(), cut in 0usize..40, with in "[\\[\\]{}=\"'#\n,a-z0-9.é-]{0,12}") {
            // The file is ASCII, so every offset is a border.
            let end = (at + cut).min(DUES.len());
            let _ = parse(&format!("{}{with}{}", &DUES[..at], &DUES[end..]), &folder());
        }
    }
}
