//! Reads Jupyter notebooks: text, code, and what the code printed.

use serde_json::{Map, Value};

use super::html::{self, data_uri, decode_base64};
use super::markup::{Block, Inlines, to_markdown};
use super::{Assets, Converted, Malformed, Metadata, language, text};
use crate::render::frontmatter;

const FORMAT: &str = "a Jupyter notebook";

/// Picture types an output can hold, best first.
const PICTURES: &[(&str, &str, &str)] = &[
    ("image/svg+xml", "svg", "svg"),
    ("image/png", "png", "png"),
    ("image/jpeg", "jpeg", "jpg"),
    ("image/webp", "webp", "webp"),
    ("image/gif", "gif", "gif"),
];

pub fn convert(bytes: &[u8]) -> Result<Converted, Malformed> {
    let malformed = |message: String| Malformed {
        format: FORMAT,
        message,
    };
    let source = text::decode(bytes, None);
    let notebook: Value = serde_json::from_str(&source)
        .map_err(|err| malformed(format!("Its contents are damaged: {err}.")))?;
    // Before version 4, cells were grouped into worksheets.
    let cells: Vec<&Value> = match notebook.get("cells").and_then(Value::as_array) {
        Some(cells) => cells.iter().collect(),
        None => notebook
            .get("worksheets")
            .and_then(Value::as_array)
            .ok_or_else(|| malformed("It has no cells.".to_string()))?
            .iter()
            .filter_map(|sheet| sheet.get("cells")?.as_array())
            .flatten()
            .collect(),
    };

    let about = notebook.get("metadata");
    let mut reader = Reader {
        language: kernel_language(about),
        assets: Assets::default(),
        blocks: Vec::new(),
        metadata: Metadata {
            title: about
                .and_then(|about| about.get("title").or(about.get("name")))
                .and_then(Value::as_str)
                .map(str::to_string),
            ..Metadata::default()
        },
    };
    for (place, cell) in cells.into_iter().enumerate() {
        reader.cell(cell, place == 0);
    }
    let heading = reader.blocks.iter().find_map(|block| match block {
        Block::Raw(markdown) => first_heading(markdown),
        Block::Heading { level: 1, content } => Some(content.plain()),
        _ => None,
    });
    let mut metadata = reader.metadata;
    metadata.title = heading.or(metadata.title).filter(|title| !title.is_empty());
    Ok(Converted {
        body: to_markdown(&reader.blocks),
        metadata,
        assets: reader.assets,
    })
}

/// The language code cells are written in.
fn kernel_language(about: Option<&Value>) -> String {
    let name = |path: &[&str]| {
        path.iter()
            .try_fold(about?, |value, key| value.get(key))?
            .as_str()
    };
    [
        &["language_info", "name"][..],
        &["kernelspec", "language"],
        &["kernelspec", "name"],
    ]
    .iter()
    .find_map(|path| language::by_known_label(name(path)?))
    .unwrap_or_else(|| "python".to_string())
}

struct Reader {
    language: String,
    assets: Assets,
    blocks: Vec<Block>,
    metadata: Metadata,
}

impl Reader {
    fn cell(&mut self, cell: &Value, first: bool) {
        let source = string(cell.get("source").or(cell.get("input")));
        match cell.get("cell_type").and_then(Value::as_str) {
            Some("code") => {
                self.code(cell, &source);
                let outputs = cell.get("outputs").and_then(Value::as_array);
                self.outputs(outputs.map_or(&[], Vec::as_slice));
            }
            Some("heading") => {
                let level = cell.get("level").and_then(Value::as_u64).unwrap_or(1);
                self.blocks.push(Block::Heading {
                    level: u8::try_from(level.clamp(1, 6)).unwrap_or(1),
                    content: Inlines::text(source),
                });
            }
            Some("raw") => {
                // Quarto keeps a document's settings in the first cell.
                if first && let Ok((Some(settings), _)) = frontmatter::extract(&source) {
                    self.metadata.title = settings.title;
                    self.metadata.author = settings.author;
                    self.metadata.date = settings.date;
                    return;
                }
                self.plain(&source);
            }
            _ => {
                let markdown = self.markdown(&source, cell.get("attachments"));
                self.push_raw(markdown);
            }
        }
    }

    fn code(&mut self, cell: &Value, source: &str) {
        let source = source.trim_matches('\n');
        if source.trim().is_empty() {
            return;
        }
        // `%%bash` hands the whole cell to something else.
        let magic = source
            .strip_prefix("%%")
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(language::by_known_label);
        let own = cell
            .get("language")
            .and_then(Value::as_str)
            .and_then(language::by_known_label);
        self.blocks.push(Block::Code {
            lang: magic.or(own).unwrap_or_else(|| self.language.clone()),
            text: source.to_string(),
        });
    }

