use std::fmt::Write;

use crate::PaperSize;
use crate::RenderOptions;
use crate::render::escape::{escape_typst_content, escape_typst_string};
use crate::render::frontmatter::FrontMatter;
use crate::theme::ResolvedTheme;
use crate::theme::contrast::{mix, readable};

/// Generate the Typst preamble (set/show rules) from theme + front matter + options.
///
/// Produces `#set` and `#show` rules that configure page layout, typography,
/// headings, code blocks, links, tables, blockquotes, footnotes, and more.
/// The preamble is a standalone Typst fragment prepended to the emitted content.
#[allow(clippy::too_many_lines)]
pub fn generate(
    theme: &ResolvedTheme,
    front_matter: Option<&FrontMatter>,
    options: &RenderOptions,
) -> String {
    let mut out = String::with_capacity(4096);
    let t = &theme.tokens;

    // ─── Document Metadata ───────────────────────────────────────
    emit_document_metadata(&mut out, front_matter);

    // ─── Page Setup ──────────────────────────────────────────────
    let paper = options
        .paper
        .or_else(|| front_matter.and_then(|fm| fm.paper))
        .unwrap_or_default();
    emit_page_setup(&mut out, t, paper);

    // ─── Syntax Highlighting Theme ───────────────────────────────
    out.push_str("#set raw(theme: \"/__silkprint_theme.tmTheme\")\n\n");

    // ─── Text ────────────────────────────────────────────────────
    emit_text_setup(&mut out, t, front_matter);

    // ─── Math ────────────────────────────────────────────────────
    emit_math_rule(&mut out, t);

    // ─── Paragraph ───────────────────────────────────────────────
    emit_paragraph_setup(&mut out, t);

    // ─── Headings ────────────────────────────────────────────────
    emit_heading_rules(&mut out, t);

    // ─── Code Blocks ─────────────────────────────────────────────
    emit_code_block_rule(&mut out, t);

    // ─── Inline Code ─────────────────────────────────────────────
    emit_inline_code_rule(&mut out, t);

    // ─── Links ───────────────────────────────────────────────────
    emit_link_rule(&mut out, t);

    // ─── Lists ───────────────────────────────────────────────────
    emit_list_rules(&mut out, t);

    // ─── Images ─────────────────────────────────────────────────
    emit_image_rules(&mut out, t);

    // ─── Horizontal rules ────────────────────────────────────────
    emit_horizontal_rule(&mut out, t);

    // ─── Blockquotes ─────────────────────────────────────────────
    emit_blockquote_rule(&mut out, t);
    emit_alert_function(&mut out, t);

    // ─── Marked and struck text ──────────────────────────────────
    emit_mark_rules(&mut out, t);

    // ─── Tables ──────────────────────────────────────────────────
    emit_table_rules(&mut out, t);

    // ─── Footnotes ───────────────────────────────────────────────
    emit_footnote_rule(&mut out, t);

    // ─── Title Page ───────────────────────────────────────────────
    let show_title_page = options.title_page.unwrap_or(t.title_page.enabled);
    if show_title_page {
        emit_title_page(&mut out, front_matter, t);
    }

    // ─── Table of Contents ────────────────────────────────────────
    let show_toc = options
        .toc
        .or_else(|| front_matter.and_then(|fm| fm.toc))
        .unwrap_or(false);
    if show_toc {
        let theme_depth = if t.toc.max_depth > 0 {
            t.toc.max_depth
        } else {
            3
        };
        let depth = front_matter
            .and_then(|fm| fm.toc_depth)
            .unwrap_or(theme_depth);
        out.push_str("#show outline: set text(hyphenate: false)\n");
        out.push_str("#outline(\n");
        let _ = writeln!(out, "  depth: {depth},");
        out.push_str(")\n");
        out.push_str("#pagebreak()\n\n");
    }

    out
}

pub fn generate_math_snippet(theme: &ResolvedTheme, _options: &RenderOptions, bg: &str) -> String {
    let mut out = String::with_capacity(1024);
    let t = &theme.tokens;
    emit_text_setup(&mut out, t, None);
    emit_math_rule(&mut out, t);
    out.push_str("#set page(\n");
    out.push_str("  width: auto,\n");
    out.push_str("  height: auto,\n");
    out.push_str("  margin: 0pt,\n");
    if !bg.is_empty() {
        let _ = writeln!(out, "  fill: rgb(\"{bg}\"),");
    }
    out.push_str(")\n\n");
    out.push_str("#set par(justify: false, leading: 0em, spacing: 0pt)\n\n");
    out
}

// ═══════════════════════════════════════════════════════════════════
// Helper emitters — each writes a focused chunk of the preamble
// ═══════════════════════════════════════════════════════════════════

fn emit_document_metadata(out: &mut String, front_matter: Option<&FrontMatter>) {
    let Some(fm) = front_matter else { return };

    let has_title = fm.title.is_some();
    let has_author = fm.author.is_some();

    if !has_title && !has_author {
        return;
    }

    out.push_str("#set document(\n");
    if let Some(title) = &fm.title {
        let _ = writeln!(out, "  title: \"{}\",", escape_typst_string(title));
    }
    if let Some(author) = &fm.author {
        let _ = writeln!(out, "  author: (\"{}\",),", escape_typst_string(author));
    }
    out.push_str(")\n\n");
}

