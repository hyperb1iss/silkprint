# SilkPrint: Agent Instructions

## What is this?

A Rust CLI that opens a document (Markdown, PDF, EPUB, HTML, DOCX, notebooks,
CSV, JSON, code, images) in one of two ways, in one of 40 themes:

- a **terminal reader**, for a bare `silkprint <file>`, `sp <file>`, or
  `silkprint read`: a TUI in a terminal, plain ANSI when piped
- a **PDF**, with `silkprint pdf` or any flag that means one (`-o`, `--check`,
  `--dump-typst`, `--open`)

```
bytes ─> source/ ─> Markdown + assets ─> comrak AST ─┬─> Typst markup ─> PDF
     │                                               └─> RenderedDoc ─> ANSI or TUI
     └─> pages/ (existing PDFs) ─> page images and text, or reflowed Markdown
```

Neither renderer knows about formats. Whatever isn't a PDF becomes Markdown
first, so a new format is one converter in `source/` and nothing else.

## Architecture

| Path | What it does |
|:--|:--|
| `src/lib.rs` | the public API: `render()`, `render_to_typst()`, `render_to_terminal()`, `run_terminal_tui()` |
| `src/cli.rs` `src/cli_ui.rs` | arguments, which of the two ways they mean (`pdf_signaled`), styled output |
| `src/main.rs` `src/pdf_mode.rs` `src/reader_mode.rs` | the entry point and the two modes |
| `src/completions.rs` | shell completions and the man page |
| `src/bin/sp.rs` | `sp`, a small launcher for the `silkprint` next to it |
| `src/error.rs` `src/warnings.rs` | `SilkprintError`, `SilkprintWarning` |
| `src/render/document.rs` | opens anything as `Document::Text` or `Document::Pages` |
| `src/render/source/` | tells formats apart by content (`detect.rs`), converts them to blocks, and writes those as Markdown (`markup.rs`) |
| `src/render/pages/` | reads PDFs with hayro: page images, text with positions, search, outline, reflow |
| `src/render/markdown.rs` `html.rs` `preamble.rs` | AST and theme to Typst markup |
| `src/render/latex.rs` `math.rs` | LaTeX to Typst math, for both renderers |
| `src/render/mermaid.rs` `mermaid/flowchart.rs` | diagrams; flowcharts are read here, since the library misreads some |
| `src/render/typefaces.rs` | which fonts a PDF gets, and which way its text runs |
| `src/render/anchors.rs` | what `#links` within a document can reach |
| `src/render/paths.rs` `remote.rs` | which files and addresses a document may point at |
| `src/render/terminal/` | the reader, behind the `terminal` feature |
| `src/theme/` | theme files, inheritance, color names, contrast |
| `src/fonts/` `fonts/` | the fonts inside the binary; `fonts/emoji` is a crate, because crates.io takes 10 MB at most |

## Documents are untrusted

Every file and page could have been made to do harm, and these rules are easy to
break without noticing:

- Text goes through `layout::sanitize` before it reaches the terminal, and
  through `error::printable` before it is in an error message. An escape sequence
  in a file name can rewrite the screen.
- Everything that Typst gets is escaped (`escape.rs`), and formulas pass
  `math.rs`, because `#` in one runs code that can read files.
- Links to files stop at the repository root (`paths.rs`), and a repository at or
  above home doesn't count. A document from the network never reaches local files.
- PDFs are read by worker threads with deadlines (`pages/worker.rs`), and other
  libraries that panic are caught (`panics.rs`).
- Two grammars send the syntax highlighter into an endless loop. Code goes through
  `tripwire.rs` before it is highlighted, for PDFs too.
- Nesting is limited wherever a parser or a renderer recurses.

## Terminal reader

One layout serves both outputs, so they can't drift apart:

1. `walk.rs` turns the AST into a `RenderedDoc` (`model.rs`): blocks and spans
   with semantic roles, no widths and no colors.
2. `compose.rs` lays that out at one width into a `LaidOut` (`lines.rs`): styled
   `Line`s with links, code ids, and figures attached. All spacing, wrapping, and
   decoration lives here. `palette.rs` derives the colors from the theme.
3. `ansi.rs` prints the lines. The TUI (`tui/`) draws them.

In the TUI:

