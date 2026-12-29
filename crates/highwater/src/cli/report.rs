//! The `report` command.
use super::data::{Analysis, Judging, dataset, not_empty, usage};
use super::query::{Filters, Include, SELECTORS};
use super::{Failure, INTERNAL, Output};
use crate::chart;
use crate::export;
use crate::export::html::Page;
use crate::group::Key;
use crate::record::RunRecord;
use crate::report::over_time::Collector;
use crate::report::redact::file_name;
use crate::store::{Selector, Warmup};
use crate::ui::term;
use clap::ValueEnum;
use std::collections::BTreeSet;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Format {
    /// One file with charts, tables and methods. It has no scripts and works offline
    Html,
    /// A folder with one file per chart
    Svg,
}

/// Write a report with charts for people, as one HTML file or as SVG files
#[derive(clap::Args)]
#[command(after_help = SELECTORS)]
pub struct ReportArgs {
    /// Runs for the report; all if omitted
    #[arg(value_name = "RUNS")]
    runs: Vec<Selector>,
    #[arg(short, long, value_enum, default_value = "html")]
    format: Format,
    /// File to write, '-' for standard output. For SVG a folder, which is created if necessary.
    /// Existing files are replaced
    #[arg(short, long, value_name = "PATH", default_value = "-")]
    output: PathBuf,
    /// Title of the report; the experiment or program if omitted
    #[arg(long, value_name = "TEXT")]
    title: Option<String>,
    /// Groups to show: label, program, command, host, boot, experiment, factor:NAME or note:KEY.
    /// If omitted, runs of the same command are a group
    #[arg(long, value_name = "KEY", value_delimiter = ',')]
    by: Vec<Key>,
    /// Group that the others are compared with, or a part of its name that no other group has
    #[arg(long, value_name = "GROUP")]
    baseline: Option<String>,
    /// Hide arguments, folders, declared paths and names of environment variables. Labels,
    /// tags, notes and the title stay
    #[arg(long)]
    redact: bool,
    #[command(flatten)]
    judging: Judging,
    #[command(flatten)]
    include: Include,
    #[command(flatten)]
    filters: Filters,
}

/// The experiment if all runs belong to one, otherwise the programs.
fn usual_title(runs: &[RunRecord]) -> String {
    const MOST_PROGRAMS: usize = 3;
    let experiments: BTreeSet<_> = runs.iter().map(|r| r.place.as_ref().map(|p| p.name.as_str())).collect();
    if let [Some(name)] = experiments.into_iter().collect::<Vec<_>>()[..] {
        return name.into();
    }
    let programs: BTreeSet<_> = runs.iter().map(|r| file_name(&r.program)).collect();
    if programs.len() > MOST_PROGRAMS {
        return format!("{} programs", programs.len());
    }
    programs.into_iter().collect::<Vec<_>>().join(", ")
}

pub fn report(args: ReportArgs, output: &Output) -> Result<u8, Failure> {
    let to_stdout = args.output == Path::new("-");
    if args.format == Format::Svg && to_stdout {
        return Err(usage("SVG charts need a folder".into(), "add --output charts"));
    }
    if to_stdout && io::stdout().is_terminal() {
        return Err(usage("a report cannot be shown in a terminal".into(), "add --output report.html"));
    }
    let store = output.open_store()?;
    let mut runs = not_empty(store.select(&args.filters.query(args.runs.clone(), Warmup::Include))?)?;
    let analysis = Analysis {
        runs: &args.runs,
        filters: &args.filters,
        include: &args.include,
        by: &args.by,
        baseline: args.baseline.as_deref(),
        judging: &args.judging,
        redact: args.redact,
    };
    let data = dataset(&analysis, &mut runs, output.verbose)?;

    let mut collector = Collector::new(&data, &runs);
    for run in runs.iter_mut().filter(|r| collector.wants(r)).collect::<Vec<_>>() {
        store.load_samples(run)?;
        collector.add(run);
        run.samples = Vec::new(); // the samples of a long run take many megabytes
    }
    if let [one] = &mut runs[..] {
        store.load_processes(one)?;
    }
    let charts = chart::draw(&data, &runs, &collector.finish());

    let failed = |path: &Path, e: io::Error| Failure {
        message: format!("cannot write '{}': {e}", path.display()),
        hint: None,
        code: INTERNAL,
    };
    let what = match args.format {
        Format::Html => {
            let title = args.title.unwrap_or_else(|| usual_title(&runs));
            let html = Page { title: &title, data: &data, runs: &runs, charts: &charts }.html();
            export::write(&args.output, html.as_bytes()).map_err(|e| failed(&args.output, e))?;
            format!("a report about {} runs", runs.len())
        }
        Format::Svg => {
            let count = charts.all().count();
            if count == 0 {
                let hint = Some("charts need at least two runs, or time series; --metric chooses the metrics".into());
                return Err(Failure { message: "there is nothing to draw".into(), hint, code: INTERNAL });
            }
            std::fs::create_dir_all(&args.output).map_err(|e| failed(&args.output, e))?;
            for chart in charts.all() {
                let path = args.output.join(format!("{}.svg", chart.id));
                export::write(&path, chart.svg.as_str().as_bytes()).map_err(|e| failed(&path, e))?;
            }
            charts.notes.iter().for_each(|note| output.note(note));
            if count == 1 { "1 chart".into() } else { format!("{count} charts") }
        }
    };
    if !to_stdout && !output.quiet {
        term::status(format_args!("wrote {what} to {}", args.output.display()));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::tests::runs;

    #[test]
    fn titles_name_the_experiment_or_the_programs() {
        let mut runs = runs();
        assert_eq!(usual_title(&runs), "dues");
        runs[0].program = r"C:\bin\zstd.exe".into();
        assert_eq!(usual_title(&runs), "dues, zstd.exe");
        for (i, r) in runs.iter_mut().enumerate() {
            r.program = i.to_string();
        }
        assert_eq!(usual_title(&runs), "16 programs");
    }
}
