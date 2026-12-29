//! Runs every configuration of a benchmark file in a planned order.
use super::data::{DEFAULT_MIN_EFFECT, print};
use super::measure::{Job, check_boot, not_rebooted, terminal_is_free};
use super::{Failure, INTERNAL, INTERRUPTED, Output, USAGE};
use crate::boot;
use crate::engine::RunConfig;
use crate::experiment::file::{self, Benchmark, Configuration};
use crate::experiment::plan::{Plan, Step, steps};
use crate::experiment::{Factor, Order, Place, Reboot};
use crate::group::{self, Key};
use crate::host;
use crate::metrics as m;
use crate::platform::{BackendChoice, OrphanPolicy};
use crate::record::RunRecord;
use crate::report::{self, Request, Set, Tested};
use crate::stats::compare::Correction;
use crate::store::{Attempt, Experiment, ExperimentFilter, Filter, Query, Store, Warmup};
use crate::ui::report::exit_text;
use crate::ui::{overview, term, theme, units};
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const FAILED: i32 = 1;
const PENDING: i32 = 3;
const KILL_AFTER_NS: u64 = 5_000_000_000;

/// Run the experiment that a benchmark file describes
#[derive(clap::Args)]
#[command(after_help = "\
Example of a benchmark file:
  version = 1

  [experiment]
  name = \"zstd-levels\"
  runs = 10
  baseline = { level = 3 }

  [inputs]
  data = \"corpus.bin\"

  [outputs]
  packed = \"corpus.zst\"

  [matrix]
  level = [1, 3, 9]

  [command]
  run = [\"zstd\", \"-f\", \"-{level}\", \"{data}\", \"-o\", \"{packed}\"]

The file runs commands, so treat one from somebody else like a script. All keys are explained in
docs/benchmarking.md.

Exit codes:
  0 complete, 1 a run failed, 2 usage error or invalid file, 3 stopped before a reboot with runs
  left, 125 highwater failed, 126 not executable, 127 not found, 130 interrupted.")]
pub struct BenchArgs {
    /// Benchmark file
    #[arg(value_name = "FILE")]
    file: PathBuf,
    /// Print every command in its order, and run nothing
    #[arg(long, conflicts_with_all = ["resume", "new", "require_fresh_boot", "ignore_failure"])]
    dry_run: bool,
    /// Continue the unfinished experiment of this file. Finished runs are not repeated
    #[arg(long, conflicts_with = "new")]
    resume: bool,
    /// Start again, although the last experiment with this name is unfinished
    #[arg(long)]
    new: bool,
    /// Refuse to start if the machine was not rebooted as the file asks for
    #[arg(long)]
    require_fresh_boot: bool,
    /// Keep going when a run fails, and count it as finished
    #[arg(long)]
    ignore_failure: bool,
}

fn usage(message: String, hint: Option<&str>) -> Failure {
    Failure { message, hint: hint.map(Into::into), code: USAGE }
}

pub fn bench(args: BenchArgs, output: &Output) -> Result<i32, Failure> {
    let (text, file) = file::read(&args.file).map_err(|message| usage(message, None))?;
    file.warnings.iter().for_each(|w| output.note(w));
    if args.dry_run {
        let _ = term::stdout().write_all(schedule(&file).as_bytes()); // closed pipe
        return Ok(0);
    }
    if args.require_fresh_boot && file.reboot == Reboot::Off {
        let hint = "remove reboot = \"off\" from the file, or leave out --require-fresh-boot";
        return Err(usage("the file asks for no reboot".into(), Some(hint)));
    }
    let mut store = output.create_or_open_store()?;
    let mut session = Session::open(&args, &file, text, &store)?;
    match session.run(&args, &mut store, output)? {
        Some(code) => Ok(code),
        None => {
            if let (Some(id), false) = (session.id, output.quiet) {
                results(&file, id, &store, output)?;
            }
            Ok(0)
        }
    }
}

/// An experiment, and what was measured of it so far.
struct Session<'a> {
    file: &'a Benchmark,
    experiment: Experiment,
    /// `None` until a run is stored, so that a program that does not start leaves nothing behind.
    id: Option<i64>,
    attempts: Vec<Attempt>,
    /// Positions in the plan without a finished run, starting at 0.
    pending: Vec<usize>,
}