fn emit_page_setup(out: &mut String, t: &crate::theme::tokens::ThemeTokens, paper: PaperSize) {
    let paper = paper.as_typst_str();
    let margin_top = default_if_empty(&t.page.margin_top, "25mm");
    let margin_bottom = default_if_empty(&t.page.margin_bottom, "30mm");
    let margin_left = default_if_empty(&t.page.margin_left, "25mm");
    let margin_right = default_if_empty(&t.page.margin_right, "25mm");

    out.push_str("#set page(\n");
    let _ = writeln!(out, "  paper: \"{paper}\",");
    let _ = writeln!(
        out,
        "  margin: (top: {margin_top}, bottom: {margin_bottom}, left: {margin_left}, right: {margin_right}),"
    );

    if !t.page.background.is_empty() {
        let _ = writeln!(out, "  fill: rgb(\"{}\"),", t.page.background);
    }

    // Page numbering
    if t.page_numbers.enabled {
        let fmt = default_if_empty(&t.page_numbers.format, "1");
        let _ = writeln!(out, "  numbering: \"{}\",", escape_typst_string(fmt));

        let position = &t.page_numbers.position;
        let align = if position.contains("left") {
            "left + bottom"
        } else if position.contains("right") {
            "right + bottom"
        } else {
            "center + bottom"
        };
        let _ = writeln!(out, "  number-align: {align},");
    }

    out.push_str(")\n\n");
}

fn emit_text_setup(
    out: &mut String,
    t: &crate::theme::tokens::ThemeTokens,
    front_matter: Option<&FrontMatter>,
) {
    let body_font = default_if_empty(&t.fonts.body, "Source Serif 4");
    let body_size = default_if_empty(&t.font_sizes.body, "11pt");

    out.push_str("#set text(\n");

    // Font fallback chain
    let mut fonts = vec![body_font.to_string()];
    for fb in &t.fonts.body_fallback {
        if !fb.is_empty() {
            fonts.push(fb.clone());
        }
    }
    let font_list: String = fonts
        .iter()
        .map(|f| format!("\"{f}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(out, "  font: ({font_list}),");
    let _ = writeln!(out, "  size: {body_size},");

    if !t.text.color.is_empty() {
        let _ = writeln!(out, "  fill: rgb(\"{}\"),", t.text.color);
    }

    let lang = front_matter.and_then(|fm| fm.lang.as_ref());
    let code = lang.map_or("en", |lang| &lang.code);
    let _ = writeln!(out, "  lang: \"{}\",", escape_typst_string(code));
    if let Some(region) = lang.and_then(|lang| lang.region.as_deref()) {
        let _ = writeln!(out, "  region: \"{}\",", escape_typst_string(region));
    }
    out.push_str("  hyphenate: true,\n");
    out.push_str("  ligatures: true,\n");
    out.push_str(")\n\n");
}

fn emit_math_rule(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let math_color = default_if_empty(&t.math.color, &t.text.color);
    if math_color.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "#show math.equation: set text(fill: rgb(\"{math_color}\"))\n"
    );
}

/// Typst's leading for body text in em.
fn body_leading(t: &crate::theme::tokens::ThemeTokens) -> f64 {
    let line_height = if t.text.line_height > 0.0 {
        t.text.line_height
    } else {
        1.5
    };
    line_height - 1.0
}

/// The space between two paragraphs.
fn paragraph_gap(t: &crate::theme::tokens::ThemeTokens) -> &str {
    default_if_empty(&t.text.paragraph_gap, "0.85em")
}

fn emit_paragraph_setup(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    // Opt-in justify: only the explicit `"justify"` token turns it on. An
    // empty / unset value stays left-aligned, which is the only sane default
    // for technical documents full of inline code spans that can't break.
    let justify = t.text.justification == "justify";
    let leading = body_leading(t);

    out.push_str("#set par(\n");
    let _ = writeln!(out, "  justify: {justify},");
    let _ = writeln!(out, "  leading: {leading:.2}em,");

    if t.text.spacing_mode.as_str() == "indent" {
        let indent = default_if_empty(&t.text.first_line_indent, "1.5em");
        let _ = writeln!(out, "  first-line-indent: {indent},");
    } else {
        // "gap" mode (default)
        let spacing = paragraph_gap(t);
        let _ = writeln!(out, "  spacing: {spacing},");
    }

    out.push_str(")\n");
    // The items of a loose list are further apart than the paragraphs in one,
    // and so are boxes, tables, and quotes from what surrounds them. Code and
    // table cells are set in other sizes, hence the one of the body for those.
    let gap = paragraph_gap(t);
    let body_size = default_if_empty(&t.font_sizes.body, "11pt");
    let _ = writeln!(out, "#let silkprint-loose = {gap} + 0.35em");
    let _ = writeln!(
        out,
        "#let silkprint-gap = silkprint-loose.em * {body_size} + silkprint-loose.abs\n"
    );
}

/// Height of a capital letter in em, near enough for every bundled font.
const CAP_HEIGHT: f64 = 0.7;

struct HeadingLevel<'a> {
    level: u8,
    size: &'a str,
    tokens: &'a crate::theme::tokens::HeadingLevelTokens,
}