    /// Markdown as the author wrote it, with its embedded images taken out.
    fn markdown(&mut self, source: &str, attachments: Option<&Value>) -> String {
        let mut markdown = source.trim_matches('\n').to_string();
        for (name, bundle) in attachments.and_then(Value::as_object).into_iter().flatten() {
            let reference = format!("attachment:{name}");
            if !markdown.contains(&reference) {
                continue;
            }
            if let Some(url) = bundle.as_object().and_then(|bundle| self.picture(bundle)) {
                markdown = markdown.replace(&reference, &url);
            }
        }

        let mut out = String::with_capacity(markdown.len());
        let mut rest = markdown.as_str();
        while let Some(start) = rest.find("data:image/") {
            out.push_str(&rest[..start]);
            rest = &rest[start..];
            let end = rest
                .find(|ch: char| ch.is_whitespace() || matches!(ch, ')' | '"' | '\'' | '>'))
                .unwrap_or(rest.len());
            match data_uri(&rest[..end]) {
                Some((name, bytes)) => out.push_str(&self.assets.insert(&name, bytes)),
                None => out.push_str(&rest[..end]),
            }
            rest = &rest[end..];
        }
        out.push_str(rest);
        out
    }

    /// Add Markdown without letting it reach into the cells after it.
    fn push_raw(&mut self, mut markdown: String) {
        if markdown.trim().is_empty() {
            return;
        }
        if let Some(fence) = open_fence(&markdown) {
            markdown.push('\n');
            markdown.push_str(&fence);
        }
        // At the top of the document this would start front matter.
        if self.blocks.is_empty() && markdown.starts_with("---") {
            markdown.replace_range(..3, "***");
        }
        self.blocks.push(Block::Raw(markdown));
    }

    fn plain(&mut self, text: &str) {
        let text = text::strip_ansi(text);
        let text = text.trim_matches('\n').trim_end();
        if text.is_empty() {
            return;
        }
        self.blocks.push(Block::Code {
            lang: String::new(),
            text: text.to_string(),
        });
    }

    // ─── Outputs ─────────────────────────────────────────────────

    fn outputs(&mut self, outputs: &[Value]) {
        let is_stream =
            |output: &Value| output.get("output_type").and_then(Value::as_str) == Some("stream");
        // A loop that prints can leave its text in many pieces.
        for group in outputs.chunk_by(|a, b| is_stream(a) && is_stream(b)) {
            match group {
                [first, ..] if is_stream(first) => {
                    let text: String = group
                        .iter()
                        .map(|output| string(output.get("text")))
                        .collect();
                    self.plain(&text);
                }
                _ => group.iter().for_each(|output| self.output(output)),
            }
        }
    }

    fn output(&mut self, output: &Value) {
        match output.get("output_type").and_then(Value::as_str) {
            Some("error" | "pyerr") => {
                let trace = output
                    .get("traceback")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                if trace.trim().is_empty() {
                    let name = string(output.get("ename"));
                    let value = string(output.get("evalue"));
                    self.plain(&format!("{name}: {value}"));
                } else {
                    self.plain(&trace);
                }
            }
            _ => {
                // Before version 4, the data sat next to the type.
                if let Some(data) = output.get("data").unwrap_or(output).as_object() {
                    self.display(data);
                }
            }
        }
    }

    /// Show the best of the versions a result comes in.
    fn display(&mut self, data: &Map<String, Value>) {
        let find = |mime: &str, old: &str| {
            let text = string(data.get(mime).or_else(|| data.get(old)));
            (!text.trim().is_empty()).then_some(text)
        };
        if let Some(tex) = find("text/latex", "latex").as_deref().and_then(formula) {
            self.blocks.push(Block::Math(tex.to_string()));
            return;
        }
        if let Some(src) = self.picture(data) {
            let alt = String::new();
            self.blocks.push(Block::Image { alt, src });
            return;
        }
        if let Some(markdown) = find("text/markdown", "markdown") {
            let markdown = self.markdown(&markdown, None);
            self.push_raw(markdown);
            return;
        }
        let plain = find("text/plain", "text");
        if let Some(source) = find("text/html", "html") {
            let blocks = html::fragment(&source, &mut self.assets);
            if !blocks.is_empty() {
                self.blocks.extend(blocks);
                return;
            }
            // Charts drawn by a script leave nothing to read.
            let is_name =
                |text: &String| text.trim().starts_with('<') && text.trim().ends_with('>');
            if plain.as_ref().is_none_or(is_name) {
                let mut note = Inlines::text("[Interactive output]");
                for run in &mut note.0 {
                    run.style.italic = true;
                }
                self.blocks.push(Block::Paragraph(note));
                return;
            }
        }
        if let Some(value) = data.get("application/json") {
            let json = text::json(value.to_string().as_bytes());
            self.blocks.push(Block::Raw(json.trim_end().to_string()));
            return;
        }
        if let Some(plain) = plain {
            self.plain(&plain);
        }
    }

