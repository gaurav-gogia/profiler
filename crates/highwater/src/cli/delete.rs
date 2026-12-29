//! The `delete` command, the only one that removes measurements.
use super::query::{Filters, SELECTORS, required};
use super::{Failure, INTERNAL, Output, USAGE};
use crate::boot;
use crate::record::RunRecord;
use crate::store::{Selector, Warmup};
use crate::ui::{overview, term, units};
use std::io::{self, BufRead, IsTerminal, Write};

/// Delete stored runs, or only their time series
///
/// Deleted runs cannot be restored. To leave runs out of statistics, 'highwater mark' is the better
/// way: they stay in the store and every report says why they do not count.
#[derive(clap::Args)]
#[command(after_help = SELECTORS)]
pub struct DeleteArgs {
    /// Runs to delete. Neither runs nor filters is an error
    #[arg(value_name = "RUNS")]
    runs: Vec<Selector>,
    /// Delete only the time series, which need most of the space. The metrics stay
    #[arg(long)]
    samples_only: bool,
    /// List what would be deleted, and delete nothing
    #[arg(long, conflicts_with = "yes")]
    dry_run: bool,
    /// Do not ask. Necessary where nobody can answer
    #[arg(long)]
    yes: bool,
    #[command(flatten)]
    filters: Filters,
}

fn runs_text(n: usize) -> String {
    format!("{} {}", units::count(n as f64), if n == 1 { "run" } else { "runs" })
}

fn refused(message: &str, hint: &str, code: u8) -> Failure {
    Failure { message: message.into(), hint: Some(hint.into()), code }
}

/// The number of runs has to be typed, because a wrong selection usually has a surprising one.
fn confirmed(answer: &str, runs: usize) -> bool {
    answer.trim().parse() == Ok(runs)
}

fn ask(what: &str, runs: usize) -> Result<(), Failure> {
    let mut to = term::stderr();
    let question = format!("This deletes {what}. It cannot be undone.\nType the number of runs to go on: ");
    let answer = to.write_all(question.as_bytes()).and_then(|()| to.flush()).and_then(|()| {
        let mut answer = String::new();
        io::stdin().lock().read_line(&mut answer).map(|_| answer)
    });
    match answer {
        Ok(answer) if confirmed(&answer, runs) => Ok(()),
        _ => Err(Failure { message: "not confirmed, so nothing was deleted".into(), hint: None, code: INTERNAL }),
    }
}

pub fn delete(args: DeleteArgs, output: &Output) -> Result<u8, Failure> {
    required(&args.runs, &args.filters)?;
    let can_ask = io::stdin().is_terminal() && io::stderr().is_terminal();
    if !args.dry_run && !args.yes && !can_ask {
        let hint = "look at the runs with --dry-run, then add --yes";
        return Err(refused("deleting needs a confirmation, and there is no terminal to ask on", hint, USAGE));
    }
    let mut store = output.open_store()?;
    let runs: Vec<RunRecord> = store.select(&args.filters.query(args.runs, Warmup::Include))?;
    let ids: Vec<i64> = runs.iter().filter_map(|r| r.id).collect();
    if ids.is_empty() {
        term::status(format_args!("no runs match, so nothing was deleted"));
        return Ok(0);
    }
    let samples = units::count(store.count_samples(&ids)? as f64);
    let what = if args.samples_only {
        format!("the {samples} samples of {}", runs_text(ids.len()))
    } else {
        format!("{} with {samples} samples", runs_text(ids.len()))
    };
    // Not worth a failure: the size is only information.
    let size = || std::fs::metadata(&output.store).map_or("unknown size".into(), |m| units::bytes(m.len() as f64));
    let before = size();
    if args.dry_run || !args.yes {
        super::data::print(!args.dry_run, |w, layout| overview::list(w, &runs, layout.width), output);
    }
    if args.dry_run {
        output.note(format_args!("this would delete {what}; the store has {before}"));
        return Ok(0);
    }
    if !args.yes {
        ask(&what, ids.len())?;
    }

    let mut also = String::new();
    if args.samples_only {
        store.delete_samples(&ids)?;
    } else {
        let experiments = store.delete(&ids, &jiff::Timestamp::now().to_string())?;
        if experiments > 0 {
            also = format!(" and {experiments} {}", if experiments == 1 { "experiment" } else { "experiments" });
        }
    }
    if let Err(e) = store.compact() {
        output.note(format_args!("the runs are gone, but the file could not be made smaller: {e}"));
    }
    if !output.quiet {
        term::status(format_args!("deleted {what}{also}; the store had {before} and now has {}", size()));
    }
    let now = boot::detect().id;
    let in_this_boot = |r: &RunRecord| now.is_some() && r.boot.as_ref().is_some_and(|b| b.id == now);
    if !args.samples_only && runs.iter().any(in_this_boot) {
        output.note(
            "some of these runs were made since the last boot. Their files can still be in memory, but highwater can \
             no longer warn about it",
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_number_of_runs_confirms() {
        assert!(confirmed("12\r\n", 12) && confirmed(" 12 ", 12));
        for answer in ["", "\n", "y", "yes", "1", "12 13", "-12"] {
            assert!(!confirmed(answer, 12), "{answer:?}");
        }
    }
}
