# Formats

silkprint looks at what a file contains before it looks at its name. Text can be
in UTF-8, UTF-16, or an old encoding that the file declares.

Every format but PDF is turned into Markdown first. That is why a book, a
notebook, or a web page can be read, searched, and made into a PDF in the same
way. `r` in the reader shows that Markdown.

## Markdown

GitHub's Markdown, and more:

- tables, task lists, footnotes, strikethrough, and bare links
- alerts such as `> [!NOTE]`, with titles of your own
- LaTeX math between `$` or `$$`, and in ` ```math ` blocks
- Mermaid diagrams
- `==highlights==`, `H~2~O`, `x^2^`, `:emoji:`, `[[wiki links]]`, and description
  lists
- the HTML that people use in READMEs, including `<details>`, `<kbd>`, sized and
  centered images, and tables with cells that span others
- front matter in YAML

A diagram or formula with a mistake in it shows its source and says what is
wrong. The rest of the document is unaffected.

## PDF

The reader draws the actual pages and knows the text on them. `p` switches to
the text alone, with paragraphs, headings, lists, tables, and figures put back
together from where things are on the page. That works well for most papers,
reports, and books, and less well for forms and for tables without any lines.

- Scanned pages show as pictures. There is no text recognition.
- Protected files ask for their password.
- Forms can be read but not filled in.
- The text of Hebrew and Arabic files can have spaces in the wrong places.

## Web pages

`sp page.html`, or any `https://` address. You get the article without the
menus, banners, and scripts around it, and the whole page if there is no
article to be found. `sp https://github.com/owner/repo` shows the README, and
an address of a file on GitHub shows the file. `gh:owner/repo/path@branch` is
the short form.

Addresses inside your own network are refused, and so are redirects to them. A
page can't show files from your computer.

## EPUB

All chapters in reading order, with the cover, the pictures, and a table of
contents. Links between chapters work, and notes show when you point at them.
Books with copy protection can't be opened.

## Word

`.docx` files, with headings, numbering, lists, tables, footnotes, formulas,
links, and pictures. Page layout, comments, and tracked deletions are left out.
The older `.doc` format isn't supported.

## Jupyter notebooks

Text, code, and output, including plots, tables, and errors.

## CSV and TSV

A table, with columns of numbers aligned to the right. Whether commas,
semicolons, tabs, or pipes separate the columns is worked out from the file. The
same goes for ` ```csv ` blocks in Markdown.

## JSON, code, and logs

JSON is laid out and highlighted. Source code is highlighted in over 170
languages, recognized by name, by `#!` line, or by a look at the content. Color
codes in logs are taken out.

## Images

PNG, JPEG, GIF, WebP, SVG, AVIF, BMP, TIFF, and ICO.

## Large files

Nothing needs to be cut up first: 10,000 pages of PDF open at once, and a text
of 33,000 lines takes about 300 ms. A few limits keep a broken or hostile file
from taking your computer down with it:

| | |
|:--|:--|
| text through a pipe | the first 16 MB |
| other files through a pipe | 512 MB |
| from the web | 128 MB |
| one file inside an EPUB or Word file | 128 MB |