    fn picture(&mut self, data: &Map<String, Value>) -> Option<String> {
        PICTURES.iter().find_map(|(mime, old, extension)| {
            let content = string(data.get(*mime).or_else(|| data.get(*old)));
            if content.trim().is_empty() {
                return None;
            }
            // SVG is text, though some libraries encode it like the others.
            let bytes = if *extension == "svg" && content.contains('<') {
                content.into_bytes()
            } else {
                decode_base64(&content)?
            };
            Some(self.assets.insert(&format!("output.{extension}"), bytes))
        })
    }
}

/// Text that is either one string or a list of lines.
fn string(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(lines)) => lines.iter().filter_map(Value::as_str).collect(),
        _ => String::new(),
    }
}

/// The formula in a LaTeX result, unless it is a table or other text.
fn formula(source: &str) -> Option<&str> {
    let source = source.trim();
    for (open, close) in [("$$", "$$"), ("$", "$"), ("\\[", "\\]"), ("\\(", "\\)")] {
        if let Some(inner) = source
            .strip_prefix(open)
            .and_then(|rest| rest.strip_suffix(close))
        {
            return (!inner.contains('$')).then_some(inner.trim());
        }
    }
    let environment = source.strip_prefix("\\begin{")?.split('}').next()?;
    let is_math = matches!(
        environment.trim_end_matches('*'),
        "equation" | "align" | "gather" | "multline" | "eqnarray"
    );
    is_math.then_some(source)
}

/// The fence that would close a code block left open.
fn open_fence(markdown: &str) -> Option<String> {
    let mut open: Option<(char, usize)> = None;
    for line in markdown.lines() {
        let line = line.trim_start();
        let Some(mark) = line.chars().next().filter(|mark| matches!(mark, '`' | '~')) else {
            continue;
        };
        let length = line.chars().take_while(|ch| *ch == mark).count();
        let rest = line[length..].trim();
        match open {
            Some((opened, needed)) => {
                if mark == opened && length >= needed && rest.is_empty() {
                    open = None;
                }
            }
            None if length >= 3 && !(mark == '`' && rest.contains('`')) => {
                open = Some((mark, length));
            }
            None => {}
        }
    }
    open.map(|(mark, length)| mark.to_string().repeat(length))
}

