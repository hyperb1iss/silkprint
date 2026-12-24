//! Opening PDFs from the command line, protected ones included.

use std::io::{self, IsTerminal, Write};
use std::time::Duration;

use ratatui::crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};
use ratatui::crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use silkprint::error::SilkprintError;
use silkprint::render::document::Document;
use silkprint::render::terminal::tty::{Keyboard, Signals};

use crate::cli_ui::purple;

/// Open something that may be a protected PDF, asking for the password if it
/// takes one. Returns the password too, to open the next version with.
pub(crate) fn unlock(
    name: &str,
    open: impl Fn(Option<&str>) -> Result<Document, SilkprintError>,
) -> miette::Result<(Document, Option<String>)> {
    const TRIES: usize = 3;
    let mut password = None;
    for _ in 0..TRIES {
        match open(password.as_deref()) {
            Ok(document) => return Ok((document, password)),
            Err(error @ SilkprintError::PdfPasswordRequired) => {
                password = Some(answer(name, false, error)?);
            }
            Err(error @ SilkprintError::PdfPasswordIncorrect) => {
                password = Some(answer(name, true, error)?);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok((open(password.as_deref())?, password))
}

/// The user's answer, or `error` if there is no terminal to ask on.
fn answer(name: &str, again: bool, error: SilkprintError) -> miette::Result<String> {
    if !io::stderr().is_terminal() {
        return Err(error.into());
    }
    ask_password(name, again)
        .ok_or_else(|| miette::miette!("{name} stays locked, no password given"))
}

/// Asks for a password on the terminal, showing a dot for every character.
fn ask_password(name: &str, again: bool) -> Option<String> {
    let mut out = io::stderr();
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let label = if again {
        "wrong password for"
    } else {
        "password for"
    };
    let signals = Signals::listen();
    let keyboard = Keyboard::open();
    enable_raw_mode().ok()?;
    let _ = write!(out, "  {} {name}: ", purple(label));
    let _ = out.flush();
    let mut typed = String::new();
    let mut has_more = false;
    let answer = loop {
        let patience = Duration::from_millis(if has_more { 0 } else { 100 });
        if signals.stop() || !keyboard.wait(patience) {
            break None;
        }
        // The rest of what was pasted has left the terminal by now.
        has_more = keyboard.ready().unwrap_or(false);
        if !has_more {
            continue;
        }
        let Ok(event) = read() else { break None };
        let Event::Key(key) = event else { continue };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Enter => break Some(typed).filter(|typed| !typed.is_empty()),
            KeyCode::Esc => break None,
            KeyCode::Char('c' | 'd') if ctrl => break None,
            KeyCode::Char('u') if ctrl => {
                let _ = write!(out, "{}", "\u{8} \u{8}".repeat(typed.chars().count()));
                typed.clear();
            }
            KeyCode::Char(ch) if !ctrl => {
                typed.push(ch);
                let _ = write!(out, "\u{2022}");
            }
            KeyCode::Backspace if typed.pop().is_some() => {
                let _ = write!(out, "\u{8} \u{8}");
            }
            _ => {}
        }
        let _ = out.flush();
    };
    let _ = disable_raw_mode();
    // Leave nothing behind for the document to follow.
    let _ = write!(out, "\r\u{1b}[2K");
    let _ = out.flush();
    if signals.stop() {
        // What a shell reports for a program that was told to end.
        std::process::exit(143);
    }
    answer
}
