//! One measured run from launch to final counters.
use super::live::Live;
use super::sampler::Sampler;
use super::summary::{Inputs, summarize};
use crate::metrics::Metric;
use crate::platform::{
    Context, Error, Event, Exit, LaunchSpec, OrphanPolicy, ProcessList, Sample, TreeSignal, launch, monotonic_ns,
    online_cpus, process_cpu_ns, process_rss_peak,
};

#[derive(Clone, Copy, Debug)]
pub struct RunConfig {
    pub interval_ns: u64,
    pub timeout_ns: Option<u64>,
    /// Time between SIGTERM and SIGKILL after a timeout.
    pub kill_after_ns: u64,
    pub orphans: OrphanPolicy,
}

pub struct RunOutcome {
    pub backend: &'static str,
    pub started_at: jiff::Timestamp,
    pub exit: Exit,
    pub timed_out: bool,
    /// Stopped early by a signal to the profiler or by Ctrl-C.
    pub partial: bool,
    pub metrics: Vec<Metric>,
    pub warnings: Vec<String>,
    /// Times are relative to the start of the run.
    pub samples: Vec<Sample>,
    /// Times are relative to the start of the run here too.
    pub processes: Option<ProcessList>,
}

pub fn run(spec: LaunchSpec, config: &RunConfig, live: Option<std::sync::Arc<Live>>) -> Result<RunOutcome, Error> {
    let mut target = launch(spec)?;
    let sampler = Sampler::start(target.sample_source()?, config.interval_ns, live).context("start the sampler")?;
    let cpu_before = process_cpu_ns();
    let started_at = jiff::Timestamp::now();
    let started = match target.start() {
        Ok(s) => s,
        Err(e) => {
            sampler.stop();
            return Err(e);
        }
    };

    let mut deadline = config.timeout_ns.map(|t| started.before_spawn_ns.saturating_add(t));
    let (mut timed_out, mut partial) = (false, false);
    let (exit_ns, exit) = loop {
        match target.wait(deadline)? {
            Event::Exited { at_ns, exit } => break (at_ns, exit),
            Event::Deadline if !timed_out => {
                timed_out = true;
                target.signal(TreeSignal::Terminate)?;
                deadline = Some(monotonic_ns().saturating_add(config.kill_after_ns));
            }
            Event::Deadline => {
                target.signal(TreeSignal::Kill)?;
                deadline = None;
            }
            Event::Interrupt if partial => target.signal(TreeSignal::Kill)?,
            Event::Interrupt => {
                partial = true;
                target.signal(TreeSignal::Interrupt)?;
            }
            Event::Terminate => {
                partial = true;
                target.signal(TreeSignal::Terminate)?;
            }
        }
    };
    let policy = if timed_out || partial { OrphanPolicy::Kill } else { config.orphans };
    let counters = target.finish(policy, deadline)?;
    let profiler_cpu_ns = process_cpu_ns() - cpu_before;
    let recording = sampler.stop().ok_or_else(|| Error::Internal("the sampling thread panicked".into()))?;

    let start = started.before_spawn_ns;
    let mut processes = target.processes(recording.processes, exit_ns);
    if let Some(list) = &mut processes {
        list.relative_to(start);
    }
    let mut warnings = target.warnings();
    let metrics = summarize(
        &Inputs {
            sources: target.sources(),
            started,
            exit_ns,
            policy,
            counters: &counters,
            samples: &recording.samples,
            sampler: &recording.stats,
            online_cpus: online_cpus(),
            profiler_cpu_ns,
            profiler_rss: process_rss_peak(),
        },
        &mut warnings,
    );
    Ok(RunOutcome {
        backend: target.backend(),
        started_at,
        exit,
        timed_out,
        partial,
        metrics,
        warnings,
        processes,
        samples: {
            let running = recording.samples.into_iter().filter(|s| s.t_ns >= start);
            running.map(|s| Sample { t_ns: s.t_ns - start, ..s }).collect()
        },
    })
}
