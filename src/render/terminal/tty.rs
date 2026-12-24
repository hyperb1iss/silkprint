//! The terminal as something that has to be given back in order.

#[cfg(unix)]
use std::fs::{File, OpenOptions};
use std::io::{self, IsTerminal as _};
#[cfg(unix)]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(unix)]
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use ratatui::crossterm::event;

/// Whether the reader has the screen, where nothing else may be printed.
static TAKEN: AtomicBool = AtomicBool::new(false);

pub fn is_taken() -> bool {
    TAKEN.load(Ordering::Relaxed)
}

/// The screen belongs to the reader for as long as this exists.
pub(super) struct Screen;

impl Screen {
    pub(super) fn take() -> Self {
        TAKEN.store(true, Ordering::Relaxed);
        Self
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        TAKEN.store(false, Ordering::Relaxed);
    }
}

/// Requests from outside to stop: `kill`, or the terminal's window closing.
///
/// While this exists they only set a flag, so that whoever changed the terminal
/// can put it back first. Before and after, they end the process as usual.
pub struct Signals(());

#[cfg(unix)]
struct Flags {
    stop: Arc<AtomicBool>,
    unheard: Arc<AtomicBool>,
}

#[cfg(unix)]
fn flags() -> &'static Flags {
    use signal_hook::consts::{SIGHUP, SIGTERM};
    use signal_hook::flag;
    static FLAGS: OnceLock<Flags> = OnceLock::new();
    FLAGS.get_or_init(|| {
        let stop = Arc::new(AtomicBool::new(false));
        let unheard = Arc::new(AtomicBool::new(false));
        for signal in [SIGHUP, SIGTERM] {
            let _ = flag::register_conditional_default(signal, Arc::clone(&unheard));
            // The second one doesn't wait.
            let _ = flag::register_conditional_default(signal, Arc::clone(&stop));
            let _ = flag::register(signal, Arc::clone(&stop));
        }
        Flags { stop, unheard }
    })
}

impl Signals {
    pub fn listen() -> Self {
        #[cfg(unix)]
        flags().unheard.store(false, Ordering::Relaxed);
        Self(())
    }

    #[cfg(unix)]
    #[allow(clippy::unused_self)]
    pub fn stop(&self) -> bool {
        flags().stop.load(Ordering::Relaxed)
    }

    #[cfg(not(unix))]
    #[allow(clippy::unused_self)]
    pub fn stop(&self) -> bool {
        false
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        #[cfg(unix)]
        flags().unheard.store(true, Ordering::Relaxed);
    }
}

/// The terminal, whatever is piped in and out, if one can wait for what it says.
/// On macOS, that isn't so for `/dev/tty`, only for the same terminal under its
/// own name. After `su`, that one can be closed to us.
#[cfg(unix)]
pub(super) fn open() -> Option<File> {
    use nix::unistd::ttyname;
    [
        ttyname(io::stdin()),
        ttyname(io::stdout()),
        ttyname(io::stderr()),
    ]
    .into_iter()
    .flatten()
    .chain([PathBuf::from("/dev/tty")])
    .filter_map(|name| OpenOptions::new().read(true).write(true).open(name).ok())
    .find(can_wait)
}

#[cfg(unix)]
fn can_wait(tty: &File) -> bool {
    use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
    use std::os::fd::AsFd as _;

    let mut fds = [PollFd::new(tty.as_fd(), PollFlags::POLLIN)];
    let is_asked = poll(&mut fds, PollTimeout::ZERO).is_ok();
    let state = fds[0].revents().unwrap_or(PollFlags::empty());
    is_asked && !state.contains(PollFlags::POLLNVAL)
}

/// How long to let crossterm look for a key. With `use-dev-tty`, it doesn't look
/// at all if it gets no time.
const GLANCE: Duration = Duration::from_millis(if cfg!(unix) { 1 } else { 0 });

/// The terminal that keys come from. When its window closes, crossterm asks it
/// for more over and over and never returns, so look first.
pub struct Keyboard {
    #[cfg(unix)]
    tty: Option<File>,
}

impl Keyboard {
    pub fn open() -> Self {
        Self {
            #[cfg(unix)]
            tty: {
                use std::os::fd::AsFd as _;
                let stdin = io::stdin();
                if stdin.is_terminal() {
                    stdin.as_fd().try_clone_to_owned().map(Into::into).ok()
                } else {
                    open()
                }
            },
        }
    }

    /// Wait for something to happen, at most this long. Returns whether the
    /// terminal is still there.
    pub fn wait(&self, patience: Duration) -> bool {
        #[cfg(unix)]
        if let Some(tty) = &self.tty {
            use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
            use std::os::fd::AsFd as _;

            let mut fds = [PollFd::new(tty.as_fd(), PollFlags::POLLIN)];
            let timeout = PollTimeout::try_from(patience).unwrap_or(PollTimeout::MAX);
            // Interrupted, most likely by a signal that the window changed size.
            if poll(&mut fds, timeout).is_err() {
                return true;
            }
            let state = fds[0].revents().unwrap_or(PollFlags::empty());
            if state.intersects(PollFlags::POLLHUP | PollFlags::POLLERR) {
                return false;
            }
            // macOS can't poll /dev/tty.
            if !state.contains(PollFlags::POLLNVAL) {
                return true;
            }
        }
        let _ = event::poll(patience);
        true
    }

    /// Whether [`event::read`] has something right away.
    #[allow(clippy::unused_self)]
    pub fn ready(&self) -> io::Result<bool> {
        event::poll(GLANCE)
    }
}