- **Figures** are pictures over cells: images, Mermaid, math, and level 1 and 2
  titles (`titles.rs`). One takes the whole line, or several sit next to each
  other in the row of a table (`Line::beside`). `figures.rs` loads and encodes them on worker threads.
  Layout asks `FigureSizes` how many cells one needs and falls back to text until
  that's known. A title's size comes from font metrics, so it never moves the
  page, and its text stays in the lines for search and selection.
- **PDFs** scroll as sheets (`sheets.rs`): page images with links, search hits, and
  the selection drawn on top. `p` turns pages into text, and Markdown into pages.
- **Code colors** arrive from `colors.rs` after the page is up. Coloring must
  never change a block's text or height.
- **Every key** comes from the table in `actions.rs`, which also feeds the help
  sheet, the command palette, and the `[keybindings]` names.
- **Chrome** (sidebar, popups, status line) uses named styles built in
  `chrome.rs`. An unknown name fails a debug assertion.
- `tests.rs` drives the whole app through a `Reader` helper: press keys, then
  read the screen.

Rules worth knowing before changing any of it:

- Pictures go to terminals with kitty's protocol as PNG (`kitty.rs`). Raw pixels
  took half a second for a PDF page on a 4K screen, and compressed ones crash
  Ghostty.
- All blocks have the same left and right edge, tables included. Only a table
  with too many columns leaves it, for the full width and nothing in between.
- Drawing never waits. What takes time (pages, pictures, colors, files) happens on
  a worker, and the answer is dropped if the tab has moved on.
- The terminal is given back in order however the reader ends (`tty.rs`): `q`, a
  signal, a panic, or a closed window.
- For how it looks, trust a real terminal over the test backend. The backend
  can't show images or stray cells.

## Key Dependencies

- comrak 1.4: the Markdown parser. Extensions are enabled at runtime, not as
  cargo features
- typst 0.15: used directly through its `World` trait, without typst-as-lib
- hayro 0.10: reads and draws existing PDFs
- ratatui 0.30 with ratatui-image 12: the TUI
- syntect 5 with two-face: the same grammars in the reader and in PDFs
- thiserror and miette: errors, no anyhow
- serde_yaml_ng: front matter (serde_yml has a RUSTSEC advisory)
- rust-embed: the fonts

## Build & Test

```bash
just run docs/demo.md                    # read in the terminal
just run docs/demo.md -o /tmp/demo.pdf   # make a PDF
just test tables                         # tests with a name like that
just check                               # formatting and lints
just ci                                  # all that CI runs, website included
docs/gallery.sh                          # redraw the theme pictures
```

CI calls the same recipes where it can, so change a step in the `justfile` and
not in a workflow.

Snapshots are in `tests/snapshots`. After a change that is meant to be visible,
run `just snapshots` and read the diff.
`tests/terminal.rs` runs the real program in a pseudo-terminal. CI does that on
macOS too, where `/dev/tty` can't be waited on and crossterm reads keys in its own
way (`tty.rs`).

`--no-default-features` builds a library that only makes PDFs, and
`silkprint-wasm` depends on that: check it with
`cargo check -p silkprint-wasm --target wasm32-unknown-unknown`.

## Packages

`packaging/pack.sh` makes the archives, and leaves the completions, man page,
and licenses in `target/extras` for the `.deb` and `.rpm`, which are described in
`Cargo.toml`. `packaging/smoke.sh` uses an installed silkprint like a person
would. The "Packages" workflow runs both for every system and tries the packages
in containers. What gets installed must always have both `silkprint` and `sp`.

## Conventions

- Edition 2024, rust-version 1.94. CI lints with the newest stable
- `unsafe_code = "forbid"`, `unwrap_used = "deny"`, pedantic clippy
- A comment says what the code can't: a reason, a limit, a surprise
- Theme colors resolve through two levels of names in `[colors]`
- The tmTheme for code is served as a virtual file, `/__silkprint_theme.tmTheme`
- PDF metadata is set in Typst source with `#set document()`, not `PdfOptions`

## Theme System

40 built-in themes across 8 families. TOML format with 3-layer token hierarchy:
- Layer 1: Primitives (`[colors]` table: hex values, referenced by name)
- Layer 2: Semantic sections (`[text]`, `[headings]`, etc., with color names)
- Layer 3: Component sections (`[code_block]`, `[table]`, etc.)

