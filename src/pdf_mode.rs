use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use tracing::debug;

use silkprint::cli::Cli;
use silkprint::render::source::{self, Assets, SourceDocument, SourceKind};
use silkprint::warnings::SilkprintWarning;
use silkprint::{PaperSize, RenderOptions, ThemeSource};

use crate::cli_ui::{SEPARATOR, coral, cyan, dim, display_warnings, green, make_spinner, purple};

/// How standard input is named on the command line.
const STDIN: &str = "-";

fn handle_check(
    cli: &Cli,
    input: &str,
    input_path: &Path,
    options: &RenderOptions,
) -> miette::Result<()> {
    let start = Instant::now();

    let (_pdf, mut warnings) = silkprint::render(input, Some(input_path), options)?;
    if cli.validate_links {
        append_link_warnings(input, Some(input_path), &mut warnings);
    }
    let elapsed = start.elapsed();

    display_warnings(&warnings);

    eprintln!(
        "  {} {} validated in {:.0?}",
        green("\u{2713}"),
        input_name(input_path),
        elapsed,
    );

    Ok(())
}

fn handle_dump_typst(
    input: &str,
    input_path: &Path,
    output: Option<&str>,
    options: &RenderOptions,
    quiet: bool,
) -> miette::Result<()> {
    let (typst_source, warnings) =
        silkprint::render_to_typst_with_path(input, Some(input_path), options)?;

    if !quiet {
        display_warnings(&warnings);
    }

    match output {
        Some(path) if path != "-" => {
            std::fs::write(path, &typst_source).map_err(|e| {
                silkprint::error::SilkprintError::OutputWrite {
                    path: path.to_string(),
                    source: e,
                }
            })?;
            if !quiet {
                eprintln!(
                    "  {} Typst source written to {}",
                    green("\u{2713}"),
                    cyan(path)
                );
            }
        }
        _ => {
            io::stdout()
                .write_all(typst_source.as_bytes())
                .map_err(|e| silkprint::error::SilkprintError::OutputWrite {
                    path: "<stdout>".to_string(),
                    source: e,
                })?;
        }
    }

    Ok(())
}

fn handle_dump_html(
    cli: &Cli,
    input: &str,
    input_path: &Path,
    assets: &Assets,
) -> miette::Result<()> {
    let input = inline_assets(input, assets);
    let (html, warnings) =
        silkprint::render_to_html_with_path(&input, Some(input_path), cli.validate_links)?;

    if !cli.quiet {
        display_warnings(&warnings);
    }

    match cli.output.as_deref() {
        Some(path) if path != "-" => {
            std::fs::write(path, &html).map_err(|e| {
                silkprint::error::SilkprintError::OutputWrite {
                    path: path.to_string(),
                    source: e,
                }
            })?;
            if !cli.quiet {
                eprintln!("  {} HTML written to {}", green("\u{2713}"), cyan(path));
            }
        }
        _ => {
            io::stdout().write_all(html.as_bytes()).map_err(|e| {
                silkprint::error::SilkprintError::OutputWrite {
                    path: "<stdout>".to_string(),
                    source: e,
                }
            })?;
        }
    }

    Ok(())
}

/// Replace references to a document's own images with the images themselves,
/// which is the only way a single HTML file can carry them.
fn inline_assets(input: &str, assets: &Assets) -> String {
    assets
        .urls()
        .fold(input.to_string(), |body, url| match assets.data_uri(&url) {
            Some(data) => body.replace(&format!("]({url})"), &format!("]({data})")),
            None => body,
        })
}

