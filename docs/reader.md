# The reader

`sp <anything>` opens the reader. This page is worth opening in it.

- [Moving around](#moving-around)
- [Finding things](#finding-things)
- [Reading PDFs](#reading-pdfs)
- [Links, files, and tabs](#links-files-and-tabs)
- [Making it yours](#making-it-yours)
- [Without the reader](#without-the-reader)
- [Terminals](#terminals)

## Moving around

| Key | |
|:--|:--|
| `j` `k`, arrows, wheel | scroll |
| `d` `u` | half a page |
| `Space`, `PgDn`, `PgUp` | a page |
| `gg` `G` | top, bottom |
| `]]` `[[` or `}` `{` | next, previous heading |
| `o` | show or hide the contents |
| `z` | fold or unfold the section you're reading |
| `Z` | the same for all of them |
| `Tab` | switch between the sidebar and the page |

`?` lists every key, and `:` finds a command by name. `Esc` backs out of
whatever is open, and never quits. `q` does.

The mouse works everywhere. Drag to select, double-click for a word,
triple-click for a paragraph; letting go copies. `c` copies a whole code block.

Each document opens where you left it.

## Finding things

| Key | |
|:--|:--|
| `/` | words in this document, then `n` and `N` for the next and previous |
| `@` | a heading, or a page by its number |
| `Ctrl-p` | a file |
| `S` | words in every document in this folder and below |
| `B` | a bookmark from your settings |

Lower case finds both, upper case finds upper case only. Files that git ignores
are left out.

## Reading PDFs

Pages are drawn in the colors of your theme, so a white paper is no flashlight
at midnight. Photos keep their colors. Press `i` for the page exactly as it was
made.

| Key | |
|:--|:--|
| `J` `K` | next, previous page |
| `+` `-` | larger, smaller |
| `i` | the PDF's own colors |
| `p` | the text alone, in paragraphs that fit your window |

Search, links, selecting, and the contents work as they do anywhere else. A PDF
without a table of contents gets one from its headings. If it needs a password,
the reader asks, and forgets it when you quit.

In a Markdown file, or anything else that isn't a PDF, `p` goes the other way:
it shows the pages that `-o` would write, and they follow as you edit.

## Links, files, and tabs

Click a link, or press `f` and the letter that appears next to it. Links to
headings, pages, and other documents open right here, and `b` and `F` go back
and forward. Links to websites open in your browser, unless you're already
reading a page from that site. Over SSH, the browser would open on the
other computer, so a click copies the link instead.

Point at a footnote, or at a reference in a PDF, to see what it says without
going there.

| Key | |
|:--|:--|
| `e` | files |
| `L` `H` | next, previous tab |
| `x` | close this tab |
| `E` | open the file in `$EDITOR` |
| `r` | the source |

`sp docs/` opens a folder on its README, with the files alongside. The next time
you open a folder, its tabs are back.

When a file changes on disk, the page follows. It keeps your place and marks
what changed.

A document can point only to files inside its own repository, or its own folder
if there is none. One that comes from the web can't point at your files at all.

## Making it yours

`t` tries on themes, `w` steps through column widths, and `+` and `-` do it one
step at a time. What you pick is remembered.

Everything else goes into `config.toml`, in `~/.config/silkprint` on Linux and
`~/Library/Application Support/tech.hyperbliss.silkprint` on macOS. All of it is
optional:

```toml
default_theme = "tokyo-night"
default_width = 90   # columns of output without the reader
measure = 100        # columns of text in the reader, 0 for the whole window
motion = false       # jump instead of gliding when you page
glyphs = "unicode"   # nerdfont, unicode, or ascii
color = "auto"       # auto, always, or never
pager = "less -R"

[bookmarks]
notes = "~/notes"
handbook = "~/work/handbook/README.md"

[keybindings]
half_down = "ctrl-d"
find_file = "ctrl-o"
top = "g g"
```

<details>
<summary>The names of all commands, for key bindings</summary>

| Group | Commands |
|:--|:--|
| move | `down` `up` `half_down` `half_up` `page_down` `page_up` `top` `bottom` `heading_next` `heading_prev` `next_page` `prev_page` |
| find | `search` `next_match` `prev_match` `find_heading` `find_file` `global_search` `bookmarks` `commands` |
| links | `follow` `back` `forward` |
| view | `outline` `browser` `focus` `theme` `width` `wider` `narrower` `pages` `original_colors` `fold` `fold_all` `source` |
| do | `copy_code` `edit` |
| tabs | `tab_next` `tab_prev` `tab_close` |
| app | `help` `quit` |

</details>

`SILKPRINT_THEME`, `SILKPRINT_WIDTH`, `SILKPRINT_GLYPHS`, `SILKPRINT_COLOR`, and
`SILKPRINT_PAGER` do the same for one shell. An option on the command line wins
over both.

## Without the reader

When its output goes somewhere else, silkprint writes the styled page and ends:

```bash
sp CHANGELOG.md | less -R
sp --plain README.md             # the same, right in the terminal
sp --plain --width 72 notes.md
```

Text that arrives through a pipe is shown as it comes, so you can read along:

```bash
some-slow-command | sp
```

## Terminals

| | |
|:--|:--|
| Kitty, Ghostty, WezTerm, iTerm2, and others with their graphics protocols | everything, with real type for headings |
| Terminals with Sixel | the same |
| Others | pictures in blocks of color, PDFs as text |

All of it works the same over SSH and inside tmux.

silkprint uses as many colors as the terminal has, and none if `NO_COLOR` is
set. Icons come from a [Nerd Font](https://www.nerdfonts.com); if you see empty
boxes instead, use `--glyphs unicode`. `--no-images` leaves pictures out.