#[allow(clippy::too_many_lines)]
fn emit_heading_rules(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let mono_font = default_if_empty(&t.fonts.mono, "JetBrains Mono");
    let heading_font = default_if_empty(&t.fonts.heading, "Inter");
    let heading_color = default_if_empty(&t.headings.color, &t.text.color);

    let levels = [
        HeadingLevel {
            level: 1,
            size: default_if_empty(&t.font_sizes.h1, "26pt"),
            tokens: &t.headings.h1,
        },
        HeadingLevel {
            level: 2,
            size: default_if_empty(&t.font_sizes.h2, "21pt"),
            tokens: &t.headings.h2,
        },
        HeadingLevel {
            level: 3,
            size: default_if_empty(&t.font_sizes.h3, "17pt"),
            tokens: &t.headings.h3,
        },
        HeadingLevel {
            level: 4,
            size: default_if_empty(&t.font_sizes.h4, "14pt"),
            tokens: &t.headings.h4,
        },
        HeadingLevel {
            level: 5,
            size: default_if_empty(&t.font_sizes.h5, "12pt"),
            tokens: &t.headings.h5,
        },
        HeadingLevel {
            level: 6,
            size: default_if_empty(&t.font_sizes.h6, "11pt"),
            tokens: &t.headings.h6,
        },
    ];

    for hl in &levels {
        let weight = if hl.tokens.weight > 0 {
            hl.tokens.weight
        } else {
            match hl.level {
                1 => 700,
                4 | 5 => 500,
                _ => 600,
            }
        };
        let above = default_if_empty(
            &hl.tokens.above,
            match hl.level {
                1 => "36pt",
                2 => "28pt",
                3 => "22pt",
                _ => "18pt",
            },
        );
        let below = default_if_empty(
            &hl.tokens.below,
            match hl.level {
                1 => "12pt",
                2 => "8pt",
                3 => "6pt",
                _ => "4pt",
            },
        );

        let _ = writeln!(out, "#show heading.where(level: {}): it => {{", hl.level);

        // Page break before if requested
        if hl.tokens.page_break_before == Some(true) {
            out.push_str("  pagebreak(weak: true)\n");
        }

        let _ = writeln!(out, "  v({above})");
        let _ = writeln!(out, "  block(below: {below})[");

        // Per-level line_height override
        let level_lh = hl
            .tokens
            .line_height
            .unwrap_or(if t.headings.line_height > 0.0 {
                t.headings.line_height
            } else {
                match hl.level {
                    1 => 1.1,
                    2 => 1.15,
                    3 | 4 => 1.2,
                    _ => 1.25,
                }
            });
        // Typst's leading runs from a baseline to the top of the capitals on
        // the next line, not to the next baseline.
        let heading_leading = level_lh - CAP_HEIGHT;

        // Letter spacing
        let letter_spacing = hl
            .tokens
            .letter_spacing
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if !t.headings.letter_spacing.is_empty() {
                    &t.headings.letter_spacing
                } else if hl.level == 6 {
                    "0.05em"
                } else {
                    ""
                }
            });

        // Per-level color override (e.g. a magenta H1 over blue H2-H6).
        // Falls back to the shared heading color when empty.
        let level_color = if hl.tokens.color.is_empty() {
            heading_color
        } else {
            hl.tokens.color.as_str()
        };

        let mut text_args = format!(
            "font: \"{heading_font}\", size: {}, weight: {weight}, fill: rgb(\"{level_color}\"), hyphenate: false",
            hl.size
        );
        if !letter_spacing.is_empty() {
            let _ = write!(text_args, ", tracking: {letter_spacing}");
        }

        let _ = writeln!(out, "    #set text({text_args})");

        if heading_leading.abs() > f64::EPSILON {
            let _ = writeln!(out, "    #set par(leading: {heading_leading:.2}em)");
        }

        // Code in a title belongs to the title. Handing back anything but plain
        // text would let the rule for code in a paragraph draw its box.
        let _ = writeln!(
            out,
            "    #show raw.where(block: false): r => text(font: \"{mono_font}\", size: 1.1em, r.text)"
        );

        // H6 uppercase treatment
        if hl.tokens.uppercase == Some(true) {
            out.push_str("    #upper(it.body)\n");
        } else {
            out.push_str("    #it.body\n");
        }

        out.push_str("  ]\n");

        // Bottom border for headings (e.g., H1)
        if hl.tokens.border == Some(true) {
            let border_color = default_if_empty(&t.horizontal_rule.color, "#e2e2e8");
            let _ = writeln!(
                out,
                "  line(length: 100%, stroke: 0.5pt + rgb(\"{border_color}\"))"
            );
        }

        out.push_str("}\n\n");
    }
}

fn emit_code_block_rule(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let mono_font = default_if_empty(&t.fonts.mono, "JetBrains Mono");
    let code_size = default_if_empty(&t.font_sizes.code, "10pt");
    let bg = default_if_empty(&t.code_block.background, "#f4f4f8");
    let border_color = default_if_empty(&t.code_block.border_color, "#e2e2e8");
    let radius = default_if_empty(&t.code_block.border_radius, "6pt");
    let pad_x = default_if_empty(&t.code_block.padding_horizontal, "14pt");
    let pad_y = default_if_empty(&t.code_block.padding_vertical, "12pt");
    let code_lh = if t.code_block.line_height > 0.0 {
        t.code_block.line_height
    } else {
        1.45
    };
    let code_leading = code_lh - 1.0;

    let border = format!("0.5pt + rgb(\"{border_color}\")");
    let stroke = if t.code_block.left_accent {
        let accent = default_if_empty(&t.code_block.left_accent_color, &t.links.color);
        let accent = default_if_empty(accent, "#4a5dbd");
        format!("(left: 2.5pt + rgb(\"{accent}\"), rest: {border})")
    } else {
        border
    };

    out.push_str("#show raw.where(block: true): it => {\n");
    out.push_str("  block(\n");
    out.push_str("    spacing: silkprint-gap,\n");
    let _ = writeln!(out, "    fill: rgb(\"{bg}\"),");
    let _ = writeln!(out, "    stroke: {stroke},");
    let _ = writeln!(out, "    radius: {radius},");
    let _ = writeln!(out, "    inset: (x: {pad_x}, y: {pad_y}),");
    out.push_str("    width: 100%,\n");
    out.push_str("    breakable: true,\n");
    out.push_str("  )[\n");
    let _ = writeln!(
        out,
        "    #set text(font: \"{mono_font}\", size: {code_size}, ligatures: false, dir: ltr)"
    );
    let _ = writeln!(
        out,
        "    #set par(justify: false, leading: {code_leading:.2}em)"
    );
    // It has done its work once the code is highlighted.
    let invisible = u32::from(super::tripwire::INVISIBLE);
    let _ = writeln!(out, "    #show \"\\u{{{invisible:x}}}\": none");
    // Typst takes all lines for one paragraph, and for each letter of it goes
    // through a list of all its colored pieces. In portions, twice the code
    // takes twice as long, not four times.
    out.push_str("    #if it.lines.len() <= 100 { it } else {\n");
    out.push_str("      for part in it.lines.chunks(50) {\n");
    // An empty line at the end only counts with a break of its own.
    out.push_str("        let last = if part.last().text == \"\" { linebreak() }\n");
    let _ = writeln!(
        out,
        "        block(spacing: {code_leading:.2}em, part.join(linebreak()) + last)"
    );
    out.push_str("      }\n");
    out.push_str("    }\n");
    out.push_str("  ]\n");
    out.push_str("}\n\n");
}

