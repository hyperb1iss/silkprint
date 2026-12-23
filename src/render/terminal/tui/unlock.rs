//! Asking for the password of a protected PDF.

use std::path::Path;

use ratatui::crossterm::event::{KeyCode, KeyModifiers};

use super::App;
use super::docs::{Arrival, Closed, Unopened};
use super::input::edit_text;

/// A document waiting for its password.
pub(super) struct Unlock {
    closed: Closed,
    /// Which tab asked for it, and what to do with it once it's open.
    tab: usize,
    then: Arrival,
    pub(super) typed: String,
    /// The last password was wrong.
    pub(super) failed: bool,
}

impl Unlock {
    pub(super) fn name(&self) -> String {
        self.closed.name()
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
            Err(Unopened::Locked(closed)) => {
                self.ask_password(closed, self.active, then);
                false
            }
            Err(Unopened::Failed(message)) => {
                self.complain(message);
                false
            }
        }
    }

    pub(super) fn ask_password(&mut self, closed: Closed, tab: usize, then: Arrival) {
        self.toast = None;
        self.unlock = Some(Unlock {
            closed,
            tab,
            then,
            typed: String::new(),
            failed: false,
        });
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
        let closed = unlock.closed.clone();
        let origin = closed.origin();
        match closed.open(Some(&password)) {
            Ok(opened) => {
                // To open the next version of it as well.
                self.passwords.insert(origin, password);
                self.land(unlock.tab, opened, unlock.then);
            }
            Err(Unopened::Locked(_)) => {
                unlock.failed = true;
                self.unlock = Some(unlock);
            }
            Err(Unopened::Failed(message)) => self.complain(message),
        }
    }
}
