//! Opening PDFs from the command line, protected ones included.

use std::io::{self, IsTerminal, Write};
use std::path::Path;

use ratatui::crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, read};
use ratatui::crossterm::terminal::{disable_raw_mode, enable_raw_mode};
use silkprint::error::SilkprintError;
use silkprint::render::pages::PagedDocument;

use crate::cli_ui::purple;

/// Opens a file if it is a PDF, asking for the password if it takes one.
pub(crate) fn open_pages(path: &Path) -> miette::Result<(Option<PagedDocument>, Option<String>)> {
    const TRIES: usize = 3;
    let mut password = None;
    for _ in 0..TRIES {
        match PagedDocument::read(path, password.as_deref()) {
            Ok(pages) => return Ok((pages, password)),
            Err(error @ SilkprintError::PdfPasswordRequired) => {
                password = Some(ask_password(path, false).ok_or(error)?);
            }
            Err(SilkprintError::PdfPasswordIncorrect) => {
                let asked = ask_password(path, true);
                password = Some(asked.ok_or(SilkprintError::PdfPasswordIncorrect)?);
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok((PagedDocument::read(path, password.as_deref())?, password))
}

/// Asks for a password on the terminal, showing a dot for every character.
/// `None` if there is no terminal, or no answer.
fn ask_password(path: &Path, again: bool) -> Option<String> {
    let mut out = io::stderr();
    if !out.is_terminal() {
        return None;
    }
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let name: String = name.chars().filter(|c| !c.is_control()).collect();
    let label = if again {
        "wrong password for"
    } else {
        "password for"
    };
    enable_raw_mode().ok()?;
    let _ = write!(out, "  {} {name}: ", purple(label));
    let _ = out.flush();
    let mut typed = String::new();
    let answer = loop {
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
    answer
}
