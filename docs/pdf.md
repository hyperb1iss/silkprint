# Making PDFs

Anything silkprint can read, it can set as a PDF. A PDF itself is the one
exception.

```bash
sp report.md -o report.pdf        # -o makes a PDF instead of opening the reader
silkprint pdf report.md           # the same, named after the document
silkprint pdf novel.epub --paper a5
silkprint report.md -o - | lpr    # straight to the printer
silkprint report.md --open        # and look at it
```

In the reader, `p` shows the pages first. They follow while you edit the file
and while you try on themes with `t`.

## Front matter

All of it is optional:

```yaml
---
title: The long way home
subtitle: A field report
author: Ada Example, Ben Example
date: 2026-12-23
theme: academic
paper: letter
lang: en-GB
toc: true
toc_depth: 2
---
```

| Field | |
|:--|:--|
| `title` `subtitle` `author` `date` | the title page, in themes that have one, and the PDF's own metadata |
| `theme` | a built-in theme, or a path to a theme file next to the document |
| `paper` | `a4`, `letter`, `a5`, or `legal` |
| `lang` | the language, for hyphenation and screen readers |
| `toc` `toc_depth` | a table of contents, and how many levels of headings are in it |

Options on the command line win over the front matter. Fields that silkprint
doesn't know get a warning and are otherwise left alone, so documents written
for other tools work too.

## Options

| | |
|:--|:--|
| `-t`, `--theme` | a theme by name, or a path to a `.toml` file |
| `-p`, `--paper` | the paper size |
| `-o`, `--output` | where to write it, `-` for standard output |
| `--toc` `--no-toc` | with or without a table of contents |
| `--no-title-page` | without the title page |
| `--font-dir` | a folder with more fonts |
| `--open` | open the PDF when it's done |
| `--check` | check the document and its theme without writing anything |
| `--validate-links` | look for broken links to files and websites, too |
| `--dump-typst` | the Typst source, to take it from there |
| `--dump-html` | HTML instead |

`--check` ends with an error if the document can't be made into a PDF, and with
`--validate-links` also if a link leads nowhere, so it can guard your
documentation in CI:

```bash
silkprint docs/guide.md --check --validate-links
```

## Math

Formulas are written in LaTeX, as on GitHub: $e^{i\pi} + 1 = 0$ between single
dollar signs, and a line of its own between double ones.

$$\oint_{\partial \Omega} \mathbf{E} \cdot d\mathbf{A} = \frac{Q}{\varepsilon_0} \tag{1}$$

Formulas in Typst's own syntax work as well. One that is neither shows its
source, with a warning.

## Printing

Dark themes look striking on a screen and empty your cartridge on paper. The
[theme list](themes.md) marks those that are safe to print: a light background,
strong contrast, and little ink. `silkprint --list-themes` shows it too.

## Fonts

Inter, Source Serif 4, and JetBrains Mono come with silkprint, along with color
emoji, so a document looks the same on every computer. Themes can ask for
others, installed on your computer or in a folder that you name with
`--font-dir`.

The included fonts cover Latin, Greek, and Cyrillic. Letters of other scripts,
such as Arabic, Hebrew, Chinese, Japanese, or Korean, come from the fonts on
your computer. silkprint says so when none of them has a letter. Text in Arabic
or Hebrew runs from right to left. Set `lang` to get Chinese characters the way
they are written in Japan (`ja`), Korea (`ko`), or Taiwan (`zh-TW`).

## As a library

```rust
use silkprint::{RenderOptions, ThemeSource, render};

let options = RenderOptions {
    theme: ThemeSource::BuiltIn("academic".into()),
    ..RenderOptions::default()
};
let (pdf, warnings) = render("# Hello", None, &options)?;
std::fs::write("hello.pdf", pdf.bytes)?;
```

With `default-features = false` you get this and nothing else, which also builds
for WebAssembly.
