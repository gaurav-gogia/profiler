//! Commands that change what is recorded about stored runs, one or many at a time.
use super::query::{Filters, SELECTORS, required};
use super::{Failure, Output, USAGE};
use crate::record::{Mark, MarkKind, RunRecord};
use crate::store::{Selector, Store, Warmup};
use crate::ui::{overview, term};

/// Mark runs as faulty or stale, so that statistics leave them out
#[derive(clap::Args)]
pub struct MarkArgs {
    #[command(subcommand)]
    action: MarkAction,
}

#[derive(clap::Subcommand)]
enum MarkAction {
    /// The measurement is wrong, for example because the machine was busy
    #[command(after_help = SELECTORS)]
    Faulty(SetArgs),
    /// The runs are outdated, for example because the program has changed
    #[command(after_help = SELECTORS)]
    Stale(SetArgs),
    /// Remove marks
    #[command(after_help = SELECTORS)]
    Clear(ClearArgs),
}

#[derive(clap::Args)]
struct SetArgs {
    #[arg(value_name = "RUNS")]
    runs: Vec<Selector>,
    /// Why, shown in every report
    #[arg(long, value_name = "TEXT")]
    reason: Option<String>,
    #[command(flatten)]
    dry_run: DryRun,
    #[command(flatten)]
    filters: Filters,
}

#[derive(clap::Args)]
struct ClearArgs {
    /// 'faulty' or 'stale' first to remove only that mark, then the runs
    #[arg(value_name = "[MARK] RUNS")]
    words: Vec<String>,
    #[command(flatten)]
    dry_run: DryRun,
    #[command(flatten)]
    filters: Filters,
}

#[derive(clap::Args)]
struct DryRun {
    /// List the runs that would change, and change nothing
    #[arg(long)]
    dry_run: bool,
}

/// Add tags to runs or remove them
#[derive(clap::Args)]
#[command(after_help = SELECTORS)]
pub struct TagArgs {
    #[arg(value_name = "RUNS")]
    runs: Vec<Selector>,
    /// Tag to add (repeatable)
    #[arg(long, value_name = "TAG", required_unless_present = "remove")]
    add: Vec<String>,
    /// Tag to remove (repeatable)
    #[arg(long, value_name = "TAG")]
    remove: Vec<String>,
    #[command(flatten)]
    dry_run: DryRun,
    #[command(flatten)]
    filters: Filters,
}

/// Add notes to stored runs
#[derive(clap::Args)]
#[command(after_help = SELECTORS)]
pub struct AnnotateArgs {
    /// The runs, then the notes. The runs can be left out if there is a filter
    #[arg(value_name = "RUNS|KEY=VALUE", required = true)]
    words: Vec<String>,
    #[command(flatten)]
    dry_run: DryRun,
    #[command(flatten)]
    filters: Filters,
}

pub fn note(s: &str) -> Result<(String, String), String> {
    match s.split_once('=') {
        Some((k, v)) if !k.is_empty() => Ok((k.into(), v.into())),
        _ => Err("expected KEY=VALUE".into()),
    }
}

fn usage(message: String) -> Failure {
    Failure { message, hint: None, code: USAGE }
}

fn count(n: usize) -> String {
    format!("{n} {}", if n == 1 { "run" } else { "runs" })
}

/// Applies a change to the selected runs, or only lists them.
fn change(
    selectors: Vec<Selector>,
    filters: &Filters,
    dry_run: bool,
    output: &Output,
    apply: impl FnOnce(&mut Store, &[i64]) -> Result<String, Failure>,
) -> Result<u8, Failure> {
    required(&selectors, filters)?;
    let mut store = output.open_store()?;
    let runs: Vec<RunRecord> = store.select(&filters.query(selectors, Warmup::Include))?;
    if dry_run {
        super::data::print(false, |w, layout| overview::list(w, &runs, layout.width), output);
        output.note(format_args!("{} would change", count(runs.len())));
        return Ok(0);
    }
    let ids: Vec<i64> = runs.iter().filter_map(|r| r.id).collect();
    let done = apply(&mut store, &ids)?;
    if !output.quiet {
        term::status(format_args!("{done}"));
    }
    Ok(0)
}

