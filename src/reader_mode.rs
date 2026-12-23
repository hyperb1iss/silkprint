use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use silkprint::cli::Cli;
use silkprint::render::input::read_document_input;
use silkprint::render::pages::PagedDocument;

use crate::cli_ui::display_warnings;
use crate::pdf_mode::{build_render_options, resolve_theme_source};
use crate::unlock::open_pages;

fn long_flag_explicit(name: &str) -> bool {
    let assignment = format!("{name}=");
    std::env::args().any(|arg| arg == name || arg.starts_with(&assignment))
}

fn env_string(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn env_u16(name: &str) -> Option<u16> {
    env_string(name).and_then(|value| value.parse().ok())
}

fn effective_reader_color(
    cli: &Cli,
    settings: &silkprint::render::terminal::config::ReaderSettings,
) -> String {
    if long_flag_explicit("--color") {
        return cli.color.clone();
    }
    env_string("SILKPRINT_COLOR")
        .or_else(|| settings.color().map(str::to_string))
        .unwrap_or_else(|| cli.color.clone())
}

fn effective_reader_width(
    cli: &Cli,
    settings: &silkprint::render::terminal::config::ReaderSettings,
) -> Option<u16> {
    cli.width
        .or_else(|| env_u16("SILKPRINT_WIDTH"))
        .or_else(|| settings.width())
}

fn effective_reader_glyphs(
    cli: &Cli,
    settings: &silkprint::render::terminal::config::ReaderSettings,
) -> Option<silkprint::GlyphTier> {
    cli.glyphs
        .as_deref()
        .and_then(silkprint::GlyphTier::parse)
        .or_else(|| {
            env_string("SILKPRINT_GLYPHS").and_then(|value| silkprint::GlyphTier::parse(&value))
        })
        .or_else(|| settings.glyphs().and_then(silkprint::GlyphTier::parse))
}

fn effective_reader_pager(
    settings: &silkprint::render::terminal::config::ReaderSettings,
) -> String {
    env_string("SILKPRINT_PAGER")
        .or_else(|| env_string("PAGER"))
        .or_else(|| settings.pager().map(str::to_string))
        .unwrap_or_else(|| "less -R".to_string())
}

/// Read whatever `input` names: a file, a directory, a URL, `-` for standard
/// input, or nothing at all.
pub(crate) fn run_reader(cli: &Cli, input: Option<PathBuf>) -> miette::Result<()> {
    let Some(input) = input else {
        return if stdin_has_document() {
            handle_read_stdin(cli, false)
        } else if io::stdout().is_terminal() && !cli.plain {
            handle_read_directory(cli, Path::new("."))
        } else {
            crate::require_input(None).map(drop)
        };
    };
    if input == Path::new("-") {
        return handle_read_stdin(cli, true);
    }
    if let Some((raw, remote)) = parse_remote_read_input(&input)? {
        return handle_read_remote(cli, &raw, &remote);
    }
    if input.is_dir() {
        return handle_read_directory(cli, &input);
    }
    handle_read(cli, &crate::require_input(Some(input))?)
}

/// Whether something was piped or redirected into us. A terminal doesn't
/// count, and neither does `/dev/null` or a descriptor a parent process merely
/// left open.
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

/// `asked` is whether the user named standard input, or we only noticed it.
fn handle_read_stdin(cli: &Cli, asked: bool) -> miette::Result<()> {
    // The interactive reader shows the text as it arrives. Anything else needs
    // all of it first, and so does text being typed: until that's done, the
    // keyboard belongs to it.
    let stream = is_interactive(cli) && !io::stdin().is_terminal();
    let mut body = Vec::new();
    if !stream {
        io::stdin().read_to_end(&mut body).map_err(|source| {
            silkprint::error::SilkprintError::InputRead {
                path: "standard input".to_string(),
                source,
            }
        })?;
        if body.is_empty() && !asked {
            return crate::require_input(None).map(drop);
        }
    }
    handle_read_source(
        cli,
        ReadSource {
            input: String::from_utf8_lossy(&body).into_owned(),
            base_dir: std::env::current_dir().ok(),
            stream_stdin: stream,
            ..ReadSource::default()
        },
    )
}

fn handle_read_directory(cli: &Cli, dir: &Path) -> miette::Result<()> {
    if !is_interactive(cli) {
        return Err(silkprint::error::SilkprintError::InputRead {
            path: dir.display().to_string(),
            source: io::Error::new(
                io::ErrorKind::IsADirectory,
                "browsing a directory needs an interactive terminal",
            ),
        }
        .into());
    }
    handle_read_source(
        cli,
        ReadSource {
            base_dir: Some(dir.to_path_buf()),
            browse: Some(dir.to_path_buf()),
            ..ReadSource::default()
        },
    )
}

fn is_interactive(cli: &Cli) -> bool {
    io::stdout().is_terminal() && !cli.plain
}

fn handle_read(cli: &Cli, input_path: &Path) -> miette::Result<()> {
    let (pages, password) = open_pages(input_path)?;
    if let Some(pages) = pages {
        return handle_read_pdf(cli, input_path, pages, password);
    }
    let document = read_document_input(input_path)?;
    let base_dir = silkprint::render::origin::local_base_dir(input_path);
    handle_read_source(
        cli,
        ReadSource {
            input: document.body,
            base_dir,
            watch_path: document.watch_path.clone(),
            origin: document
                .watch_path
                .map(silkprint::render::origin::DocumentOrigin::local),
            ..ReadSource::default()
        },
    )
}

fn handle_read_pdf(
    cli: &Cli,
    path: &Path,
    pages: PagedDocument,
    password: Option<String>,
) -> miette::Result<()> {
    // The interactive reader shows the pages themselves.
    let interactive = is_interactive(cli);
    let input = if interactive {
        String::new()
    } else {
        pages.reflow()?.markdown
    };
    handle_read_source(
        cli,
        ReadSource {
            input,
            pages: interactive.then_some(pages),
            password,
            base_dir: silkprint::render::origin::local_base_dir(path),
            watch_path: Some(path.to_path_buf()),
            origin: Some(silkprint::render::origin::DocumentOrigin::local(
                path.to_path_buf(),
            )),
            ..ReadSource::default()
        },
    )
}

fn handle_read_remote(
    cli: &Cli,
    raw: &str,
    input: &silkprint::render::remote::RemoteInput,
) -> miette::Result<()> {
    let remote = silkprint::render::remote::fetch_remote_document(input).map_err(|message| {
        silkprint::error::SilkprintError::RemoteFetch {
            url: raw.to_string(),
            message,
        }
    })?;
    handle_read_source(
        cli,
        ReadSource {
            input: remote.body,
            base_dir: None,
            watch_path: None,
            origin: Some(remote.origin),
            ..ReadSource::default()
        },
    )
}

#[derive(Default)]
struct ReadSource {
    input: String,
    pages: Option<PagedDocument>,
    password: Option<String>,
    base_dir: Option<PathBuf>,
    watch_path: Option<PathBuf>,
    origin: Option<silkprint::render::origin::DocumentOrigin>,
    stream_stdin: bool,
    browse: Option<PathBuf>,
}

fn handle_read_source(cli: &Cli, source: ReadSource) -> miette::Result<()> {
    if cli.check || cli.open || cli.dump_typst || cli.dump_html || cli.output.is_some() {
        return Err(silkprint::error::SilkprintError::ConflictingOptions {
            details:
                "--check, --open, --dump-typst, --dump-html, and --output do not apply when reading"
                    .to_string(),
        }
        .into());
    }
    if let Some(value) = cli.glyphs.as_deref()
        && silkprint::GlyphTier::parse(value).is_none()
    {
        return Err(silkprint::error::SilkprintError::ConflictingOptions {
            details: format!("unknown --glyphs '{value}' (expected nerdfont, unicode, or ascii)"),
        }
        .into());
    }

    let reader_settings = silkprint::render::terminal::config::load_settings();
    let glyph_tier = effective_reader_glyphs(cli, &reader_settings);
    let mut options = build_render_options(cli)?;
    if !options.theme_explicit {
        if let Some(theme) = env_string("SILKPRINT_THEME") {
            options.theme = resolve_theme_source(&theme);
            options.theme_explicit = true;
        } else if let Some(theme) = reader_settings.user_theme() {
            options.theme = resolve_theme_source(theme);
        } else if io::stdout().is_terminal()
            && let Some(tone) = silkprint::render::terminal::caps::detect_background_tone()
        {
            options.theme = silkprint::ThemeSource::BuiltIn(tone.silk_default_theme().to_string());
        } else if let Some(theme) = reader_settings.reader_theme() {
            options.theme = resolve_theme_source(theme);
        }
    }

    if is_interactive(cli) {
        let (theme, theme_name, _warnings) =
            silkprint::resolve_terminal_theme(&source.input, source.origin.as_ref(), &options)?;
        silkprint::run_terminal_tui(
            &source.input,
            theme,
            &theme_name,
            silkprint::TerminalTuiOptions {
                glyph_override: glyph_tier,
                images: !cli.no_images,
                pages: source.pages,
                password: source.password,
                base_dir: source.base_dir,
                origin: source.origin,
                watch_path: source.watch_path,
                font_dirs: options.font_dirs.clone(),
                settings: Some(reader_settings.clone()),
                stream_stdin: source.stream_stdin,
                browse: source.browse,
            },
        )
        .map_err(|e| silkprint::error::SilkprintError::RenderFailed {
            details: e.to_string(),
            hint: "the terminal reader could not start".to_string(),
        })?;
        return Ok(());
    }

    let terminal_options = silkprint::TerminalRenderOptions {
        color: silkprint::ColorChoice::parse(&effective_reader_color(cli, &reader_settings)),
        glyphs: glyph_tier,
        images: !cli.no_images,
        width: effective_reader_width(cli, &reader_settings),
    };

    let (output, warnings) = silkprint::render_to_terminal_with_origin(
        &source.input,
        source.origin.as_ref(),
        &options,
        &terminal_options,
    )?;

    emit_one_shot_output(cli, &reader_settings, &output);

    if !cli.quiet {
        display_warnings(&warnings);
    }
    Ok(())
}

fn emit_one_shot_output(
    cli: &Cli,
    settings: &silkprint::render::terminal::config::ReaderSettings,
    output: &str,
) {
    if should_page_output(
        output,
        io::stdout().is_terminal(),
        cli.no_pager,
        terminal_height(),
    ) && page_output(output, &effective_reader_pager(settings)).is_ok()
    {
        return;
    }

    print!("{output}");
    io::stdout().flush().ok();
}

fn should_page_output(
    output: &str,
    stdout_is_tty: bool,
    no_pager: bool,
    terminal_height: Option<u16>,
) -> bool {
    if !stdout_is_tty || no_pager {
        return false;
    }
    let Some(height) = terminal_height else {
        return false;
    };
    output.lines().count() > usize::from(height.max(1))
}

fn terminal_height() -> Option<u16> {
    ratatui::crossterm::terminal::size()
        .ok()
        .map(|(_width, height)| height)
}

fn page_output(output: &str, pager: &str) -> io::Result<()> {
    use std::process::{Command, Stdio};

    let mut parts = pager.split_whitespace();
    let Some(program) = parts.next() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty pager"));
    };
    let mut child = Command::new(program)
        .args(parts)
        .stdin(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(output.as_bytes());
    }
    let _ = child.wait();
    Ok(())
}

fn parse_remote_read_input(
    input: &Path,
) -> miette::Result<Option<(String, silkprint::render::remote::RemoteInput)>> {
    let raw = input.to_string_lossy().into_owned();
    silkprint::render::remote::parse_remote_input(&raw)
        .map(|remote| remote.map(|remote| (raw.clone(), remote)))
        .map_err(|message| {
            silkprint::error::SilkprintError::RemoteFetch { url: raw, message }.into()
        })
}

#[cfg(test)]
mod tests {
    use super::should_page_output;

    #[test]
    fn pages_only_tty_output_that_exceeds_height() {
        let output = "one\ntwo\nthree\n";

        assert!(should_page_output(output, true, false, Some(2)));
        assert!(!should_page_output(output, true, false, Some(3)));
        assert!(!should_page_output(output, false, false, Some(2)));
        assert!(!should_page_output(output, true, true, Some(2)));
        assert!(!should_page_output(output, true, false, None));
    }
}
