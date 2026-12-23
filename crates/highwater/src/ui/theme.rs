//! Semantic styles. Color only repeats what words and symbols already say.
use crate::metrics::Quality;
use anstyle::{AnsiColor, Style};

pub const TITLE: Style = Style::new().bold();
pub const DIM: Style = Style::new().dimmed();
pub const GOOD: Style = AnsiColor::Green.on_default();
pub const NOTE: Style = AnsiColor::Cyan.on_default();
pub const CAUTION: Style = AnsiColor::Yellow.on_default();
pub const BAD: Style = AnsiColor::Red.on_default().bold();

pub fn quality(q: Quality) -> Style {
    match q {
        Quality::Exact => GOOD,
        Quality::Sampled => NOTE,
        Quality::Estimated => CAUTION,
        Quality::Unavailable => DIM,
    }
}

/// Symbols, with plain ASCII for terminals that cannot show the rest.
#[derive(Clone, Copy, Debug)]
pub struct Glyphs {
    pub ok: &'static str,
    pub fail: &'static str,
    pub warn: &'static str,
    pub dot: &'static str,
    pub bars: [char; 8],
    exact: &'static str,
    sampled: &'static str,
    estimated: &'static str,
}

pub const UNICODE: Glyphs = Glyphs {
    ok: "✔",
    fail: "✘",
    warn: "⚠",
    dot: "·",
    bars: ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'],
    exact: "●",
    sampled: "◐",
    estimated: "○",
};
pub const ASCII: Glyphs = Glyphs {
    ok: "ok",
    fail: "!!",
    warn: "!",
    dot: "-",
    bars: ['_', '.', ':', '-', '=', '+', '*', '#'],
    exact: "=",
    sampled: "~",
    estimated: "?",
};

impl Glyphs {
    pub fn new(ascii: bool) -> Glyphs {
        if ascii { ASCII } else { UNICODE }
    }

    pub fn quality(&self, q: Quality) -> &'static str {
        match q {
            Quality::Exact => self.exact,
            Quality::Sampled => self.sampled,
            Quality::Estimated => self.estimated,
            Quality::Unavailable => "-",
        }
    }
}