fn emit_inline_code_rule(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let mono_font = default_if_empty(&t.fonts.mono, "JetBrains Mono");
    let code_size = default_if_empty(&t.font_sizes.code, "10pt");
    let bg = default_if_empty(&t.code_inline.background, "#f4f4f8");
    let border_color = default_if_empty(&t.code_inline.border_color, "#e2e2e8");
    let radius = default_if_empty(&t.code_inline.border_radius, "3pt");

    out.push_str("#let silkprint-code(it) = {\n");
    out.push_str("  box(\n");
    let _ = writeln!(out, "    fill: rgb(\"{bg}\"),");
    let _ = writeln!(out, "    stroke: 0.5pt + rgb(\"{border_color}\"),");
    let _ = writeln!(out, "    radius: {radius},");
    out.push_str("    inset: (x: 3pt, y: 1.5pt),\n");
    out.push_str("  )[\n");
    let _ = writeln!(
        out,
        "    #set text(font: \"{mono_font}\", size: {code_size}, ligatures: false, dir: ltr)"
    );
    out.push_str("    #it\n");
    out.push_str("  ]\n");
    out.push_str("}\n");
    out.push_str("#show raw.where(block: false): silkprint-code\n\n");
}

fn emit_link_rule(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let color = link_color(t);
    let _ = writeln!(
        out,
        "#show link: set text(fill: rgb(\"{color}\"), ligatures: false)"
    );
    if t.links.underline {
        out.push_str("#show link: underline\n");
    }
    out.push('\n');
}

fn link_color(t: &crate::theme::tokens::ThemeTokens) -> &str {
    default_if_empty(&t.links.color, "#4a5dbd")
}

/// Show rules for what has a color of its own, readable on `background` among
/// text in the color `text`.
fn colors_on(t: &crate::theme::tokens::ThemeTokens, background: &str, text: &str) -> String {
    let struck = default_if_empty(&t.emphasis.strikethrough_color, text);
    [
        ("link", link_color(t)),
        ("math.equation", default_if_empty(&t.math.color, text)),
        ("strike", struck),
    ]
    .map(|(element, color)| {
        let color = readable(color, background, text);
        format!("show {element}: set text(fill: rgb(\"{color}\"))")
    })
    .join("; ")
}

fn emit_list_rules(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let indent = default_if_empty(&t.list.indent, "20pt");
    let body_indent = "0.9em";
    // Items of a tight list are a little further apart than the lines within
    // one. Loose items are further apart than the paragraphs within one.
    let item_spacing = format!("{:.2}em", body_leading(t) + 0.15);
    let bullet_color = default_if_empty(&t.list.bullet_color, &t.text.color);
    let task_checked_color = default_if_empty(&t.list.task_checked_color, &t.text.color);
    let task_unchecked_color = default_if_empty(&t.list.task_unchecked_color, &t.text.color);
    let term_font_raw = default_if_empty(&t.description_list.term_font, &t.fonts.heading);
    let term_font = resolve_font_name(default_if_empty(term_font_raw, "Inter"), t);
    let term_weight = if t.description_list.term_weight > 0 {
        t.description_list.term_weight
    } else {
        600
    };
    let term_color = default_if_empty(&t.description_list.term_color, &t.text.color);
    let definition_indent = default_if_empty(&t.description_list.definition_indent, "20pt");
    let term_item_spacing = default_if_empty(&t.description_list.item_spacing, "0.6em");
    let term_spacing = default_if_empty(&t.description_list.term_spacing, "0.6em");

    // Inter has every marker. Left to itself, Typst takes the missing ones from
    // the emoji font, which has colors of its own. The low top edge keeps the
    // marker from making its line taller than one without.
    let _ = writeln!(
        out,
        "#let silkprint-marker(glyph) = text(font: \"Inter\", top-edge: 0.5em, fill: rgb(\"{bullet_color}\"), glyph)"
    );
    out.push_str("#set list(\n");
    let _ = writeln!(out, "  indent: {indent},");
    let _ = writeln!(out, "  body-indent: {body_indent},");
    let _ = writeln!(out, "  spacing: {item_spacing},");
    out.push_str(
        "  marker: depth => silkprint-marker(if depth == 0 { \"•\" } else if depth == 1 { \"◦\" } else { \"▪\" }),\n",
    );
    out.push_str(")\n");

    out.push_str("#set enum(\n");
    let _ = writeln!(out, "  indent: {indent},");
    let _ = writeln!(out, "  body-indent: {body_indent},");
    let _ = writeln!(out, "  spacing: {item_spacing},");
    out.push_str(")\n");

    let _ = writeln!(
        out,
        "#set terms(indent: {definition_indent}, hanging-indent: {definition_indent}, spacing: {term_item_spacing}, separator: h({term_spacing}, weak: true))"
    );
    out.push_str("#show terms: it => block(spacing: silkprint-gap, it)\n");
    let _ = writeln!(
        out,
        "#let silkprint-task-marker(checked) = {{ let color = if checked {{ rgb(\"{task_checked_color}\") }} else {{ rgb(\"{task_unchecked_color}\") }}; let glyph = if checked {{ \"☑\" }} else {{ \"☐\" }}; box(width: 1.5em, text(font: \"Source Serif 4\", size: 1.1em, top-edge: 0.6em, fill: color, glyph)) }}"
    );
    let _ = writeln!(
        out,
        "#let silkprint-term(body) = text(font: \"{}\", weight: {term_weight}, fill: rgb(\"{term_color}\"))[#body]",
        escape_typst_string(term_font)
    );
    out.push('\n');
}

/// Define `#silkprint-rule`, the theme's horizontal rule.
fn emit_horizontal_rule(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let color = default_if_empty(&t.horizontal_rule.color, "#e2e2e8");
    let width = default_if_empty(&t.horizontal_rule.width, "60%");
    let thickness = default_if_empty(&t.horizontal_rule.thickness, "0.5pt");
    let _ = writeln!(
        out,
        "#let silkprint-rule = block(width: 100%, above: 20pt, below: 20pt, align(center, line(length: {width}, stroke: {thickness} + rgb(\"{color}\"))))\n"
    );
}