/// A failed run is finished if failures are ignored.
fn pending(steps: usize, attempts: &[Attempt], ignore_failure: bool) -> Vec<usize> {
    let mut finished = vec![false; steps];
    for a in attempts.iter().filter(|a| a.succeeded || (ignore_failure && !a.partial)) {
        if let Some(position) = usize::try_from(a.position - 1).ok().and_then(|i| finished.get_mut(i)) {
            *position = true;
        }
    }
    (0..steps).filter(|i| !finished[*i]).collect()
}

/// Short enough to be copied by hand.
fn new_seed() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    now.as_micros() as u64 % 1_000_000
}

fn factor_texts(factors: &[Factor]) -> Vec<(String, String)> {
    factors.iter().map(|f| (f.name.clone(), f.level.text.clone())).collect()
}

fn plan(file: &Benchmark, seed: Option<u64>) -> Plan {
    Plan {
        configurations: file.configurations.iter().map(|c| factor_texts(&c.factors)).collect(),
        steps: steps(file.configurations.len(), file.warmup, file.runs, file.order, seed.unwrap_or(0)),
    }
}

impl<'a> Session<'a> {
    fn open(args: &BenchArgs, file: &'a Benchmark, text: String, store: &Store) -> Result<Session<'a>, Failure> {
        let directory = file.directory.display().to_string();
        let name = &file.name;
        match store.latest_experiment(name)? {
            Some((id, experiment)) => {
                let attempts = store.attempts(id)?;
                let total = experiment.plan.steps.len();
                let pending = pending(total, &attempts, args.ignore_failure);
                if pending.is_empty() {
                    if args.resume {
                        let message = format!("experiment #{id} '{name}' is complete, so there is nothing to resume");
                        return Err(usage(message, Some("leave out --resume to measure everything again")));
                    }
                } else if !args.new {
                    let finished = total - pending.len();
                    let about = format!("experiment #{id} '{name}' is unfinished ({finished} of {total} runs)");
                    let same_file = experiment.file_text == text
                        && experiment.directory == directory
                        && experiment.plan.configurations == plan(file, None).configurations;
                    if !same_file {
                        let message = format!("{about}, but the file was changed or moved since it was started");
                        let hint = "restore the file and add --resume, or start again with --new";
                        return Err(usage(message, Some(hint)));
                    }
                    if !args.resume {
                        return Err(usage(about, Some("continue it with --resume, or start again with --new")));
                    }
                    return Ok(Session { file, experiment, id: Some(id), attempts, pending });
                }
            }
            None if args.resume => {
                let message = format!("this store has no experiment '{name}' to resume");
                let hint = "leave out --resume to start one, or choose another file with --store";
                return Err(usage(message, Some(hint)));
            }
            None => {}
        }
        let seed = (file.order == Order::Random).then(|| file.seed.unwrap_or_else(new_seed));
        let experiment = Experiment {
            name: name.clone(),
            directory,
            file_text: text,
            order: file.order,
            seed,
            reboot: file.reboot,
            plan: plan(file, seed),
            started_at: jiff::Timestamp::now().to_string(),
        };
        let pending = (0..experiment.plan.steps.len()).collect();
        Ok(Session { file, experiment, id: None, attempts: Vec::new(), pending })
    }

    /// What must be known about the first run of this command. Fails if a reboot is required and
    /// missing.
    fn check_start(&self, jobs: &[Job], store: &Store, required: bool) -> Result<Option<String>, Failure> {
        if self.file.reboot != Reboot::Experiment {
            return Ok(None);
        }
        let Some(last) = self.attempts.last() else { return check_boot(jobs, store, required) };
        let now = boot::detect().id;
        Ok((now.is_some() && last.boot_id.is_some() && now != last.boot_id).then(|| {
            format!("the machine was rebooted since run #{} of this experiment; file caches are empty again", last.run)
        }))
    }

    /// The same for a file that asks for a reboot before every run.
    fn check_run(&self, job: &Job, store: &Store, required: bool) -> Result<Option<String>, Failure> {
        let now = boot::detect().id;
        match self.attempts.iter().rev().find(|a| now.is_some() && a.boot_id == now) {
            Some(earlier) => {
                let warning =
                    format!("not rebooted since run #{} of this experiment; file caches may be warm", earlier.run);
                if required { Err(not_rebooted(warning)) } else { Ok(Some(warning)) }
            }
            None => check_boot(std::slice::from_ref(job), store, required),
        }
    }

    /// Measures what is pending. Returns an exit code if it stops early.
    fn run(&mut self, args: &BenchArgs, store: &mut Store, output: &Output) -> Result<Option<i32>, Failure> {
        let file = self.file;
        let jobs: Vec<Job> = file.configurations.iter().map(|c| job(file, c, output)).collect();
        let every_run = file.reboot == Reboot::Run;
        // Before any prepare command, so that a refusal changes nothing.
        let mut warning = self.check_start(&jobs, store, args.require_fresh_boot)?;
        warning.iter().for_each(|w| output.note(w));
        let host = host::detect();
        let step_of = |position: i64| self.experiment.plan.steps.get(usize::try_from(position - 1).ok()?);
        let mut groups: Vec<Option<i64>> = vec![None; jobs.len()];
        for a in &self.attempts {
            if let Some(group) = step_of(a.position).and_then(|s| groups.get_mut(s.configuration)) {
                *group = Some(a.group);
            }
        }

        let total = self.experiment.plan.steps.len();
        for (i, &position) in self.pending.iter().enumerate() {
            let step = self.experiment.plan.steps[position].clone();
            let (job, configuration) = (&jobs[step.configuration], &file.configurations[step.configuration]);
            if every_run {
                warning = self.check_run(job, store, args.require_fresh_boot)?;
                warning.iter().for_each(|w| output.note(w));
            }
            configuration.prepare.iter().try_for_each(|words| prepare(words, &file.directory))?;
            let (mut record, code) = job.run(self.id.is_none())?;
            let id = match self.id {
                Some(id) => id,
                None => store.start_experiment(&self.experiment)?,
            };
            self.id = Some(id);
            record.warmup = step.warmup;
            record.warnings.extend(warning.take());
            record.host = host.clone();
            record.group = groups[step.configuration];
            record.factors = configuration.factors.clone();
            record.place = Some(Place {
                experiment: id,
                name: file.name.clone(),
                order: file.order,
                seed: self.experiment.seed,
                reboot: file.reboot,
                position: position as i64 + 1,
                block: step.block.map(i64::from),
                repeated_later: false,
            });
            store.insert(&mut record)?;
            groups[step.configuration] = record.group;

            if !output.quiet {
                term::status(format_args!("{}", progress(&self.experiment.plan.steps, position, &record)));
            }
            let left = self.pending.len() - i - 1;
            if record.partial {
                output.note(format_args!("interrupted; {} of {total} runs are left, continue with --resume", left + 1));
                return Ok(Some(INTERRUPTED.into()));
            }
            if code != 0 && !args.ignore_failure {
                output.note(format_args!(
                    "stopped because a run failed; {} of {total} runs are left. Continue with --resume, which repeats \
                     it, or add --ignore-failure",
                    left + 1
                ));
                return Ok(Some(FAILED));
            }
            if every_run && left > 0 {
                output.note(format_args!(
                    "{left} of {total} runs are left. Reboot the machine, then continue with --resume"
                ));
                return Ok(Some(PENDING));
            }
        }
        Ok(None)
    }
}

fn job(file: &Benchmark, configuration: &Configuration, output: &Output) -> Job {
    let (program, args) = configuration.run.split_first().expect("checked with the file");
    Job {
        program: program.clone(),
        args: args.to_vec(),
        cwd: Some(file.directory.clone()),
        env: Vec::new(),
        env_clear: false,
        stdin: file.stdin.clone(),
        stdout: file.stdout.clone(),
        stderr: file.stderr.clone(),
        backend: BackendChoice::Auto,
        config: RunConfig {
            interval_ns: file.interval_ns,
            timeout_ns: file.timeout_ns,
            kill_after_ns: KILL_AFTER_NS,
            orphans: OrphanPolicy::Kill,
        },
        paths: configuration.paths.clone(),
        keep_samples: true,
        processes: true,
        live: (!output.quiet && terminal_is_free(&file.stdout, &file.stderr)).then_some(output.glyphs),
    }
}

/// Runs a command without a shell and without measuring it.
fn prepare(words: &[OsString], directory: &Path) -> Result<(), Failure> {
    let shown = command_line(words);
    let failure = |message, hint: Option<&str>| Failure { message, hint: hint.map(Into::into), code: INTERNAL };
    // Standard output is kept for the measured programs.
    let status = Command::new(&words[0])
        .args(&words[1..])
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(std::io::stderr())
        .status()
        .map_err(|e| {
            let hint = "it runs without a shell; for a shell command write [\"sh\", \"-c\", \"...\"], or \
                        [\"cmd\", \"/C\", \"...\"] on Windows";
            failure(format!("cannot start the prepare command {shown}: {e}"), Some(hint))
        })?;
    if status.success() { Ok(()) } else { Err(failure(format!("the prepare command {shown} failed: {status}"), None)) }
}

/// `run 2` or `warmup 1`: how often the configuration of a step was planned up to there.
fn number(steps: &[Step], position: usize) -> usize {
    let step = &steps[position];
    let same = |s: &&Step| s.configuration == step.configuration && s.warmup == step.warmup;
    steps[..=position].iter().filter(same).count()
}

fn progress(steps: &[Step], position: usize, record: &RunRecord) -> String {
    let step = &steps[position];
    let same = |s: &&Step| s.configuration == step.configuration && s.warmup == step.warmup;
    let what = if step.warmup { "warmup" } else { "run" };
    let (of_all, all) = (position + 1, steps.len());
    let mut parts = vec![format!("{what} {}/{}", number(steps, position), steps.iter().filter(same).count())];
    parts.extend(Some(record.factor_text()).filter(|t| !t.is_empty()));
    parts.extend(record.value(m::TIME_WALL).map(units::duration));
    parts.extend(record.exit.map(exit_text));
    let width = all.to_string().len();
    format!(" {}{of_all:>width$}/{all}{:#}  {}", theme::DIM, theme::DIM, parts.join("  "))
}

/// A command for people. Words that would be hard to tell apart get quotes.
fn command_line(words: &[OsString]) -> String {
    let word = |w: &OsString| {
        let text = w.to_string_lossy();
        if !text.is_empty() && !text.contains(|c: char| c.is_whitespace() || c.is_control() || c == '"') {
            return text.into_owned();
        }
        let shown: String = text
            .chars()
            .flat_map(|c| if c.is_control() || c == '"' { c.escape_default().collect() } else { vec![c] })
            .collect();
        format!("\"{shown}\"")
    };
    words.iter().map(word).collect::<Vec<_>>().join(" ")
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Everything that would happen, in its order.
fn schedule(file: &Benchmark) -> String {
    let steps = plan(file, file.seed).steps;
    let factors = |c: &Configuration| {
        let texts = factor_texts(&c.factors).into_iter().map(|(name, value)| format!("{name}={value}"));
        texts.collect::<Vec<_>>().join(" ")
    };
    let mut facts = vec![format!("order {}", file.order.as_str())];
    facts.push(match file.reboot {
        Reboot::Experiment => "reboot once before the experiment".into(),
        Reboot::Run => "reboot before every run".into(),
        Reboot::Off => "no reboot".into(),
    });
    facts.extend(file.baseline.map(|b| format!("baseline {}", factors(&file.configurations[b]))));
    let mut out = format!(
        "experiment {}\n{}, each with {} and {}: {} in total\n{}\nin {}\n\n",
        file.name,
        plural(file.configurations.len(), "configuration"),
        plural(file.warmup as usize, "warmup"),
        plural(file.runs as usize, "run"),
        plural(steps.len(), "run"),
        facts.join(", "),
        file.directory.display()
    );

    let same_prepare = file.configurations.iter().all(|c| c.prepare == file.configurations[0].prepare);
    let names: Vec<String> = file.configurations.iter().map(factors).collect();
    let (digits, name_width) =
        (steps.len().to_string().len(), names.iter().map(|n| n.chars().count()).max().unwrap_or(0));
    let kind_width = "warmup ".len() + file.runs.max(file.warmup).to_string().len();
    let gap = if name_width > 0 { "  " } else { "" };
    let mut counted = vec![[0usize; 2]; file.configurations.len()];
    for (i, step) in steps.iter().enumerate() {
        let c = &file.configurations[step.configuration];
        let count = &mut counted[step.configuration][usize::from(step.warmup)];
        *count += 1;
        let kind = format!("{} {count}", if step.warmup { "warmup" } else { "run" });
        let name = &names[step.configuration];
        let lead = format!("{:>digits$}  {kind:kind_width$}  {name:name_width$}{gap}", i + 1);
        if !same_prepare {
            for words in &c.prepare {
                out += &format!("{:1$}first: {2}\n", "", lead.chars().count(), command_line(words));
            }
        }
        out += &format!("{lead}{}\n", command_line(&c.run));
    }
    out.push('\n');
    if same_prepare {
        for words in &file.configurations[0].prepare {
            out += &format!("before every run: {}\n", command_line(words));
        }
    }
    if file.order == Order::Random && file.seed.is_none() {
        out += "the real order will be another one, unless the file has a seed\n";
    }
    out + "nothing was run\n"
}

/// `None` if no way of quoting works in every usual shell.
fn quoted(text: &str) -> Option<String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-:/=,+@".contains(c) || (cfg!(windows) && c == '\\');
    if !text.is_empty() && text.chars().all(plain) {
        return Some(text.into());
    }
    let safe = |c: char| !c.is_control() && !"\"'$`\\!%^".contains(c);
    text.chars().all(safe).then(|| format!("\"{text}\""))
}

/// Options with which `export` and `report` show the whole experiment.
fn options_for_all(file: &Benchmark, id: i64, output: &Output) -> Option<String> {
    let mut words = vec![format!("--experiment {id}")];
    let factors = &file.configurations[0].factors;
    if !factors.is_empty() {
        let keys = factors.iter().map(|f| format!("factor:{}", f.name)).collect::<Vec<_>>().join(",");
        words.extend(["--by".into(), keys]);
    }
    if let Some(b) = file.baseline {
        let name = file.configurations[b].factors.iter().map(|f| f.level.text.as_str()).collect::<Vec<_>>().join(", ");
        // With '=', because a value can start with a dash.
        words.push(format!("--baseline={}", quoted(&name)?));
    }
    words.extend(file.primary.iter().map(|def| format!("--metric {}", def.id)));
    if output.store != Path::new(super::DEFAULT_STORE) {
        words.push(format!("--store {}", quoted(output.store.to_str()?)?));
    }
    Some(words.join(" "))
}

/// What the finished experiment says.
fn results(file: &Benchmark, id: i64, store: &Store, output: &Output) -> Result<(), Failure> {
    let filter = Filter { experiment: Some(ExperimentFilter::Id(id)), ..Default::default() };
    let mut runs = store.select(&Query { filter, warmup: Warmup::Exclude, ..Default::default() })?;
    let measured = runs.len();
    runs.retain(RunRecord::counts);
    let left_out = measured - runs.len();
    let mut notes = Vec::new();
    if left_out > 0 {
        notes.push(format!("{} left out: repeated later or marked", plural(left_out, "run")));
    }
    let keys: Vec<Key> = file.configurations[0].factors.iter().map(|f| Key::Factor(f.name.clone())).collect();
    let groups = group::group(&runs, &keys);
    let names = group::names(&groups);
    let wanted =
        file.baseline.map(|b| file.configurations[b].factors.iter().map(|f| f.level.text.clone()).collect::<Vec<_>>());
    let baseline = wanted.and_then(|w| names.iter().position(|n| *n == w)).filter(|_| groups.len() > 1);
    match baseline {
        Some(_) => {
            // On its own, a value such as 5 says too little.
            let titled =
                |names: Vec<String>| names.iter().zip(&keys).map(|(n, k)| format!("{}={n}", k.heading())).collect();
            let sets =
                groups.into_iter().zip(names).map(|(g, names)| Set { names: titled(names), runs: g.runs }).collect();
            let tested = if file.primary.is_empty() { Tested::Headline } else { Tested::Named(file.primary.clone()) };
            let data = report::build(Request {
                selection: format!("--experiment {id}"),
                headings: keys.iter().map(|k| k.heading().to_string()).collect(),
                sets,
                baseline,
                tested,
                min_effect: DEFAULT_MIN_EFFECT,
                correction: Correction::Holm,
                excluded: Vec::new(),
            });
            print(true, |w, layout| overview::comparison(w, &data, &notes, layout), output);
        }
        None if groups.len() > 1 => print(
            true,
            |w, layout| {
                writeln!(w)?;
                overview::groups(w, &runs, &keys, layout.width)?;
                overview::notes(w, &notes, layout)
            },
            output,
        ),
        None => print(true, |w, layout| overview::repetitions(w, &runs, &notes, layout), output),
    }
    if let Some(options) = options_for_all(file, id, output) {
        output.note(format_args!("for a workbook: highwater export {options} -f xlsx -o results.xlsx"));
        output.note(format_args!("for a report: highwater report {options} -o report.html"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::ASCII;

    fn file(experiment: &str, matrix: &str) -> Benchmark {
        let text = format!(
            "version = 1\n[experiment]\nname = \"x\"\nruns = 2\n{experiment}\n[outputs]\nout = \"o/{{n}}\"\n\
             [matrix]\n{matrix}\n[command]\nprepare = [\"rm\", \"{{out}}\"]\nrun = [\"tool\", \"a b\", \"{{n}}\"]\n"
        );
        file::parse(&text, &std::path::absolute("bench").unwrap()).unwrap()
    }

    fn attempt(position: i64, succeeded: bool, partial: bool) -> Attempt {
        Attempt { run: position, position, group: 1, boot_id: None, partial, succeeded }
    }

    #[test]
    fn only_finished_runs_are_not_repeated() {
        let attempts =
            [attempt(1, true, false), attempt(2, false, false), attempt(3, false, true), attempt(9, true, false)];
        assert_eq!(pending(4, &attempts, false), [1, 2, 3]);
        assert_eq!(pending(4, &attempts, true), [2, 3]);
        let repeated = [attempt(2, false, false), attempt(2, true, false), attempt(1, true, false)];
        assert!(pending(2, &repeated, false).is_empty());
    }

    #[test]
    fn the_schedule_shows_every_command() {
        let text = schedule(&file("warmup = 1\nbaseline = { n = 2 }", "n = [1, 2]"));
        for part in [
            "2 configurations, each with 1 warmup and 2 runs: 6 runs in total",
            "order interleaved, reboot once before the experiment, baseline n=2",
            "1  warmup 1  n=1  tool \"a b\" 1\n",
            "3  run 1     n=2  tool \"a b\" 2\n",
            "first: rm ",
            "nothing was run",
        ] {
            assert!(text.contains(part), "{part}\n{text}");
        }
        assert_eq!(text.matches("first: ").count(), 6, "the folder depends on the matrix\n{text}");
        assert!(schedule(&file("order = \"random\"", "n = [1, 2]")).contains("another one"));
        assert!(!schedule(&file("order = \"random\"\nseed = 1", "n = [1, 2]")).contains("another one"));
    }

    #[test]
    fn hostile_words_stay_one_line() {
        let words = ["a", "", "b c", "\"\n\u{1b}[31m", "ä"].map(OsString::from);
        assert_eq!(command_line(&words), "a \"\" \"b c\" \"\\\"\\n\\u{1b}[31m\" ä");
    }

    #[test]
    fn the_shown_options_can_be_pasted() {
        let output = |store: &str| Output { glyphs: ASCII, verbose: false, quiet: false, store: store.into() };
        let command = |file: &Benchmark, store| options_for_all(file, 3, &output(store));
        let two = file("baseline = { n = \"-a b\", k = 1 }\nprimary = [\"time.wall\"]", "n = [\"-a b\"]\nk = [1, 2]");
        assert_eq!(
            command(&two, "highwater.db").unwrap(),
            "--experiment 3 --by factor:n,factor:k --baseline=\"-a b, 1\" --metric time.wall"
        );
        assert!(command(&two, "my store.db").unwrap().contains("--store \"my store.db\""));
        assert_eq!(command(&two, "$(id).db"), None);
        assert_eq!(command(&file("baseline = { n = \"`id`\" }", "n = [\"`id`\", \"b\"]"), "highwater.db"), None);
    }
}