PDFs default to `silkcircuit-dawn`. Without a choice, the reader takes `silk-light`
or `silk-dark` to match the terminal's background.

[`docs/themes.md`](docs/themes.md) is the guide for people who write themes. It
leaves out settings that exist but don't do anything in PDFs yet: columns, line
numbers, language labels and wrapping of code, the leader and entry color of the
table of contents, the font and first page of page numbers, and the style of
rules.

### Theme Schema (24 sections)

The built-in themes define all of these. A theme with `extends` only needs what
differs from its parent:

```
[meta]             name, version, variant (light/dark), description, print_safe, extends
[colors]           Primitive hex colors, referenced by name in semantic sections
[fonts]            heading, body, mono fonts + weights + fallbacks
[font_sizes]       body, small, code, h1-h6
[page]             background, margins, paper size, columns
[text]             color, line_height, paragraph_gap, justification, spacing_mode
[headings]         color, font, line_height, letter_spacing + per-level [headings.h1]-[headings.h6]
[code_block]       background, border, padding, line_height, language_label, wrap
[code_inline]      background, border_color, border_radius
[blockquote]       border, background, text_color, italic
[table]            header/row styling, stripe_background, cell_padding
[horizontal_rule]  color, width, thickness, style
[links]            color, underline
[images]           max_width, alignment, caption styling
[list]             bullet_color, indent, task checkbox colors
[footnotes]        separator, text_size, number/backref colors
[alerts]           note/tip/important/warning/caution colors, border_width, icons
[toc]              title, entry_color, leader_style, indent, max_depth
[page_numbers]     enabled, position, format, font, size, color
[title_page]       enabled, title/subtitle/author/date/separator styling
[emphasis]         strikethrough_color
[math]             color
[highlight]        fill, fill_opacity, text_color, border_radius
[description_list] term_font, term_weight, term_color, indent, spacing
[syntax]           background + 17 token types (text, keyword, string, number, function,
                   type, comment, constant, boolean, operator, property, tag, attribute,
                   variable, builtin, punctuation, escape) each with color, bold, italic
```

### Theme Registration

Themes are embedded at compile time in `src/theme/builtin.rs`:
- `const THEME_TOML: &str = include_str!("../../themes/family/name.toml");`
- `get_builtin_theme(name)` match arm returns the TOML
- `list_themes()` has metadata for `--list-themes` display

### Bundled Fonts

- **Inter**: sans-serif, for headings
- **Source Serif 4**: serif, for body text
- **JetBrains Mono**: monospace, for code
- **New Computer Modern Math** and **Noto Color Emoji** for formulas and emoji

Typst fakes nothing: a weight or an italic that isn't in `fonts/` silently comes
out upright or regular, so bundle the file.

Installed fonts (`fonts/installed.rs`) are only looked at when a theme names one,
or when a document has letters that no bundled font has. So a document with a
built-in theme comes out the same on every computer.

### Color Reference Resolution

Colors in semantic sections can reference `[colors]` keys by name:
- `color = "text_primary"` resolves to `[colors].text_primary`
- `color = "#ff0000"` is used as a literal hex value
- Two-level resolution: a color value can reference another color key

### Print Safety Rules

- Light themes with `print_safe = true` must have:
  - Background luminance > 0.85
  - Text contrast ratio > 7:1 against background
  - Reasonable ink coverage
- Dark themes are never print-safe

## File Layout

```
themes/
  _base-syntax-light.toml    # Fallback syntax colors for light themes
  _base-syntax-dark.toml     # Fallback syntax colors for dark themes
  signature/                  # silk-light, silk-dark, manuscript, monochrome
  silkcircuit/                # neon, vibrant, soft, glow, dawn
  greyscale/                  # warm, cool, high-contrast
  classic/                    # academic, typewriter, newspaper, parchment
  futuristic/                 # cyberpunk, terminal, hologram, synthwave, matrix
  nature/                     # forest, ocean, sunset, arctic, sakura
  artistic/                   # noir, candy, blueprint, witch
  developer/                  # nord, dracula, solarized-*, catppuccin-*, gruvbox-*, tokyo-night, rose-pine
```