fn emit_image_rules(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let alignment = default_if_empty(&t.images.alignment, "center");
    let caption_size_raw = default_if_empty(&t.images.caption_size, "10pt");
    // Convert CSS-like size names to Typst sizes (same as footnotes)
    let caption_size = match caption_size_raw {
        "small" | "smaller" => "9pt",
        "x-small" => "8pt",
        "large" | "larger" => "13pt",
        other => other,
    };
    let caption_color = default_if_empty(&t.images.caption_color, &t.text.color);
    let caption_font_raw = default_if_empty(&t.images.caption_font, &t.fonts.body);
    let caption_font = resolve_font_name(default_if_empty(caption_font_raw, "Source Serif 4"), t);
    let max_width = default_if_empty(&t.images.max_width, "100%");
    let border_radius = default_if_empty(&t.images.border_radius, "0pt");

    // Figure alignment
    let _ = writeln!(out, "#show figure: set align({alignment})");

    // Strip "Figure N:" prefix — markdown alt text is a caption, not an academic label
    out.push_str("#show figure.caption: it => it.body\n");

    // Figure caption styling
    let style = if t.images.caption_italic {
        "\"italic\""
    } else {
        "\"normal\""
    };
    let _ = writeln!(
        out,
        "#show figure.caption: set text(font: \"{caption_font}\", size: {caption_size}, style: {style}, fill: rgb(\"{caption_color}\"))"
    );

    // Caption position (above or below)
    let caption_position = default_if_empty(&t.images.caption_position, "bottom");
    if caption_position != "bottom" {
        let _ = writeln!(out, "#show figure: set figure(placement: none)");
        let _ = writeln!(out, "#show figure.caption: set align({alignment})");
    }

    // Image max width and optional border
    if t.images.border {
        let _ = writeln!(
            out,
            "#show figure.where(kind: image): it => block(clip: true, radius: {border_radius}, stroke: 0.5pt + rgb(\"#e2e2e8\"), width: {max_width})[#it]"
        );
    } else if max_width != "100%" {
        let _ = writeln!(
            out,
            "#show figure.where(kind: image): set block(width: {max_width})"
        );
    }

    out.push('\n');
}

fn emit_blockquote_rule(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let border_color = default_if_empty(&t.blockquote.border_color, "#4a5dbd");
    let border_width = default_if_empty(&t.blockquote.border_width, "2.5pt");
    let left_pad = default_if_empty(&t.blockquote.left_padding, "14pt");
    let page = default_if_empty(&t.page.background, "#ffffff");
    let fill = mix(
        page,
        &t.blockquote.background,
        t.blockquote.background_opacity,
    );
    let text_color = default_if_empty(&t.blockquote.text_color, "#555570");

    out.push_str("#show quote.where(block: true): it => {\n");
    out.push_str("  block(\n");
    out.push_str("    spacing: silkprint-gap,\n");
    let _ = writeln!(
        out,
        "    stroke: (left: {border_width} + rgb(\"{border_color}\")),"
    );
    if fill != page {
        let _ = writeln!(out, "    fill: rgb(\"{fill}\"),");
    }
    let _ = writeln!(out, "    inset: (left: {left_pad}, y: 8pt, right: 8pt),");
    out.push_str("    width: 100%,\n");
    out.push_str("  )[\n");
    let _ = writeln!(out, "    #set text(fill: rgb(\"{text_color}\"))");
    if t.blockquote.italic {
        out.push_str("    #emph(it.body)\n");
    } else {
        out.push_str("    #it.body\n");
    }
    out.push_str("  ]\n");
    out.push_str("}\n\n");
}

fn emit_mark_rules(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let page = default_if_empty(&t.page.background, "#ffffff");
    let text = default_if_empty(&t.text.color, "#1a1a2e");
    let color = default_if_empty(&t.highlight.fill, "#e5b800");
    let opacity = if t.highlight.fill.is_empty() {
        0.25
    } else {
        t.highlight.fill_opacity
    };
    let fill = mix(page, color, opacity);
    let ink = readable(default_if_empty(&t.highlight.text_color, text), &fill, text);
    let radius = default_if_empty(&t.highlight.border_radius, "2pt");
    let _ = writeln!(
        out,
        "#set highlight(fill: rgb(\"{fill}\"), radius: {radius}, extent: 1pt)"
    );
    let _ = writeln!(out, "#show highlight: set text(fill: rgb(\"{ink}\"))");
    let struck = &t.emphasis.strikethrough_color;
    if !struck.is_empty() {
        let struck = readable(struck, page, text);
        let _ = writeln!(out, "#show strike: set text(fill: rgb(\"{struck}\"))");
    }
    out.push('\n');
}

