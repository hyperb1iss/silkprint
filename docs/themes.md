# Themes

Forty themes come with silkprint. A theme sets the colors, fonts, sizes, and
margins of a PDF, and the colors of everything in the reader, down to code,
diagrams, and formulas.

```bash
sp notes.md -t nord                 # in the reader
silkprint notes.md -o notes.pdf -t academic
silkprint --list-themes             # all of them, with their colors
```

In the reader, `t` opens a list of themes and shows each one on the page you are
reading while you move through it. `Enter` keeps the theme, also for next time.

The first of these that names a theme wins:

1. `--theme` on the command line
2. in the reader, `$SILKPRINT_THEME`
3. `theme:` in the front matter of the document
4. in the reader, `default_theme` in your `config.toml`, then the theme you
   picked last

Without any of them, the reader takes Silk Light or Silk Dark, whichever fits
your terminal. PDFs are set in SilkCircuit Dawn.

## Gallery

This is the first page of the [showcase](showcase.md) in all of them. The ones
with a ● are made for paper: a light page, strong contrast, and little ink.

### Signature

The house style.

![manuscript, monochrome, silk-dark, silk-light](img/themes/signature.webp)

| Theme | | Prints |
|:--|:--|:-:|
| `manuscript` | Warm cream paper, serif-heavy, old-world feel | ● |
| `monochrome` | Pure black on white, zero color, maximum ink efficiency | ● |
| `silk-dark` | Deep navy-black, refined elegance |  |
| `silk-light` | Clean, warm, professional, with an elegant serif | ● |

### SilkCircuit

Electric. `silkcircuit-dawn` is the default.

![silkcircuit-dawn, silkcircuit-glow, silkcircuit-neon, silkcircuit-soft, silkcircuit-vibrant](img/themes/silkcircuit.webp)

| Theme | | Prints |
|:--|:--|:-:|
| `silkcircuit-dawn` | Electric blue and magenta on warm cream | ● |
| `silkcircuit-glow` | Neon at 110%: the darkest backgrounds, the most contrast |  |
| `silkcircuit-neon` | Full neon: electric purple headings, neon cyan accents, coral constants |  |
| `silkcircuit-soft` | Neon at 70%: softer colors for long reading |  |
| `silkcircuit-vibrant` | Neon at 85%: saturated, a little easier on the eyes |  |

### Greyscale

No distractions.

![greyscale-cool, greyscale-warm, high-contrast](img/themes/greyscale.webp)

| Theme | | Prints |
|:--|:--|:-:|
| `greyscale-cool` | Blue-tinted cool greys, clinical and modern | ● |
| `greyscale-warm` | Warm grey tones with cream undertones, cozy and readable | ● |
| `high-contrast` | Extreme B&W, no mid-tones, maximum readability/accessibility | ● |

### Classic

Ink and paper.

![academic, newspaper, parchment, typewriter](img/themes/classic.webp)

| Theme | | Prints |
|:--|:--|:-:|
| `academic` | Traditional academic paper, conservative and authoritative | ● |
| `newspaper` | Dense editorial feel, bold headlines, ink that stains your fingers | ● |
| `parchment` | Aged warm paper, old-world scholarly, candlewax and leather | ● |
| `typewriter` | Raw mechanical feel, like typed on a real typewriter | ● |

### Nature

Quiet colors from outside.

![arctic, forest, ocean, sakura, sunset](img/themes/nature.webp)

| Theme | | Prints |
|:--|:--|:-:|
| `arctic` | Ice blue, silver, crystalline polar silence | ● |
| `forest` | Deep greens, bark browns, dappled light through old-growth canopy | ● |
| `ocean` | Navy depths, seafoam teal, living coral accents |  |
| `sakura` | Cherry blossom pink, matcha green, petals on a garden path | ● |
| `sunset` | Warm amber to pink, golden hour painting everything warm | ● |

### Artistic

With a point of view.

![blueprint, candy, noir, witch](img/themes/artistic.webp)

| Theme | | Prints |
|:--|:--|:-:|
| `blueprint` | Engineering blueprint, white lines on Prussian blue |  |
| `candy` | Sweet pastels, pop art energy, sugar-coated without the toothache |  |
| `noir` | Film noir, stark shadows, a single red light cutting through dark |  |
| `witch` | Mystical purples, potion green, candlelit grimoire pages |  |

### Futuristic

For the late hours.

