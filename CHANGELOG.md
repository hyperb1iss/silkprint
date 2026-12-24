# Changelog

What changed for people who use silkprint. The format follows
[Keep a Changelog](https://keepachangelog.com/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.0] - 2026-12-23

The first release. silkprint opens a document in your terminal, or makes a
typeset PDF of it.

### The reader

- `sp <anything>` opens Markdown, PDF, EPUB, web pages, Word files, Jupyter
  notebooks, CSV, JSON, code in over 170 languages, and images. It goes by what
  a file contains, not by its name.
- PDFs show their actual pages, in the colors of your theme or their own, with
  search, links, and text you can select. `p` turns them into plain text.
- Images, Mermaid diagrams, formulas, and large titles are drawn in terminals
  with Kitty, iTerm2, or Sixel graphics. Others get text.
- Search in a document, across a folder, or for headings, pages, and files.
  Tabs, bookmarks, folding, a contents sidebar, and links you can follow and
  come back from.
- It keeps your place, and follows along when a file changes.

### PDFs

- `sp notes.md -o notes.pdf` works for every format above, except for PDF
  itself. `p` previews the pages while you write.
- Front matter, title pages, tables of contents, math, diagrams, and links that
  work. `--check --validate-links` for CI.

### Themes

- Forty, for the terminal and for paper, and your own in a few lines of TOML.

### Install

- Homebrew, the AUR, `.deb` and `.rpm` packages, crates.io, and archives for
  Linux, macOS, and Windows. All of them bring `silkprint` and its short name
  `sp`, and all but crates.io bring completions for your shell.

### Security

- If you built silkprint from source before December 23, 2026, update it. Until
  then, a formula in a document made for the purpose could read files on your
  computer into the PDF. No release was affected.

[Unreleased]: https://github.com/hyperb1iss/silkprint/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/hyperb1iss/silkprint/releases/tag/v0.1.0
