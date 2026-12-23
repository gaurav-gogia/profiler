//! Writing to the terminal. Only `--color` and the terminal itself decide about color.
//! The automatic mode of `anstream` is avoided because it reads environment variables.
use anstream::stream::RawStream;
use anstream::{AutoStream, ColorChoice};
use std::fmt::Arguments;
use std::io::{Stderr, Stdout, Write};

pub fn color(stream: &impl RawStream) -> bool {
    match ColorChoice::global() {
        ColorChoice::Auto => stream.is_terminal(),
        ColorChoice::Never => false,
        ColorChoice::Always | ColorChoice::AlwaysAnsi => true,
    }
}

fn adapt<S: RawStream>(stream: S) -> AutoStream<S> {
    if !color(&stream) {
        return AutoStream::never(stream);
    }
    // Not at startup: the target may share the console and must find it unchanged.
    #[cfg(windows)]
    crate::platform::windows::enable_escape_codes();
    AutoStream::always_ansi(stream)
}

pub fn stdout() -> AutoStream<Stdout> {
    adapt(std::io::stdout())
}

pub fn stderr() -> AutoStream<Stderr> {
    adapt(std::io::stderr())
}

/// Writes one line to standard error. There is nowhere to report that this failed.
pub fn status(line: Arguments) {
    let _ = stderr().write_all(format!("{line}\n").as_bytes());
}