![cyberpunk, hologram, matrix, synthwave, terminal](img/themes/futuristic.webp)

| Theme | | Prints |
|:--|:--|:-:|
| `cyberpunk` | Hot neon pink + cyan on deep dark, rain-soaked megacity |  |
| `hologram` | Clean blue/white sci-fi, floating projections in a sterile lab |  |
| `matrix` | Green cascade on pure void black, reality decoded |  |
| `synthwave` | Retro-future sunset, chrome sun melting into a grid horizon |  |
| `terminal` | Green phosphor on black, classic CRT, cursor blinking in the dark |  |

### Developer

The ones your editor has.

![catppuccin-latte, catppuccin-mocha, dracula, gruvbox-dark, gruvbox-light, nord, rose-pine, solarized-dark, solarized-light, tokyo-night](img/themes/developer.webp)

| Theme | | Prints |
|:--|:--|:-:|
| `catppuccin-latte` | Soothing pastels on a light base, for the daytime | ● |
| `catppuccin-mocha` | Soothing pastels on a dark base, cozy and gentle |  |
| `dracula` | Dark purple with pink, cyan, green, and orange |  |
| `gruvbox-dark` | Retro groove: warm earth tones and bright accents on dark |  |
| `gruvbox-light` | Retro groove: faded accents on creamy paper | ● |
| `nord` | Arctic blue-grey, calm and muted, with aurora accents |  |
| `rose-pine` | Soho vibes: muted rose, gold, and iris on dusky purple |  |
| `solarized-dark` | Ethan Schoonover's classic in deep teal |  |
| `solarized-light` | Ethan Schoonover's classic on warm, yellowed paper | ● |
| `tokyo-night` | Deep indigo with soft purple, blue, and green neon |  |

## Your own theme

A theme is a TOML file. Start from one that you like, and write down only what
should be different:

```toml
[meta]
name = "Harbor"
extends = "nord"

[colors]
nord0 = "#10202b"        # the page
nord8 = "#ffb86b"        # links, and what else stands out

[headings]
color = "nord8"

[headings.h2]
color = "#7fd1c7"

[page]
margin_left = "30mm"
```

```bash
silkprint notes.md -t harbor.toml -o notes.pdf
```

A document can bring its theme along, with `theme: harbor.toml` in its front
matter. The path starts at the document, and the file has to be in the same
project.

`silkprint notes.md --check -t harbor.toml` finds colors that have no name
and text that is hard to read on its background.

### Colors have names

Everything under `[colors]` is a name for a color, and all the other sections
use those names. Change `nord8` in the example and links, quotes, and diagrams
follow. A color like `"#7fd1c7"` works in place of a name everywhere.

The names are different in every theme. Those of
[Nord](../themes/developer/nord.toml) are at the top of its file, and so it is
for [the others](../themes).

### What there is to set

| Section | What it sets |
|:--|:--|
| `[page]` | background, margins |
| `[fonts]` `[font_sizes]` | fonts for headings, text, and code, and how large they are |
| `[text]` | color, line height, space between paragraphs, justification |
| `[headings]` `[headings.h1]` to `[headings.h6]` | color, weight, spacing, a line below |
| `[code_block]` `[code_inline]` | background, border, an accent on the left |
| `[syntax]` | the colors of code |
| `[table]` | header, borders, stripes |
| `[blockquote]` `[alerts]` `[highlight]` | background, accent, text |
| `[links]` `[emphasis]` `[list]` `[footnotes]` | colors and markers |
| `[images]` `[horizontal_rule]` `[math]` | width, line, color |
| `[description_list]` | the look of a term, and the indent of what it means |
| `[title_page]` `[toc]` `[page_numbers]` | whether there is one, and its look |

The built-in themes set all of it, so any of them shows the names of the keys.
[Silk Light](../themes/signature/silk-light.toml) has them in a good order.
A few of those keys don't do anything in PDFs yet: columns, line numbers and
language labels of code, the line below a table's header, indented first lines,
and the weights in `[fonts]`.

### Fonts

Inter, Source Serif 4, and JetBrains Mono are built in. Fonts that are installed
on your computer work by their name, and `--font-dir` adds a folder of them:

```toml
[fonts]
heading = "Fraunces"
body = "Literata"
```

silkprint says so when it can't find one, and takes the next one from
`heading_fallback`, `body_fallback`, or `mono_fallback`.
