//! `sp`, the short name of `silkprint`.

#![allow(clippy::print_stderr)]

use std::env;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let name = format!("silkprint{}", env::consts::EXE_SUFFIX);
    // Both are installed together, so the one next to this has its version.
    let program = env::current_exe()
        .map(|path| path.with_file_name(&name))
        .ok()
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name));
    let error = match run(Command::new(&program).args(env::args_os().skip(1))) {
        Ok(code) => return code,
        Err(error) => error,
    };
    eprintln!("sp: can't start {}: {error}", program.display());
    ExitCode::FAILURE
}

/// Become the other program, which then has the terminal to itself.
#[cfg(unix)]
fn run(command: &mut Command) -> std::io::Result<ExitCode> {
    use std::os::unix::process::CommandExt;
    Err(command.exec())
}

#[cfg(not(unix))]
fn run(command: &mut Command) -> std::io::Result<ExitCode> {
    let code = command.status()?.code();
    let code = code.and_then(|code| u8::try_from(code).ok());
    Ok(code.map_or(ExitCode::FAILURE, ExitCode::from))
}
