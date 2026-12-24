#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::io;
use std::path::PathBuf;

use clap::Parser;
use miette::IntoDiagnostic;

mod cli_ui;
mod completions;
mod pdf_mode;
#[cfg(feature = "terminal")]
mod reader_mode;
mod theme_listing;
#[cfg(feature = "terminal")]
mod unlock;

use silkprint::cli::Cli;

use crate::cli_ui::{setup_color, setup_miette, setup_tracing};
use crate::pdf_mode::run_pdf;

/// Resolve the input file for a mode, erroring if absent or missing on disk.
fn require_input(input: Option<PathBuf>) -> miette::Result<PathBuf> {
    let path = input.ok_or_else(|| {
        miette::miette!("No input file specified. Run `silkprint --help` for usage.")
    })?;
    if !path.exists() {
        return Err(silkprint::error::SilkprintError::InputRead {
            path: silkprint::error::printable(path.display()),
            source: io::Error::new(io::ErrorKind::NotFound, "file not found"),
        }
        .into());
    }
    Ok(path)
}

// ── Entrypoint ─────────────────────────────────────────────────

fn main() -> miette::Result<()> {
    let cli = Cli::parse();

    // Configure subsystems
    setup_color(&cli.color);
    setup_miette();
    setup_tracing(cli.verbose, cli.quiet);

    // Validate flag conflicts
    cli.validate()?;

    // ── Mode dispatch ──────────────────────────────────────────

    // --list-themes: standalone mode, no input required
    if cli.list_themes {
        theme_listing::handle_list_themes()?;
        return Ok(());
    }

    // Explicit subcommand pins the mode; input may live on the subcommand.
    match &cli.command {
        Some(silkprint::cli::Command::Pdf { .. }) => {
            return run_pdf(&cli, cli.effective_input());
        }
        #[cfg(feature = "terminal")]
        Some(silkprint::cli::Command::Read { .. }) => {
            return reader_mode::run_reader(&cli, cli.effective_input());
        }
        Some(silkprint::cli::Command::Completions { shell }) => {
            print!("{}", completions::script(*shell));
            return Ok(());
        }
        Some(silkprint::cli::Command::Man) => {
            print!("{}", completions::man_page().into_diagnostic()?);
            return Ok(());
        }
        None => {}
    }

    // Bare form: read in the terminal by default; a PDF flag (-o / --check /
    // --dump-typst / --open) routes to PDF rendering instead.
    #[cfg(feature = "terminal")]
    if !cli.pdf_signaled() {
        return reader_mode::run_reader(&cli, cli.input.clone());
    }
    run_pdf(&cli, cli.input.clone())
}