fn first_heading(markdown: &str) -> Option<String> {
    let mut fenced = false;
    for line in markdown.lines() {
        if line.starts_with("```") {
            fenced = !fenced;
        } else if let Some(title) = line.strip_prefix("# ").filter(|_| !fenced) {
            let title: String = title
                .trim()
                .trim_end_matches('#')
                .chars()
                .filter(|ch| !matches!(ch, '*' | '`'))
                .collect();
            return Some(title.trim().to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::*;

    const PIXEL: &str = "aGVsbG8=";

    fn notebook(cells: &Value) -> Converted {
        let notebook = json!({
            "nbformat": 4,
            "metadata": {"language_info": {"name": "python"}},
            "cells": cells,
        });
        convert(notebook.to_string().as_bytes()).expect("convert")
    }

    fn output(output: &Value) -> String {
        notebook(&json!([{"cell_type": "code", "source": "", "outputs": [output]}])).body
    }

    #[test]
    fn cells_become_text_and_code() {
        let converted = notebook(&json!([
            {"cell_type": "markdown", "source": ["# A *title*\n", "\n", "Some $x^2$."]},
            {"cell_type": "code", "source": ["x = 1\n", "x"], "outputs": [
                {"output_type": "stream", "name": "stdout", "text": ["10%\r100%\n", "\u{1b}[31mred\u{1b}[0m\n"]},
                {"output_type": "execute_result", "data": {"text/plain": ["1"]}},
            ]},
            {"cell_type": "code", "source": "%%bash\nls", "outputs": []},
            {"cell_type": "code", "source": " \n", "outputs": []},
        ]));

        assert_eq!(
            converted.body,
            "# A *title*\n\nSome $x^2$.\n\n```python\nx = 1\nx\n```\n\n```\n100%\nred\n```\n\n```\n1\n```\n\n```bash\n%%bash\nls\n```\n"
        );
        assert_eq!(converted.metadata.title.as_deref(), Some("A title"));
    }

    #[test]
    fn the_best_version_of_a_result_is_shown() {
        for (data, expected) in [
            (
                json!({"text/plain": "<Figure>", "image/png": PIXEL}),
                "![](asset:output.png)\n",
            ),
            (
                json!({"text/plain": "x", "image/svg+xml": ["<svg>", "</svg>"]}),
                "![](asset:output.svg)\n",
            ),
            (
                json!({"text/plain": "x", "text/latex": "$\\displaystyle x$"}),
                "$$\n\\displaystyle x\n$$\n",
            ),
            (
                json!({"text/plain": "a b", "text/latex": "\\begin{tabular}{l}a\\end{tabular}"}),
                "```\na b\n```\n",
            ),
            (
                json!({"text/plain": "x", "text/markdown": "**bold**"}),
                "**bold**\n",
            ),
            (
                json!({"text/plain": "   a\n0  1", "text/html": "<table><tr><th></th><th>a</th></tr><tr><th>0</th><td>1</td></tr></table>"}),
                "|  | a |\n| --- | --- |\n| **0** | 1 |\n",
            ),
            (
                json!({"text/plain": "<IPython.core.display.HTML object>", "text/html": "<script>draw()</script>"}),
                "_\\[Interactive output\\]_\n",
            ),
            (
                json!({"text/plain": "Chart(3)", "text/html": "<script>draw()</script>"}),
                "```\nChart(3)\n```\n",
            ),
            (
                json!({"image/png": "%%%", "text/plain": "x"}),
                "```\nx\n```\n",
            ),
        ] {
            assert_eq!(
                output(&json!({"output_type": "display_data", "data": data})),
                expected
            );
        }
    }

    #[test]
    fn printed_pieces_are_joined() {
        let piece = |text: &str| json!({"output_type": "stream", "name": "stdout", "text": text});
        let converted = notebook(&json!([{
            "cell_type": "code",
            "source": "",
            "outputs": [piece("a"), piece("b\n"), piece("c")],
        }]));

        assert_eq!(converted.body, "```\nab\nc\n```\n");
    }

    #[test]
    fn errors_lose_their_colors() {
        assert_eq!(
            output(&json!({"output_type": "error", "ename": "E", "evalue": "v",
                "traceback": ["\u{1b}[0;31mE\u{1b}[0m: v", "line 1"]})),
            "```\nE: v\nline 1\n```\n"
        );
        assert_eq!(
            output(&json!({"output_type": "error", "ename": "E", "evalue": "v", "traceback": []})),
            "```\nE: v\n```\n"
        );
    }

    #[test]
    fn embedded_images_become_assets() {
        let converted = notebook(&json!([{
            "cell_type": "markdown",
            "source": format!("![a](attachment:a b.png) ![b](data:image/png;base64,{PIXEL}) ![c](attachment:gone.png)"),
            "attachments": {"a b.png": {"image/png": PIXEL}},
        }]));

        assert_eq!(
            converted.body,
            "![a](asset:output.png) ![b](asset:image.png) ![c](attachment:gone.png)\n"
        );
        assert_eq!(converted.assets.len(), 2);
    }

    #[test]
    fn a_cell_cannot_swallow_the_next() {
        let converted = notebook(&json!([
            {"cell_type": "markdown", "source": "---\n````md\n```\nopen"},
            {"cell_type": "markdown", "source": "next"},
        ]));

        assert_eq!(converted.body, "***\n````md\n```\nopen\n````\n\nnext\n");
    }

    #[test]
    fn older_notebooks_are_read() {
        let old = json!({"nbformat": 3, "metadata": {"name": "Old"}, "worksheets": [{"cells": [
            {"cell_type": "heading", "level": 2, "source": "Part"},
            {"cell_type": "code", "language": "r", "input": "x", "outputs": [
                {"output_type": "pyout", "text": "1"},
                {"output_type": "display_data", "png": PIXEL},
            ]},
        ]}]});

        let converted = convert(old.to_string().as_bytes()).expect("convert");

        assert_eq!(
            converted.body,
            "## Part\n\n```r\nx\n```\n\n```\n1\n```\n\n![](asset:output.png)\n"
        );
        assert_eq!(converted.metadata.title.as_deref(), Some("Old"));
    }

    #[test]
    fn settings_in_the_first_cell_describe_the_document() {
        let converted = notebook(&json!([
            {"cell_type": "raw", "source": "---\ntitle: Report\ntheme: cosmo\n---"},
            {"cell_type": "raw", "source": "kept"},
        ]));

        assert_eq!(converted.metadata.title.as_deref(), Some("Report"));
        assert_eq!(converted.body, "```\nkept\n```\n");
    }

    #[test]
    fn damaged_notebooks_report_what_is_wrong() {
        for source in ["", "{", "[]", "{\"cells\": 3}", &"[".repeat(100_000)] {
            let err = convert(source.as_bytes()).expect_err("damaged");
            assert_ne!(err.message, "");
        }
        // Wrong types in the right places are skipped.
        let odd = json!([3, null, {"cell_type": "code", "source": 3, "outputs": [1, {"data": 2}]},
            {"cell_type": "markdown", "source": [1, "ok"], "attachments": []}]);
        assert_eq!(notebook(&odd).body, "ok\n");
    }
}