/// `#silkprint-alert("tip", none)[body]`, or with a title of its own.
fn emit_alert_function(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let a = &t.alerts;
    let page = default_if_empty(&t.page.background, "#ffffff");
    let text = default_if_empty(&t.text.color, "#1a1a2e");
    // A theme that says nothing about alerts still gets whole ones.
    let is_unset = a.border_width.is_empty();
    let border_width = default_if_empty(&a.border_width, "3pt");

    out.push_str("#let silkprint-alerts = (\n");
    for (kind, color, icon, label) in [
        ("note", &a.note_color, "\u{2139}\u{fe0f}", "Note"),
        ("tip", &a.tip_color, "\u{1f4a1}", "Tip"),
        ("important", &a.important_color, "\u{2757}", "Important"),
        ("warning", &a.warning_color, "\u{26a0}\u{fe0f}", "Warning"),
        ("caution", &a.caution_color, "\u{1f6d1}", "Caution"),
    ] {
        let color = default_if_empty(color, "#4a5dbd");
        let fill = mix(page, color, a.background_opacity);
        let ink = readable(color, &fill, text);
        let icon = if a.show_icon || is_unset { icon } else { "" };
        let label = if a.show_label || is_unset { label } else { "" };
        let _ = writeln!(
            out,
            "  {kind}: (rgb(\"{color}\"), rgb(\"{fill}\"), rgb(\"{ink}\"), [{icon}], [{label}]),"
        );
    }
    out.push_str(")\n");
    let _ = writeln!(
        out,
        "#let silkprint-alert(kind, title, body) = {{
  let (color, fill, ink, icon, label) = silkprint-alerts.at(kind)
  let title = if title == none {{ label }} else {{ title }}
  let title = (icon, title).filter(it => it != []).join([ ])
  block(
    spacing: silkprint-gap,
    fill: fill,
    stroke: (left: {border_width} + color),
    radius: (right: 4pt),
    inset: 12pt,
    width: 100%,
  )[
    // A title never stays behind at the end of a page.
    #if title != none {{ block(sticky: true, below: 0.65em, strong(text(fill: ink, title))) }}
    #body
  ]
}}
"
    );
}

fn emit_table_rules(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let cell_padding = default_if_empty(&t.table.cell_padding, "10pt");

    // Parse "Ypt Xpt" format → (x: X, y: Y), or single value → (x: val, y: val)
    let parts: Vec<&str> = cell_padding.split_whitespace().collect();
    let (x_pad, y_pad) = match parts.as_slice() {
        [y, x] => (*x, *y),
        [val] => (*val, *val),
        _ => ("10pt", "6pt"),
    };

    let row_border_color = default_if_empty(&t.table.row_border_color, "#e2e2e8");
    let row_border_width = default_if_empty(&t.table.row_border_width, "0.5pt");
    let stripe_bg = &t.table.stripe_background;

    out.push_str("#show table: it => block(spacing: silkprint-gap, it)\n");
    out.push_str("#set table(\n");

    // Row dividers + optional vertical lines
    if t.table.vertical_lines {
        let _ = writeln!(
            out,
            "  stroke: {row_border_width} + rgb(\"{row_border_color}\"),"
        );
    } else {
        let _ = writeln!(
            out,
            "  stroke: (x: none, y: {row_border_width} + rgb(\"{row_border_color}\")),"
        );
    }

    let _ = writeln!(out, "  inset: (x: {x_pad}, y: {y_pad}),");

    let stripe_from = |test: &str| match stripe_bg.as_str() {
        "" => String::new(),
        color => format!("if calc.{test}(y) {{ rgb(\"{color}\") }}"),
    };
    let _ = writeln!(out, "  fill: (_, y) => {{ {} }},", stripe_from("odd"));

    out.push_str(")\n");

    // Table font size override (smaller text for dense data)
    if !t.table.font_size.is_empty() {
        let table_size = &t.table.font_size;
        let _ = writeln!(out, "#show table: set text(size: {table_size})");
    }

    // A header is made for its own background: the text in it, and the row
    // around it.
    let header_bg = default_if_empty(&t.table.header_background, "#f4f4f8");
    let header_weight = if t.table.header_weight > 0 {
        t.table.header_weight
    } else {
        600
    };
    let header_font_raw = if !t.table.header_font.is_empty() {
        &t.table.header_font
    } else if !t.fonts.heading.is_empty() {
        &t.fonts.heading
    } else {
        "Inter"
    };
    // Resolve semantic font names: "heading" → fonts.heading, "body" → fonts.body
    let header_font = resolve_font_name(header_font_raw, t);
    let header_color = if t.table.header_text_color.is_empty() {
        default_if_empty(&t.headings.color, &t.text.color)
    } else {
        &t.table.header_text_color
    };
    // Colors and the box around code are made for the page. On a header in a
    // strong color, some of them would be unreadable.
    let colors = colors_on(t, header_bg, header_color);
    let mono_font = default_if_empty(&t.fonts.mono, "JetBrains Mono");
    let header_border_color = default_if_empty(&t.table.header_border_color, "#c8c8d4");
    let header_border_width = default_if_empty(&t.table.header_border_width, "1.5pt");
    let fill = match stripe_from("even").as_str() {
        "" => String::new(),
        stripe => format!(" else {stripe}"),
    };
    // Typst never splits a header, and loses the rows below one that doesn't
    // fit on a page. Tall ones become ordinary cells, which it does split. The
    // width is an even share, since no column gets less than that if it needs
    // more.
    let _ = writeln!(
        out,
        "#let silkprint-headed(header: (), repeats: true, ..rest) = {{\n  \
         set table(fill: (_, y) => if y == 0 {{ rgb(\"{header_bg}\") }}{fill})\n  \
         show table.cell.where(y: 0): set text(font: \"{header_font}\", weight: {header_weight}, fill: rgb(\"{header_color}\"))\n  \
         show table.cell.where(y: 0): set table.cell(stroke: (bottom: {header_border_width} + rgb(\"{header_border_color}\")))\n  \
         show table.cell.where(y: 0): it => {{\n    \
         show raw.where(block: false): r => text(font: \"{mono_font}\", size: 1.1em, r.text)\n    \
         {colors}\n    it\n  }}\n  \
         block(spacing: silkprint-gap, layout(page => {{\n    \
         let share = page.width / rest.named().columns\n    \
         let is-tall(cell) = {{\n      \
         let body = if cell.func() == table.cell {{ cell.body }} else {{ cell }}\n      \
         measure(width: share, body).height > page.height / 3\n    }}\n    \
         if header.len() == 0 or header.any(is-tall) {{\n      \
         table(..rest.named(), ..header, ..rest.pos())\n    \
         }} else {{\n      \
         table(..rest.named(), table.header(repeat: repeats, ..header), ..rest.pos())\n    }}\n  }}))\n}}"
    );

    out.push('\n');
}