pub fn mark(args: MarkArgs, output: &Output) -> Result<u8, Failure> {
    let (kind, args) = match args.action {
        MarkAction::Faulty(a) => (MarkKind::Faulty, a),
        MarkAction::Stale(a) => (MarkKind::Stale, a),
        MarkAction::Clear(a) => return clear(a, output),
    };
    let mark = Mark { mark: kind, reason: args.reason, marked_at: jiff::Timestamp::now().to_string() };
    change(args.runs, &args.filters, args.dry_run.dry_run, output, |store, ids| {
        store.mark(ids, &mark)?;
        Ok(format!("marked {} as {}", count(ids.len()), kind.as_str()))
    })
}

fn selectors(words: &[String]) -> Result<Vec<Selector>, Failure> {
    words.iter().map(|w| w.parse().map_err(|e| usage(format!("'{w}' does not select runs: {e}")))).collect()
}

fn clear(args: ClearArgs, output: &Output) -> Result<u8, Failure> {
    let (kinds, words) = match args.words.split_first().and_then(|(w, rest)| Some((MarkKind::parse(w)?, rest))) {
        Some((kind, rest)) => (vec![kind], rest),
        None => (MarkKind::ALL.to_vec(), &args.words[..]),
    };
    change(selectors(words)?, &args.filters, args.dry_run.dry_run, output, |store, ids| {
        store.clear_marks(ids, &kinds)?;
        let what: Vec<_> = kinds.iter().map(|k| k.as_str()).collect();
        Ok(format!("removed the marks {} from {}", what.join(" and "), count(ids.len())))
    })
}

pub fn tag(args: TagArgs, output: &Output) -> Result<u8, Failure> {
    change(args.runs, &args.filters, args.dry_run.dry_run, output, |store, ids| {
        store.tag(ids, &args.add, &args.remove)?;
        Ok(format!("changed the tags of {}", count(ids.len())))
    })
}

type Notes = Vec<(String, String)>;

/// Without a filter the first word always selects runs, even if it contains '='.
fn split_words(words: &[String], has_filter: bool) -> Result<(Vec<Selector>, Notes), Failure> {
    let (mut runs, mut notes) = (Vec::new(), Vec::new());
    for (i, word) in words.iter().enumerate() {
        if word.contains('=') && (i > 0 || has_filter) {
            notes.push(note(word).map_err(|e| usage(format!("'{word}': {e}")))?);
        } else {
            runs.push(word.clone());
        }
    }
    if notes.is_empty() {
        return Err(usage("no note given; expected KEY=VALUE after the runs".into()));
    }
    Ok((selectors(&runs)?, notes))
}

pub fn annotate(args: AnnotateArgs, output: &Output) -> Result<u8, Failure> {
    let (runs, notes) = split_words(&args.words, !args.filters.is_empty())?;
    change(runs, &args.filters, args.dry_run.dry_run, output, |store, ids| {
        store.annotate(ids, &notes)?;
        Ok(format!("annotated {}", count(ids.len())))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotate_tells_runs_from_notes() {
        let split = |words: &[&str], has_filter| {
            split_words(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>(), has_filter)
        };
        let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
        let label = |l: &str| Selector::Label(l.into());
        assert_eq!(split(&["1", "a=b=c"], false).unwrap(), (vec![Selector::Run(1)], vec![pair("a", "b=c")]));
        assert_eq!(split(&["x=1", "k=v"], false).unwrap(), (vec![label("x=1")], vec![pair("k", "v")]));
        assert_eq!(split(&["k=v"], true).unwrap(), (vec![], vec![pair("k", "v")]));
        assert_eq!(split(&["1", "2..3", "k=v"], false).unwrap().0, [Selector::Run(1), Selector::Range(2, 3)]);
        for wrong in [&["1"][..], &["k=v"], &["1", "=v"], &["9..1", "k=v"]] {
            assert!(split(wrong, false).is_err(), "{wrong:?}");
        }
    }
}
