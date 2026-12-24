<div align="center">

# 💎 silkprint

### Every document, beautifully, in your terminal.

Markdown, PDFs, books, web pages, Word files, notebooks, code.<br>
And when you need paper, the same document becomes a typeset PDF.

<br>

<a href="https://github.com/user-attachments/assets/7380e8a1-f4b4-4b06-9975-3a410c81d029"><img src="docs/img/reel.gif" width="880" alt="silkprint reading Markdown, a PDF, and an illustrated book, trying on themes, and writing a PDF"></a><br>
<sub><a href="https://github.com/user-attachments/assets/7380e8a1-f4b4-4b06-9975-3a410c81d029">Click for the whole film (one minute)</a></sub>

<br>

<a href="#-start">Start</a> &nbsp;·&nbsp;
<a href="#-what-it-reads">What it reads</a> &nbsp;·&nbsp;
<a href="#-the-reader">The reader</a> &nbsp;·&nbsp;
<a href="#-pdfs-from-anything">PDFs from anything</a> &nbsp;·&nbsp;
<a href="#-themes">Themes</a> &nbsp;·&nbsp;
<a href="#-guides">Guides</a>

</div>

---

## ⚡ Start

| | |
|:--|:--|
| **macOS, Linux** | `brew install hyperb1iss/tap/silkprint` |
| **Arch Linux** | `yay -S silkprint-bin` |
| **Debian, Fedora** | the `.deb` or `.rpm` from the [latest release](https://github.com/hyperb1iss/silkprint/releases/latest) |
| **Windows** | `irm https://raw.githubusercontent.com/hyperb1iss/silkprint/main/install.ps1 \| iex` |
| **With Rust** | `cargo install --locked silkprint` |
| **Without any of these** | `curl -fsSL https://raw.githubusercontent.com/hyperb1iss/silkprint/main/install.sh \| sh` |

```bash
sp README.md
```

Packages bring completions for your shell. `silkprint completions zsh` prints
them for everyone else (also for bash, fish, and PowerShell).

`sp` is `silkprint` with less typing. Give it anything:

```bash
sp paper.pdf                    # a PDF, page by page
sp novel.epub                   # a book, with its pictures
sp docs/                        # a folder: its README, with the files alongside
sp gh:ratatui/ratatui           # a README on GitHub
sp https://example.com          # the article on a web page
git diff | sp                   # whatever comes down a pipe
sp notes.md -o notes.pdf        # paper
```

## 📚 What it reads

|  |  |
|:--|:--|
| **Markdown** | GitHub's flavor with images, Mermaid diagrams, math, alerts, footnotes, and folding sections, set in real type |
| **PDF** | the actual pages, in the colors of your theme or their own, with search, links, a table of contents, and text you can select; or reflowed into plain text |
| **Web pages** | the article, without the page around it |
| **EPUB** | whole books, with covers, chapters, and illustrations |
| **Word** | `.docx` with its headings, lists, tables, footnotes, and pictures |
| **Jupyter** | notebooks, with their outputs and plots |
| **CSV and TSV** | as tables |
| **JSON and code** | highlighted, in over 170 languages |
| **Images** | PNG, JPEG, SVG, WebP, GIF, AVIF, and more |

silkprint goes by what a file contains, so a wrong extension or none at all is
fine. [More about each format](docs/formats.md)

## 📖 The reader

<table>
<tr>
<td width="50%"><img src="docs/img/reader/pdf.webp" alt="A PDF in the colors of the theme, with search hits marked"></td>
<td width="50%"><img src="docs/img/reader/book.webp" alt="A page of an illustrated EPUB with its color plate"></td>
</tr>
<tr>
<td align="center"><strong>PDFs</strong> in the colors of your theme</td>
<td align="center"><strong>Books</strong>, pictures and all</td>
</tr>
<tr>
<td width="50%"><img src="docs/img/reader/diagrams.webp" alt="A Mermaid diagram and typeset formulas"></td>
<td width="50%"><img src="docs/img/reader/themes.webp" alt="The theme picker, with the document changing behind it"></td>
</tr>
<tr>
<td align="center"><strong>Diagrams and math</strong>, drawn in place</td>
<td align="center"><strong>Themes</strong>, tried on live</td>
</tr>
</table>

- **It opens instantly.** A short file is on screen in about 50 ms, one of
  33,000 lines in about 300. Diagrams, code colors, and PDF pages are drawn in
  the background and never hold up a key.
- **Links go places.** Click them, or press `f` and a letter. They lead across
  files, headings, and pages, and `b` brings you back.
- **You can find anything:** words in this document with `/`, a heading or page
  with `@`, a file with `Ctrl-p`, words in every document here with `S`.
- **It keeps your place** in every document, and follows along when the file
  changes on disk.
- **It works in the terminal you have.** Kitty, Ghostty, WezTerm, and iTerm2
  draw everything, and so do terminals with Sixel. Without graphics, PDFs show
  as text and everything else still looks good, down to 16 colors or none.

Press `?` for every key, or `:` to look for a command by name. These get you far:

| | | | |
|:--|:--|:--|:--|
| `j` `k` `d` `u` `Space` | move | `/` `n` `N` | search, next, previous |
| `]]` `[[` | next, previous heading | `@` | go to a heading or page |
| `J` `K` | next, previous PDF page | `f` `b` | follow a link, go back |
| `o` `e` | contents, files | `t` | theme |
| `p` | see it as pages, or as text | `i` | a PDF's own colors |
| `z` | fold this section | `q` | quit |

[The whole guide to the reader](docs/reader.md), with settings and key bindings.

## 📄 PDFs from anything

Add `-o`, and what you were reading becomes a PDF: real typography, a table of
contents, links that work, and the same theme. Press `p` in the reader to see it
first; the preview follows while you write.

```bash
sp report.md -o report.pdf
silkprint pdf report.md --theme academic --paper letter
silkprint report.md --check --validate-links       # for CI
```

<table>
<tr>
<td width="25%"><img src="docs/img/paper/silkcircuit-dawn.webp" alt="A page in silkcircuit-dawn"></td>
<td width="25%"><img src="docs/img/paper/academic.webp" alt="The same page in academic"></td>
<td width="25%"><img src="docs/img/paper/sakura.webp" alt="The same page in sakura"></td>
<td width="25%"><img src="docs/img/paper/tokyo-night.webp" alt="The same page in tokyo-night"></td>
</tr>
<tr>
<td align="center">silkcircuit-dawn</td>
<td align="center">academic</td>
<td align="center">sakura</td>
<td align="center">tokyo-night</td>
</tr>
</table>

[Everything about making PDFs](docs/pdf.md): title pages, front matter, math,
and which themes are safe to print.

## 🎨 Themes

Forty of them, for the terminal and for paper alike. Press `t` and arrow through
them with your document right there, or make your own in a few lines.

<a href="docs/themes.md"><img src="docs/img/themes.webp" width="100%" alt="The same document in all 40 themes"></a>

[See them all, and how to write one](docs/themes.md)

## 🔮 Guides

- [The reader](docs/reader.md): keys, PDFs, files and tabs, settings, terminals
- [Formats](docs/formats.md): what to expect from each kind of document
- [Making PDFs](docs/pdf.md): front matter, options, printing
- [Themes](docs/themes.md): the gallery, and writing your own
- [The demo](docs/demo.md) and [the showcase](docs/showcase.md): open these with
  `sp` to see it all at once

## 🧪 Development

```bash
just setup                # once
just run docs/demo.md     # read the demo
just ci                   # everything that CI checks
```

[`CONTRIBUTING.md`](CONTRIBUTING.md) has the rest.

One parser and one theme feed both sides: comrak reads the Markdown, [Typst]
sets the PDFs, [ratatui] draws the reader, and [hayro] draws the pages of PDFs.
Other formats become Markdown first. All of it is Rust, in a single binary, with
the fonts inside. [`AGENTS.md`](AGENTS.md) has the map of the code.

Without the default features, silkprint is a library that makes PDFs.

[Typst]: https://typst.app
[ratatui]: https://ratatui.rs
[hayro]: https://github.com/LaurenzV/hayro

---

<div align="center">
  <sub>Built with obsession by <a href="https://hyperbliss.tech"><strong>Hyperbliss Technologies</strong></a>
  · Apache 2.0</sub>
</div>
