//! The reader and its password prompt in a real terminal, for what only shows
//! there.
#![cfg(unix)]

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::path::Path;
use std::process::{Child, Command};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use lopdf::{EncryptionState, EncryptionVersion, Object, Permissions};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::pty::{Winsize, openpty};
use nix::sys::signal::{Signal, kill};
use nix::sys::termios::{LocalFlags, tcgetattr};
use nix::unistd::Pid;

const PATIENCE: Duration = Duration::from_secs(60);
/// Held while a terminal is made and a program starts in it.
static STARTING: Mutex<()> = Mutex::new(());

struct Session {
    child: Child,
    screen: File,
    /// Our own end, to look at the modes the program leaves behind.
    tty: OwnedFd,
    seen: String,
    /// Kept for as long as the program runs.
    home: Option<tempfile::TempDir>,
}

impl Session {
    fn start(file: &Path, envs: &[(&str, &str)]) -> Self {
        let home = tempfile::tempdir().expect("tempdir");
        let args = ["--no-images", "--theme", "silk-dark"];
        let mut session = Self::start_in(home.path(), &args, file, envs);
        session.home = Some(home);
        session
    }

    fn start_in(home: &Path, args: &[&str], file: &Path, envs: &[(&str, &str)]) -> Self {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin!("silkprint"));
        command.args(args).arg(file).envs(envs.iter().copied());
        Self::run(command, home)
    }

    fn run(mut command: Command, home: &Path) -> Self {
        let size = Winsize {
            ws_row: 24,
            ws_col: 80,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // A program started later must not get this end of the terminal as well,
        // or it stays open. Only the copy is ours alone.
        let starting = STARTING.lock();
        let pty = openpty(Some(&size), None).expect("a terminal");
        let screen = File::from(pty.master.try_clone().expect("another handle"));
        drop(pty.master);
        let end = || pty.slave.try_clone().expect("another handle");
        let child = command
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("XDG_DATA_HOME", home.join("data"))
            .env("TERM", "xterm-256color")
            .stdin(end())
            .stdout(end())
            .stderr(end())
            .spawn()
            .expect("start");
        drop(starting);
        Self {
            child,
            screen,
            tty: pty.slave,
            seen: String::new(),
            home: None,
        }
    }

    /// Read what the program writes until `text` is in it.
    fn wait_for(&mut self, text: &str) {
        let deadline = Instant::now() + PATIENCE;
        while !self.seen.contains(text) {
            assert!(Instant::now() < deadline, "no {text:?} in {:?}", self.seen);
            self.read();
        }
    }

    /// Read for exactly this long, whether or not something comes.
    #[cfg(target_os = "linux")]
    fn read_for(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match u8::try_from(left.as_millis()) {
                Ok(0) => std::thread::sleep(left),
                Ok(left) => self.read_within(left),
                Err(_) => self.read(),
            }
        }
    }

    fn read(&mut self) {
        self.read_within(50);
    }

    fn read_within(&mut self, millis: u8) {
        let mut fds = [PollFd::new(self.screen.as_fd(), PollFlags::POLLIN)];
        let timeout = PollTimeout::from(millis);
        if poll(&mut fds, timeout).is_ok_and(|ready| ready > 0) {
            let mut bytes = [0; 4096];
            let count = self.screen.read(&mut bytes).expect("read");
            self.seen
                .push_str(&String::from_utf8_lossy(&bytes[..count]));
        }
    }

    fn press(&mut self, keys: &str) {
        self.screen.write_all(keys.as_bytes()).expect("type");
    }

    fn wait_for_end(&mut self) {
        let deadline = Instant::now() + PATIENCE;
        while self.child.try_wait().expect("wait").is_none() {
            assert!(Instant::now() < deadline, "still running: {:?}", self.seen);
            self.read();
        }
        self.read();
    }

    fn shows_typing(&self) -> bool {
        let modes = tcgetattr(&self.tty).expect("modes").local_flags;
        modes.contains(LocalFlags::ECHO | LocalFlags::ICANON)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn locked_pdf(path: &Path) {
    let mut pdf = Vec::new();
    let markdown = path.with_extension("md");
    std::fs::write(&markdown, "# Secret\n").expect("write");
    assert_cmd::Command::new(assert_cmd::cargo::cargo_bin!("silkprint"))
        .arg(&markdown)
        .args(["-o", "-"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone_into(&mut pdf);
    let mut doc = lopdf::Document::load_mem(&pdf).expect("our own PDF");
    let id = Object::string_literal("0123456789abcdef");
    doc.trailer.set("ID", vec![id.clone(), id]);
    let version = EncryptionVersion::V2 {
        document: &doc,
        owner_password: "owner",
        user_password: "sesame",
        key_length: 128,
        permissions: Permissions::all(),
    };
    let state = EncryptionState::try_from(version).expect("a key");
    doc.encrypt(&state).expect("encrypt");
    doc.save(path).expect("save");
}

/// The terminal says that it's dark, which is only a hint.
#[test]
fn a_theme_picked_in_the_reader_is_there_the_next_time() {
    const NORD: &str = "48;2;46;52;64m";
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("notes.md");
    std::fs::write(&path, "# Notes\n").expect("write");
    let envs = [("COLORTERM", "truecolor"), ("COLORFGBG", "15;0")];
    for pick in [Some("tnord\r"), None] {
        let mut session = Session::start_in(dir.path(), &["--no-images"], &path, &envs);
        session.wait_for("Notes");
        if let Some(keys) = pick {
            assert!(!session.seen.contains(NORD), "{:?}", session.seen);
            session.press(keys);
        }
        session.wait_for(NORD);
        session.press("q");
        session.wait_for_end();
    }
}

#[test]
fn a_password_prompt_that_is_stopped_gives_the_terminal_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("locked.pdf");
    locked_pdf(&path);

    let mut session = Session::start(&path, &[]);
    assert!(session.shows_typing());
    session.wait_for("password for");
    assert!(!session.shows_typing(), "the password would be readable");
    let pid = i32::try_from(session.child.id()).expect("a process");
    kill(Pid::from_raw(pid), Signal::SIGTERM).expect("signal");
    session.wait_for_end();
    assert!(session.shows_typing());

    let mut session = Session::start(&path, &[]);
    session.wait_for("password for");
    session.press("sesame\r");
    session.wait_for("Secret");
    assert!(!session.seen.contains("sesame"));
    session.press("q");
    session.wait_for_end();
    assert!(session.shows_typing());
}

/// What terminals say takes a moment, more so over a network.
#[test]
fn a_terminal_that_shows_pictures_gets_some_and_keys_still_work() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.md");
    std::fs::write(&path, "# Hello\n").expect("write");
    let args = ["--theme", "silk-dark"];
    let mut session = Session::start_in(dir.path(), &args, &path, &[]);
    session.wait_for("\u{1b}[5n");
    std::thread::sleep(Duration::from_millis(100));
    // It has kitty's pictures, and cells of 10 by 20 pixels.
    session.press("\u{1b}_Gi=31;OK\u{1b}\\\u{1b}[?62;4c\u{1b}[6;20;10t\u{1b}[0n");
    session.wait_for("\u{1b}[?1049h");
    // The question had one of these too.
    let opened = session.seen.find("\u{1b}[?1049h").expect("just seen");
    session.seen.drain(..opened);
    // The title is a picture.
    session.wait_for("\u{1b}_G");
    session.press("q");
    session.wait_for_end();
    assert!(session.shows_typing());
}

/// On Linux, crossterm never returns from a terminal that is gone. Closed in the
/// middle of an animation, it's gone between any two steps of the reader.
#[cfg(target_os = "linux")]
#[test]
fn a_reader_ends_when_its_window_closes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("long.md");
    std::fs::write(&path, "# Hello\n\n".to_string() + &"More.\n\n".repeat(2000)).expect("write");
    for batch in 0..6 {
        let start = |_| {
            // As the first program in its window.
            let mut command = Command::new("setsid");
            command
                .arg("--ctty")
                .arg(assert_cmd::cargo::cargo_bin!("silkprint"))
                .args(["--no-images", "--theme", "silk-dark"])
                .arg(&path);
            Session::run(command, dir.path())
        };
        let mut sessions: Vec<Session> = (0..8).map(start).collect();
        for session in &mut sessions {
            session.wait_for("More.");
        }
        for (idx, session) in (0..).zip(&mut sessions) {
            session.press("d");
            // Spread over the whole animation, and not right after it drew.
            let step = Duration::from_micros(1900) * (batch * 8 + idx);
            session.read_for(Duration::from_millis(20) + step);
            session.screen = File::open("/dev/null").expect("nothing");
        }
        for session in &mut sessions {
            let deadline = Instant::now() + Duration::from_secs(10);
            while session.child.try_wait().expect("wait").is_none() {
                assert!(Instant::now() < deadline, "still running without a window");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

#[test]
fn log_lines_stay_off_the_page() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a.md");
    std::fs::write(&path, "# Hello\n\nSome text.\n").expect("write");
    // Everything that is logged anywhere, while making a print preview.
    let envs = [("RUST_LOG", "trace")];
    let made = assert_cmd::Command::new(assert_cmd::cargo::cargo_bin!("silkprint"))
        .arg(&path)
        .args(["-o", "-"])
        .envs(envs)
        .assert()
        .success();
    let logged = String::from_utf8_lossy(&made.get_output().stderr).into_owned();
    assert!(logged.contains("PDF export complete"), "{logged:?}");
    let mut session = Session::start(&path, &envs);
    session.wait_for("Some");
    session.press("p");
    session.wait_for("page");
    session.press("q");
    session.wait_for_end();
    let taken = "\u{1b}[?1049h";
    let (_, page) = session.seen.split_once(taken).expect("the reader opened");
    let (page, _) = page.split_once("\u{1b}[?1049l").expect("the reader closed");
    for level in ["TRACE", "DEBUG", " INFO", " WARN"] {
        assert!(!page.contains(level), "{level} in {page:?}");
    }
}