#[allow(clippy::too_many_lines)]
fn handle_render(
    cli: &Cli,
    input: &str,
    input_path: &Path,
    options: &RenderOptions,
) -> miette::Result<()> {
    let start = Instant::now();
    let verbose = cli.verbose > 0;
    let use_spinner = !cli.quiet && !verbose && io::stderr().is_terminal();

    if verbose {
        let version = env!("CARGO_PKG_VERSION");
        let sep = dim(SEPARATOR);
        eprintln!(
            "  {} {}",
            purple("\u{1f48e}"),
            purple(&format!("silkprint v{version}"))
        );
        eprintln!("  {sep}");
        eprintln!("  {} Parsing markdown", cyan("\u{26a1}"));
    }

    let spinner = if use_spinner {
        Some(make_spinner(&format!(
            "Rendering {} with {}",
            input_name(input_path.file_name().map_or(input_path, Path::new)),
            cli.theme,
        )))
    } else {
        None
    };

    if verbose {
        eprintln!(
            "  {} Applying theme       {}",
            cyan("\u{1f3a8}"),
            coral(&cli.theme)
        );
    }

    debug!("rendering with theme: {}", cli.theme);
    let render_result = silkprint::render(input, Some(input_path), options);

    if let Some(ref sp) = spinner {
        sp.finish_and_clear();
    }

    let (pdf, mut warnings) = render_result?;
    if cli.validate_links {
        append_link_warnings(input, Some(input_path), &mut warnings);
    }
    let output_path = cli.resolve_output_path(input_path);
    let page_count = pdf.page_count;
    let pages_label = if page_count == 1 { "page" } else { "pages" };

    if verbose {
        let bar = "\u{2588}".repeat(page_count.min(20));
        eprintln!(
            "  {} Rendering pages    {} {}",
            cyan("\u{1f52e}"),
            green(&bar),
            coral(&page_count.to_string()),
        );
    }

    if let Some(path) = &output_path {
        if verbose {
            eprintln!(
                "  {} Writing PDF         {}",
                purple("\u{1f49c}"),
                cyan(&path.display().to_string()),
            );
        }
        debug!("writing PDF to: {}", path.display());
        std::fs::write(path, &pdf.bytes).map_err(|e| {
            silkprint::error::SilkprintError::OutputWrite {
                path: path.display().to_string(),
                source: e,
            }
        })?;
    } else {
        debug!("writing PDF to stdout");
        io::stdout().write_all(&pdf.bytes).map_err(|e| {
            silkprint::error::SilkprintError::OutputWrite {
                path: "<stdout>".to_string(),
                source: e,
            }
        })?;
    }

    let elapsed = start.elapsed();

    if !cli.quiet {
        display_warnings(&warnings);
    }

    if verbose {
        let sep = dim(SEPARATOR);
        eprintln!("  {sep}");
        eprintln!(
            "  {} {page_count} {pages_label} rendered in {:.0?}",
            green("\u{2713}"),
            elapsed,
        );
    } else if !cli.quiet {
        let display_path = output_path
            .as_ref()
            .map_or("<stdout>".to_string(), |p| p.display().to_string());
        eprintln!(
            "  {} {} ({page_count} {pages_label}, {:.0?})",
            green("\u{2713}"),
            cyan(&display_path),
            elapsed,
        );
    }

    if cli.open
        && let Some(ref path) = output_path
    {
        debug!("opening PDF: {}", path.display());
        open::that(path).map_err(|e| silkprint::error::SilkprintError::RenderFailed {
            details: format!("failed to open PDF viewer: {e}"),
            hint: "Check that a PDF viewer is installed and associated with .pdf files".to_string(),
        })?;
    }

    Ok(())
}

fn append_link_warnings(
    input: &str,
    input_path: Option<&Path>,
    warnings: &mut Vec<SilkprintWarning>,
) {
    let arena = comrak::Arena::new();
    let root = silkprint::render::markdown::parse(&arena, input);
    let mut collector = silkprint::warnings::WarningCollector::new();
    silkprint::render::linkcheck::validate_links(root, input_path, &mut collector);
    warnings.extend(collector.into_warnings());
}

pub(crate) fn resolve_theme_source(theme_arg: &str) -> ThemeSource {
    let path = Path::new(theme_arg);
    if path.extension().is_some_and(|ext| ext == "toml") {
        ThemeSource::Custom(path.to_path_buf())
    } else {
        ThemeSource::BuiltIn(theme_arg.to_string())
    }
}

