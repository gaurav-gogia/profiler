//! The live view: a few lines on standard error, redrawn in place.
//!
//! It only writes escape codes that move up and clear lines. It never reads from the
//! terminal or changes its mode, because the target may be using it.
use super::report::{fit, paint};
use super::theme::{self, Glyphs};
use super::{charts, term, units};
use crate::engine::live::{Live, Snapshot};
use crate::platform::terminal_width;
use std::io::Write;
use std::sync::Arc;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(250);

/// Runs until dropped, then removes itself from the terminal.
pub struct View {
    live: Arc<Live>,
    stop: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl View {
    pub fn start(command: String, glyphs: Glyphs) -> View {
        #[cfg(windows)]
        crate::platform::windows::enable_escape_codes();
        let live = Arc::new(Live::default());
        let (stop, stopped) = channel();
        let source = live.clone();
        let thread = std::thread::Builder::new().name("live-view".into()).spawn(move || {
            let start = Instant::now();
            let mut state = State::default();
            let mut drawn = 0;
            // Nothing is shown for programs that end within the first frame.
            while stopped.recv_timeout(FRAME) == Err(RecvTimeoutError::Timeout) {
                if let Some(s) = source.read() {
                    state.add(s);
                }
                let lines = state.lines(&command, start.elapsed(), terminal_width(), glyphs);
                draw(&lines, drawn);
                drawn = lines.len();
            }
            draw(&[], drawn);
        });
        // Without a thread there is no view, but the run is still fine.
        View { live, stop: Some(stop), thread: thread.ok() }
    }

    pub fn source(&self) -> Arc<Live> {
        self.live.clone()
    }
}

impl Drop for View {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Replaces the previous frame in one write, which avoids flicker.
fn draw(lines: &[String], previous: usize) {
    let mut out = String::new();
    if previous > 0 {
        out += &format!("\x1b[{previous}A\r\x1b[J");
    }
    for line in lines {
        out += line;
        out.push('\n');
    }
    // Always raw: the view exists only on a terminal. Colors were decided in `lines`.
    let _ = std::io::stderr().lock().write_all(out.as_bytes());
}

#[derive(Default)]
struct State {
    last: Option<Snapshot>,
    /// Time in ns, cores, resident bytes.
    history: Vec<(u64, f64, f64)>,
    /// Bytes read and written per second.
    io_rates: Option<(f64, f64)>,
}

impl State {
    fn add(&mut self, s: Snapshot) {
        if let Some(l) = self.last
            && s.t_ns > l.t_ns
        {
            let seconds = (s.t_ns - l.t_ns) as f64 / 1e9;
            let rate = |now: u64, then: u64| now.saturating_sub(then) as f64 / seconds;
            self.history.push((s.t_ns, rate(s.cpu_us, l.cpu_us) / 1e6, s.rss as f64));
            let io_rate = |now: Option<u64>, then: Option<u64>| Some(rate(now?, then?));
            self.io_rates = io_rate(s.rchar, l.rchar).zip(io_rate(s.wchar, l.wchar));
        }
        self.last = Some(s);
    }

    fn lines(&self, command: &str, elapsed: Duration, width: usize, g: Glyphs) -> Vec<String> {
        let color = term::color(&std::io::stderr());
        let style = |s, text: String| if color { paint(s, text) } else { text };
        let time = units::duration(elapsed.as_millis() as f64 * 1e6);
        let head = fit(command, width.saturating_sub(time.len() + 5).max(10));
        let mut out = vec![format!(" {}  {}", style(theme::TITLE, head), style(theme::DIM, time))];
        let (Some(s), Some(&(_, cores, rss))) = (self.last, self.history.last()) else { return out };
        let room = width.saturating_sub(22).min(60);
        // Recent history only, one point per column.
        let recent = &self.history[self.history.len().saturating_sub(room.max(1))..];
        let chart = |f: fn(&(u64, f64, f64)) -> f64| {
            let points: Vec<_> = recent.iter().map(|h| (h.0, f(h))).collect();
            style(theme::NOTE, charts::sparkline(&points, room, &g.bars))
        };
        out.push(format!(" CPU  {:>12}  {}", units::value(cores, crate::metrics::Unit::Cores), chart(|h| h.1)));
        out.push(format!(" RSS  {:>12}  {}", units::bytes(rss), chart(|h| h.2)));
        let missed = if s.missed > 0 { format!(" {} {} missed ticks", g.dot, s.missed) } else { String::new() };
        let io = self.io_rates.map_or(String::new(), |(read, written)| {
            format!(" {d} read {}/s {d} written {}/s", units::bytes(read), units::bytes(written), d = g.dot)
        });
        let detail = format!("{} threads {} {} processes{io}{missed}", s.tasks, g.dot, s.procs);
        out.push(format!(" {}", style(theme::DIM, fit(&detail, width.saturating_sub(2)))));
        out
    }
}
