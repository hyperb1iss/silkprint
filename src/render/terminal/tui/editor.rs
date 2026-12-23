//! Hand the terminal to `$EDITOR` and take it back.

use std::io;
use std::path::Path;
use std::process::Command;

use ratatui::crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};

/// Edit `path` with `command`, starting at `line` when the editor is one we
/// know how to ask.
pub(super) fn run(command: &str, path: &Path, line: usize) -> io::Result<()> {
    let args = arguments(command, path, line);
    let Some((program, args)) = args.split_first() else {
        return Err(io::Error::other("no editor"));
    };
    execute!(
        io::stdout(),
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    )?;
    disable_raw_mode()?;
    let status = Command::new(program).args(args).status();
    enable_raw_mode()?;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste
    )?;
    status.map(|_| ())
}

fn arguments(command: &str, path: &Path, line: usize) -> Vec<String> {
    let mut args: Vec<String> = command.split_whitespace().map(str::to_string).collect();
    let file = path.display().to_string();
    let program = args
        .first()
        .and_then(|program| Path::new(program).file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    match program.as_str() {
        "vi" | "vim" | "nvim" | "nano" | "emacs" | "emacsclient" | "kak" | "micro" | "joe" => {
            args.extend([format!("+{line}"), file]);
        }
        "hx" | "helix" | "zed" | "subl" => args.push(format!("{file}:{line}")),
        "code" | "code-insiders" | "codium" | "cursor" | "windsurf" => {
            args.extend(["--goto".to_string(), format!("{file}:{line}")]);
        }
        _ => args.push(file),
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_editors_open_at_the_line_being_read() {
        let path = Path::new("/tmp/a.md");
        assert_eq!(arguments("nvim", path, 7), ["nvim", "+7", "/tmp/a.md"]);
        assert_eq!(
            arguments("/usr/bin/hx", path, 7),
            ["/usr/bin/hx", "/tmp/a.md:7"]
        );
        assert_eq!(
            arguments("code --wait", path, 7),
            ["code", "--wait", "--goto", "/tmp/a.md:7"]
        );
        assert_eq!(
            arguments("mystery -x", path, 7),
            ["mystery", "-x", "/tmp/a.md"]
        );
    }
}