fn emit_footnote_rule(out: &mut String, t: &crate::theme::tokens::ThemeTokens) {
    let sep_color = default_if_empty(&t.footnotes.separator_color, "#e2e2e8");
    let sep_width = default_if_empty(&t.footnotes.separator_width, "33%");
    let text_size_raw = default_if_empty(&t.footnotes.text_size, "9pt");
    // Convert CSS-like size names to Typst sizes
    let text_size = match text_size_raw {
        "small" | "smaller" => "9pt",
        "x-small" => "8pt",
        "large" | "larger" => "13pt",
        other => other,
    };
    let num_color = default_if_empty(&t.footnotes.number_color, "#4a5dbd");

    let _ = writeln!(
        out,
        "#set footnote.entry(separator: line(length: {sep_width}, stroke: 0.5pt + rgb(\"{sep_color}\")))"
    );
    out.push_str("#show footnote.entry: it => {\n");
    out.push_str("  let loc = it.note.location()\n");
    out.push_str("  let num = numbering(\"1\", ..counter(footnote).at(loc))\n");
    let _ = writeln!(out, "  set text(size: {text_size})");
    let _ = writeln!(
        out,
        "  [#text(fill: rgb(\"{num_color}\"))[#num] #it.note.body]"
    );
    out.push_str("}\n");
}

fn emit_title_page(
    out: &mut String,
    front_matter: Option<&FrontMatter>,
    t: &crate::theme::tokens::ThemeTokens,
) {
    let Some(fm) = front_matter else { return };
    let has_content = fm.title.is_some() || fm.subtitle.is_some() || fm.author.is_some();
    if !has_content {
        return;
    }

    let title_font_raw = default_if_empty(&t.title_page.title_font, &t.fonts.heading);
    let title_font = resolve_font_name(default_if_empty(title_font_raw, "Inter"), t);
    let title_size = default_if_empty(&t.title_page.title_size, "28pt");
    let title_color = default_if_empty(&t.title_page.title_color, &t.headings.color);
    let subtitle_color = default_if_empty(&t.title_page.subtitle_color, &t.text.color);
    let author_color = default_if_empty(&t.title_page.author_color, &t.text.color);
    let date_color = default_if_empty(&t.title_page.date_color, &t.text.color);
    let sep_color = default_if_empty(&t.title_page.separator_color, "#e2e2e8");

    out.push_str("#page[\n");
    out.push_str("  #set text(hyphenate: false)\n");
    out.push_str("  #v(1fr)\n");
    out.push_str("  #align(center)[\n");

    if let Some(title) = &fm.title {
        let _ = writeln!(
            out,
            "    #text(font: \"{title_font}\", size: {title_size}, weight: 700, fill: rgb(\"{title_color}\"))[{}]",
            escape_typst_content(title)
        );
    }
    if let Some(subtitle) = &fm.subtitle {
        out.push_str("    #v(8pt)\n");
        let _ = writeln!(
            out,
            "    #text(size: 16pt, fill: rgb(\"{subtitle_color}\"))[{}]",
            escape_typst_content(subtitle)
        );
    }

    out.push_str("    #v(16pt)\n");
    let _ = writeln!(
        out,
        "    #line(length: 40%, stroke: 0.5pt + rgb(\"{sep_color}\"))"
    );
    out.push_str("    #v(16pt)\n");

    if let Some(author) = &fm.author {
        let _ = writeln!(
            out,
            "    #text(size: 14pt, fill: rgb(\"{author_color}\"))[{}]",
            escape_typst_content(author)
        );
    }
    if let Some(date) = &fm.date {
        out.push_str("    #v(8pt)\n");
        let _ = writeln!(
            out,
            "    #text(size: 12pt, fill: rgb(\"{date_color}\"))[{}]",
            escape_typst_content(date)
        );
    }

    out.push_str("  ]\n");
    out.push_str("  #v(1fr)\n");
    out.push_str("]\n\n");
}

// ═══════════════════════════════════════════════════════════════════
// Utilities
// ═══════════════════════════════════════════════════════════════════

/// Return `value` if non-empty, otherwise `fallback`.
fn default_if_empty<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.is_empty() { fallback } else { value }
}

