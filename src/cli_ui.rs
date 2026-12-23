use std::borrow::Cow;
use std::fmt;
use std::io::{self, IsTerminal, Write as _};
use std::sync::atomic::{AtomicBool, Ordering};

use indicatif::{ProgressBar, ProgressStyle};
use owo_colors::OwoColorize;

use silkprint::error::SilkprintError;
use silkprint::warnings::SilkprintWarning;

static USE_COLOR: AtomicBool = AtomicBool::new(true);

pub(crate) fn color_enabled() -> bool {
    USE_COLOR.load(Ordering::Relaxed)
}

/// Color text that may come from a document or a file's name. Nothing in it
/// gets to control the terminal.
fn paint(text: &str, style: impl FnOnce(&str) -> String) -> String {
    let text = strip_control(text);
    if color_enabled() {
        style(&text)
    } else {
        text.into_owned()
    }
}

pub(crate) fn purple(s: &str) -> String {
    paint(s, |s| s.truecolor(225, 53, 255).bold().to_string())
}

pub(crate) fn cyan(s: &str) -> String {
    paint(s, |s| s.truecolor(128, 255, 234).to_string())
}

pub(crate) fn coral(s: &str) -> String {
    paint(s, |s| s.truecolor(255, 106, 193).to_string())
}

pub(crate) fn yellow(s: &str) -> String {
    paint(s, |s| s.truecolor(241, 250, 140).to_string())
}

pub(crate) fn green(s: &str) -> String {
    paint(s, |s| s.truecolor(80, 250, 123).to_string())
}

pub(crate) fn dim(s: &str) -> String {
    paint(s, |s| s.dimmed().to_string())
}

/// The command line as text. The name of a file on it can be any bytes, which
/// `std::env::args` doesn't survive.
pub(crate) fn arguments() -> Vec<String> {
    std::env::args_os()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

pub(crate) fn setup_color(mode: &str) {
    let enabled = match mode {
        "always" => true,
        "never" => false,
        _ => io::stderr().is_terminal(),
    };
    USE_COLOR.store(enabled, Ordering::Relaxed);
}

pub(crate) fn setup_miette() {
    miette::set_hook(Box::new(|_| {
        Box::new(CleanErrors(
            miette::MietteHandlerOpts::new()
                .terminal_links(false)
                .unicode(true)
                .context_lines(2)
                .tab_width(4)
                .build(),
        ))
    }))
    .ok();
}

/// Errors quote the document they are about, which may hold anything. Of all
/// that controls a terminal, only colors get through.
struct CleanErrors(miette::MietteHandler);

impl miette::ReportHandler for CleanErrors {
    fn debug(&self, error: &dyn miette::Diagnostic, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        struct Report<'a>(&'a miette::MietteHandler, &'a dyn miette::Diagnostic);
        impl fmt::Debug for Report<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                miette::ReportHandler::debug(self.0, self.1, f)
            }
        }
        let report = format!("{:?}", Report(&self.0, error));
        f.write_str(&colors_only(&report))
    }
}

fn colors_only(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(|ch: char| ch.is_control() && !matches!(ch, '\n' | '\t')) {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        let color = from.strip_prefix("\x1b[").and_then(|codes| {
            let end = codes.find(|ch: char| !ch.is_ascii_digit() && ch != ';')?;
            codes[end..].starts_with('m').then_some(end + 3)
        });
        let next = from.chars().next().map_or(0, char::len_utf8);
        out.push_str(&from[..color.unwrap_or(0)]);
        rest = &from[color.unwrap_or(next)..];
    }
    out + rest
}

/// Write to standard output. Whoever reads it may stop at any point, as `head`
/// does, and that's no error.
pub(crate) fn write_out(bytes: &[u8]) -> Result<(), SilkprintError> {
    let mut out = io::stdout().lock();
    match out.write_all(bytes).and_then(|()| out.flush()) {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => {
            Err(SilkprintError::OutputWrite {
                path: "<stdout>".to_string(),
                source: error,
            })
        }
        _ => Ok(()),
    }
}

pub(crate) fn setup_tracing(verbose: u8, quiet: bool) {
    use tracing_subscriber::EnvFilter;

    if quiet {
        return;
    }

    let filter = match verbose {
        0 => "silkprint=warn",
        1 => "silkprint=info",
        2 => "silkprint=debug",
        _ => "silkprint=trace",
    };

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(filter)),
        )
        .with_writer(log_output)
        .with_ansi(color_enabled())
        .without_time()
        .init();
}

/// Where log lines go: nowhere while they would land on top of a document.
fn log_output() -> Box<dyn io::Write> {
    #[cfg(feature = "terminal")]
    if silkprint::render::terminal::tty::is_taken() {
        return Box::new(io::sink());
    }
    Box::new(io::stderr())
}

pub(crate) const SEPARATOR: &str = "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}";

pub(crate) fn make_spinner(message: &str) -> ProgressBar {
    let pb = ProgressBar::new_spinner();
    let style = if color_enabled() {
        ProgressStyle::default_spinner()
            .tick_strings(&[
                "\u{2801}", "\u{2809}", "\u{2819}", "\u{281b}", "\u{2813}", "\u{2816}", "\u{2826}",
                "\u{2834}", "\u{2830}", "\u{2820}", "\u{2800}", "\u{2801}",
            ])
            .template("  \x1b[38;2;225;53;255m{spinner}\x1b[0m {msg}")
    } else {
        ProgressStyle::default_spinner()
            .tick_strings(&["|", "/", "-", "\\", "|"])
            .template("  {spinner} {msg}")
    };
    if let Ok(s) = style {
        pb.set_style(s);
    }
    pb.set_message(message.to_string());
    pb.enable_steady_tick(std::time::Duration::from_millis(80));
    pb
}

pub(crate) fn display_warnings(warnings: &[SilkprintWarning]) {
    for w in warnings {
        eprintln!("  {} {}", yellow("\u{26a0}"), strip_control(&w.to_string()));
    }
}

fn strip_control(s: &str) -> Cow<'_, str> {
    let is_harmful = |c: char| c.is_control() && c != '\t';
    if s.contains(is_harmful) {
        s.replace(is_harmful, "").into()
    } else {
        s.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_colors_get_through() {
        assert_eq!(colors_only("plain\n\ttext"), "plain\n\ttext");
        let colored = "\x1b[38;2;1;2;3mred\x1b[0m \x1b[m";
        assert_eq!(colors_only(colored), colored);
        assert_eq!(colors_only("a\x1b]0;title\x07b"), "a]0;titleb");
        assert_eq!(colors_only("a\x1b[2Jb\x1b[?1049hc"), "a[2Jb[?1049hc");
        assert_eq!(colors_only("a\u{9d}52;c;x\u{9c}b\r"), "a52;c;xb");
        assert_eq!(colors_only("ends \x1b[31"), "ends [31");
        assert_eq!(colors_only("ends \x1b"), "ends ");
    }

    #[test]
    fn names_cannot_bring_their_own_colors() {
        assert!(!cyan("a\x1b[31mb").contains("\x1b[31m"));
    }
}