fn theme_flag_explicit() -> bool {
    let args: Vec<String> = std::env::args().collect();
    args.iter()
        .any(|a| a == "--theme" || a.starts_with("--theme="))
        || args.windows(2).any(|w| w[0] == "-t")
        || args.iter().any(|a| a.starts_with("-t") && a.len() > 2)
}

pub(crate) fn build_render_options(cli: &Cli) -> miette::Result<RenderOptions> {
    let paper = cli
        .paper
        .as_deref()
        .map(PaperSize::from_str_case_insensitive)
        .transpose()?;
    let theme = resolve_theme_source(&cli.theme);
    let font_dirs = cli.font_dir.iter().cloned().collect();

    Ok(RenderOptions {
        theme,
        theme_explicit: theme_flag_explicit(),
        paper,
        font_dirs,
        toc: cli.toc_override(),
        title_page: cli.title_page_override(),
        ..RenderOptions::default()
    })
}

fn input_name(path: &Path) -> String {
    if path == Path::new(STDIN) {
        "standard input".to_string()
    } else {
        path.display().to_string()
    }
}

/// Whether a document is waiting on standard input. A terminal doesn't count,
/// and neither does `/dev/null` or a descriptor a parent process merely left
/// open.
fn stdin_has_document() -> bool {
    let stdin = io::stdin();
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        use std::os::unix::fs::FileTypeExt;
        let Ok(fd) = stdin.as_fd().try_clone_to_owned() else {
            return false;
        };
        std::fs::File::from(fd)
            .metadata()
            .is_ok_and(|meta| meta.file_type().is_fifo() || meta.is_file())
    }
    #[cfg(not(unix))]
    {
        !stdin.is_terminal()
    }
}

/// Read the document from standard input. `asked` is whether the user named
/// it, or we only noticed it.
fn read_stdin(asked: bool) -> miette::Result<SourceDocument> {
    let mut body = Vec::new();
    io::stdin().read_to_end(&mut body).map_err(|source| {
        silkprint::error::SilkprintError::InputRead {
            path: "standard input".to_string(),
            source,
        }
    })?;
    if body.is_empty() && !asked {
        crate::require_input(None)?;
    }
    Ok(source::from_bytes(None, body)?)
}

pub(crate) fn run_pdf(cli: &Cli, input: Option<PathBuf>) -> miette::Result<()> {
    let mut options = build_render_options(cli)?;
    let asked = input.as_deref() == Some(Path::new(STDIN));
    let (input_path, document) = if asked || (input.is_none() && stdin_has_document()) {
        // There is no file name to borrow, so the PDF goes to standard output,
        // unless that would fill the screen with it.
        let writes_pdf = !(cli.check || cli.dump_typst || cli.dump_html);
        if writes_pdf && cli.output.is_none() && (cli.open || io::stdout().is_terminal()) {
            return Err(miette::miette!(
                "A PDF made from standard input needs a name. Add `-o <FILE>`."
            ));
        }
        (PathBuf::from(STDIN), read_stdin(asked)?)
    } else {
        let path = crate::require_input(input)?;
        debug!("reading input: {}", path.display());
        let document = source::load(&path)?;
        (path, document)
    };
    // Images in a document from standard input are relative to the current
    // directory, which is what the parent of "-" amounts to.
    let input_path = input_path.as_path();
    let input = document.body.as_str();
    options.assets = document.assets;
    // Pages, documents, and notebooks open with their own title. A title page
    // would show it twice.
    if matches!(
        document.kind,
        SourceKind::Html | SourceKind::Docx | SourceKind::Notebook
    ) {
        options.title_page = Some(false);
    }

    if cli.check {
        return handle_check(cli, input, input_path, &options);
    }
    if cli.dump_typst {
        let output = cli.output.as_deref();
        return handle_dump_typst(input, input_path, output, &options, cli.quiet);
    }
    if cli.dump_html {
        return handle_dump_html(cli, input, input_path, &options.assets);
    }
    handle_render(cli, input, input_path, &options)
}