/// Resolve semantic font names like "heading", "body", "mono" to actual font names.
fn resolve_font_name<'a>(name: &'a str, t: &'a crate::theme::tokens::ThemeTokens) -> &'a str {
    match name {
        "heading" if !t.fonts.heading.is_empty() => &t.fonts.heading,
        "body" if !t.fonts.body.is_empty() => &t.fonts.body,
        "mono" if !t.fonts.mono.is_empty() => &t.fonts.mono,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ResolvedTheme;
    use crate::theme::tokens::ThemeTokens;

    fn test_theme() -> ResolvedTheme {
        ResolvedTheme {
            tokens: ThemeTokens::default(),
            tmtheme_xml: String::new(),
        }
    }

    #[test]
    fn generates_nonempty_preamble() {
        let theme = test_theme();
        let options = RenderOptions::default();
        let preamble = generate(&theme, None, &options);
        assert!(preamble.contains("#set page("));
        assert!(preamble.contains("#set text("));
        assert!(preamble.contains("#set par("));
        assert!(preamble.contains("#set raw(theme:"));
    }

    #[test]
    fn horizontal_rules_follow_the_theme() {
        let mut theme = test_theme();
        theme.tokens.horizontal_rule.color = "#ff00aa".to_string();
        theme.tokens.horizontal_rule.width = "42%".to_string();
        theme.tokens.horizontal_rule.thickness = "2pt".to_string();
        let preamble = generate(&theme, None, &RenderOptions::default());
        assert!(
            preamble.contains("line(length: 42%, stroke: 2pt + rgb(\"#ff00aa\"))"),
            "{preamble}"
        );
    }

    #[test]
    fn marked_and_struck_text_follow_the_theme() {
        let mut theme = test_theme();
        theme.tokens.page.background = "#000000".to_string();
        theme.tokens.text.color = "#ffffff".to_string();
        theme.tokens.highlight.fill = "#ffff00".to_string();
        theme.tokens.highlight.fill_opacity = 0.2;
        theme.tokens.highlight.text_color = "#444400".to_string();
        theme.tokens.emphasis.strikethrough_color = "#ff00aa".to_string();
        let preamble = generate(&theme, None, &RenderOptions::default());
        assert!(
            preamble.contains("#set highlight(fill: rgb(\"#333300\")"),
            "{preamble}"
        );
        // The color it asks for can't be read on its own fill.
        assert!(!preamble.contains("#444400"), "{preamble}");
        assert!(
            preamble.contains("#show strike: set text(fill: rgb(\"#ff00aa\"))"),
            "{preamble}"
        );
    }

    #[test]
    fn quotes_and_code_take_their_fill_and_edge_from_the_theme() {
        let mut theme = test_theme();
        theme.tokens.page.background = "#ffffff".to_string();
        theme.tokens.blockquote.background = "#ff0000".to_string();
        theme.tokens.code_block.left_accent_color = "#ff00aa".to_string();
        let plain = generate(&theme, None, &RenderOptions::default());
        assert!(!plain.contains("#ff00aa"), "{plain}");
        assert!(!plain.contains("fill: rgb(\"#ffcccc\")"), "{plain}");

        theme.tokens.blockquote.background_opacity = 0.2;
        theme.tokens.code_block.left_accent = true;
        let preamble = generate(&theme, None, &RenderOptions::default());
        assert!(
            preamble.contains("left: 2.5pt + rgb(\"#ff00aa\")"),
            "{preamble}"
        );
        assert!(preamble.contains("fill: rgb(\"#ffcccc\")"), "{preamble}");
    }

    #[test]
    fn list_spacing_follows_the_line_spacing() {
        let mut theme = test_theme();
        theme.tokens.text.line_height = 1.4;
        theme.tokens.text.paragraph_gap = "0.7em".to_string();
        let preamble = generate(&theme, None, &RenderOptions::default());
        assert!(preamble.contains("  leading: 0.40em,"), "{preamble}");
        assert_eq!(preamble.matches("  spacing: 0.55em,").count(), 2);
        assert!(
            preamble.contains("#let silkprint-loose = 0.7em + 0.35em"),
            "{preamble}"
        );
    }

    #[test]
    fn title_lines_are_a_line_height_apart() {
        let mut theme = test_theme();
        theme.tokens.headings.h1.line_height = Some(1.1);
        theme.tokens.headings.h2.line_height = Some(1.25);
        let preamble = generate(&theme, None, &RenderOptions::default());
        // The rest of each line is the height of its capitals.
        assert!(preamble.contains("#set par(leading: 0.40em)"), "{preamble}");
        assert!(preamble.contains("#set par(leading: 0.55em)"), "{preamble}");
    }

    #[test]
    fn includes_document_metadata_from_front_matter() {
        let theme = test_theme();
        let options = RenderOptions::default();
        let fm = FrontMatter {
            title: Some("Test Doc".to_string()),
            author: Some("Nova".to_string()),
            ..Default::default()
        };
        let preamble = generate(&theme, Some(&fm), &options);
        assert!(preamble.contains("#set document("));
        assert!(preamble.contains("\"Test Doc\""));
        assert!(preamble.contains("\"Nova\""));
    }

    #[test]
    fn alerts_have_the_colors_of_the_theme() {
        for info in crate::theme::builtin::list_themes() {
            let source = crate::ThemeSource::BuiltIn(info.name.to_string());
            let mut warnings = crate::warnings::WarningCollector::new();
            let theme = crate::theme::load_theme(&source, &mut warnings).expect("theme");
            let t = &theme.tokens;
            let mut out = String::new();
            super::emit_alert_function(&mut out, t);
            for color in [&t.alerts.tip_color, &t.alerts.caution_color] {
                let color = format!("(rgb(\"{color}\")");
                assert!(out.contains(&color), "{}: {color} in {out}", info.name);
            }
        }
    }

    #[test]
    fn colored_text_is_readable_wherever_it_is() {
        use crate::theme::contrast::contrast_ratio;
        for info in crate::theme::builtin::list_themes() {
            let source = crate::ThemeSource::BuiltIn(info.name.to_string());
            let mut warnings = crate::warnings::WarningCollector::new();
            let theme = crate::theme::load_theme(&source, &mut warnings).expect("theme");
            let t = &theme.tokens;
            let page = &t.page.background;
            for (background, text) in [
                (page, &t.text.color),
                (&t.table.header_background, &t.table.header_text_color),
            ] {
                if background.is_empty() || text.is_empty() {
                    continue;
                }
                let most = contrast_ratio(text, background).expect("colors");
                let rules = super::colors_on(t, background, text);
                let colors: Vec<&str> = rules.split('"').skip(1).step_by(2).collect();
                assert_eq!(colors.len(), 3, "{rules}");
                for color in colors {
                    let ratio = contrast_ratio(color, background).expect("a color");
                    assert!(
                        ratio >= most.min(4.5),
                        "{}: {color} on {background}",
                        info.name
                    );
                }
            }
        }
    }

    #[test]
    fn title_page_text_is_content_not_code() {
        let mut theme = test_theme();
        theme.tokens.title_page.enabled = true;
        let options = RenderOptions::default();
        let fm = FrontMatter {
            title: Some("C# and #1 [x".to_string()),
            ..Default::default()
        };
        let preamble = generate(&theme, Some(&fm), &options);
        assert!(preamble.contains("[C\\# and \\#1 \\[x]"));
    }

    #[test]
    fn omits_document_metadata_without_front_matter() {
        let theme = test_theme();
        let options = RenderOptions::default();
        let preamble = generate(&theme, None, &options);
        assert!(!preamble.contains("#set document("));
    }

    #[test]
    fn includes_heading_show_rules() {
        let theme = test_theme();
        let options = RenderOptions::default();
        let preamble = generate(&theme, None, &options);
        assert!(preamble.contains("heading.where(level: 1)"));
        assert!(preamble.contains("heading.where(level: 6)"));
    }
}
