//! Minimal ANSI styling, off when stdout isn't a terminal or NO_COLOR is set.

use std::fmt::Display;
use std::io::IsTerminal;
use std::sync::OnceLock;

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
    })
}

fn paint(code: &str, s: impl Display) -> String {
    if enabled() {
        format!("\x1b[{code}m{s}\x1b[0m")
    } else {
        s.to_string()
    }
}

pub fn red(s: impl Display) -> String {
    paint("31", s)
}

pub fn yellow(s: impl Display) -> String {
    paint("33", s)
}

pub fn green(s: impl Display) -> String {
    paint("32", s)
}

pub fn dim(s: impl Display) -> String {
    paint("2", s)
}

pub fn reverse(s: impl Display) -> String {
    paint("7", s)
}
