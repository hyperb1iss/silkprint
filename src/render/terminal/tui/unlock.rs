//! Asking for the password of a protected PDF.

use std::path::{Path, PathBuf};

use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use super::App;
use super::docs::{Arrival, Unopened, absolute};
use super::input::edit_text;

/// A document waiting for its password.
pub(super) struct Unlock {
    path: PathBuf,
    /// What to do with the document once it's open.
    then: Arrival,
    pub(super) typed: String,
    /// The last password was wrong.
    pub(super) failed: bool,
}

impl Unlock {
    pub(super) fn name(&self) -> String {
        super::docs::file_name(&self.path)
    }
}

impl App {
    /// Open a local file and go on with `then`, after asking for a password if
    /// it takes one. Returns whether the document is there already.
    pub(super) fn bring(&mut self, path: &Path, then: Arrival) -> bool {
        match self.read(path) {
            Ok(opened) => {
                self.land(self.active, opened, then);
                true
            }
            Err(Unopened::Locked) => {
                self.toast = None;
                self.unlock = Some(Unlock {
                    path: absolute(path),
                    then,
                    typed: String::new(),
                    failed: false,
                });
                false
            }
            Err(Unopened::Failed(message)) => {
                self.complain(message);
                false
            }
        }
    }

    pub(super) fn unlock_key(&mut self, code: KeyCode, mods: KeyModifiers) {
        let Some(unlock) = &mut self.unlock else {
            return;
        };
        match code {
            KeyCode::Esc => self.unlock = None,
            KeyCode::Enter if !unlock.typed.is_empty() => self.try_password(),
            _ => {
                if edit_text(&mut unlock.typed, code, mods) {
                    unlock.failed = false;
                }
            }
        }
    }

    fn try_password(&mut self) {
        let Some(mut unlock) = self.unlock.take() else {
            return;
        };
        let password = std::mem::take(&mut unlock.typed);
        self.passwords.insert(unlock.path.clone(), password);
        match self.read(&unlock.path) {
            Ok(opened) => self.land(self.active, opened, unlock.then),
            Err(Unopened::Locked) => {
                self.passwords.remove(&unlock.path);
                unlock.failed = true;
                self.unlock = Some(unlock);
            }
            Err(Unopened::Failed(message)) => self.complain(message),
        }
    }
}
