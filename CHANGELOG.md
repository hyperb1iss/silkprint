# Changelog

What changed for people who use silkprint. The format follows
[Keep a Changelog](https://keepachangelog.com/), and versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.2] - 2026-12-24

### Fixed

- On macOS, the reader works. It showed the first screen, then heard no keys
  and kept a processor core busy. The password prompt for PDFs had the same
  problem. To close a reader that hangs, use `killall silkprint`.
- On macOS, the reader shows pictures in terminals that can.
- On Linux, silkprint always ends with its window. Now and then it stayed behind
  and kept a processor core busy. It did the same after a very fast turn of the
  wheel, until the next key.
- On macOS, the reader opens without saved settings in terminals that don't tell
  their background color. It waited for a key first.
- A link to a page of a PDF leads there even if the PDF has just been made again.
- The list of files starts at the open one in folders behind a symlink, too.
- Over SSH, a link to a website is copied. It opened a browser on the other
  computer, where nobody saw it.
- The name of a picture that isn't drawn and the title of a note wrap like all
  other text.
- A pasted password for a PDF is entered at once. It took a tenth of a second
  for every character.

## [0.1.1] - 2026-12-24

### Added

- The reader shows pictures in tables, next to each other and with their
  captions, like the screenshots in many a README.

### Changed

- Tables in the reader have the same left and right edge as the text around
  them, and wrap to fit. Only a table with too many columns uses the whole
  width. Long names stay in one piece if there is room for them.
- For users of the library: the errors and warnings can get new variants, so a
  `match` on them needs a `_` arm. `render::typst::compile_to_pdf` takes a
  collector for warnings.

### Fixed

- PDFs of text in Hebrew, Arabic, Chinese, Japanese, Korean, and other scripts
  had empty boxes for letters. They now take what the included fonts lack from
  the fonts on your computer, and say so when no font has a letter. Hebrew and
  Arabic run from right to left, and code in them from left to right.
- Themes can use fonts that are installed on your computer, as the guide says.
  You hear about it when one is missing.
- `toc_depth` in the front matter works as the guide says. Only `toc-depth` did.
- PDFs of long source files are made in seconds: 10,000 lines took 13, and now
  take 2.
- Dark screenshots with round corners no longer get white specks in the reader.
- Short titles on web pages no longer go missing when they are buttons.
- Asking for a PDF of a PDF gets you a clear answer.
- The AUR package no longer brings an empty debug package.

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

[Unreleased]: https://github.com/hyperb1iss/silkprint/compare/v0.1.2...HEAD
[0.1.2]: https://github.com/hyperb1iss/silkprint/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/hyperb1iss/silkprint/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/hyperb1iss/silkprint/releases/tag/v0.1.0
