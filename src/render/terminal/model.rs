//! Width-independent document model for terminal rendering.
//!
//! The terminal walker lowers a comrak AST into a [`RenderedDoc`]: a tree of
//! blocks whose inline runs carry semantic [`Role`]s and [`Mods`], **not**
//! resolved colors. Concrete colors are applied later by the
//! [`ContentStyleResolver`](super::style::ContentStyleResolver) when the active
//! theme and terminal capabilities are known. Storing roles keeps the model
//! theme-independent, so a live theme switch only re-resolves styles instead of
//! re-walking the source.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};

use crate::render::anchors;
use crate::render::image::PictureSize;
use crate::render::origin::DocumentOrigin;

/// Index into [`RenderedDoc::links`].
pub type LinkId = usize;

/// 24-bit color. Resolved styles use this; the model itself does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

/// Inline text decorations, accumulated through nested inline nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[allow(clippy::struct_excessive_bools)]
pub struct Mods {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub dim: bool,
}

impl Mods {
    #[must_use]
    pub fn with_bold(mut self) -> Self {
        self.bold = true;
        self
    }
    #[must_use]
    pub fn with_italic(mut self) -> Self {
        self.italic = true;
        self
    }
    #[must_use]
    pub fn with_underline(mut self) -> Self {
        self.underline = true;
        self
    }
    #[must_use]
    pub fn with_strikethrough(mut self) -> Self {
        self.strikethrough = true;
        self
    }
    #[must_use]
    pub fn with_dim(mut self) -> Self {
        self.dim = true;
        self
    }
}

/// Semantic role of an inline run. Selects the foreground color slot when the
/// run is resolved against a theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// Default body text.
    Body,
    /// Heading text at the given level (1-6).
    Heading(u8),
    /// Hyperlink text.
    Link,
    /// Inline `code`.
    InlineCode,
    /// `==highlighted==` text.
    Highlight,
    /// Block-quote text.
    Quote,
    /// Inline or display math source.
    Math,
    /// Secondary text: captions, metadata labels, footnote markers.
    Muted,
    /// A syntax-highlighted code token, classified from syntect scopes.
    Syntax(SyntaxRole),
}

/// The 16 syntax token classes (plus default text) shared with the theme's
/// `[syntax]` section. Mirrors `theme::syntax::TOKEN_SCOPE_MAP`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyntaxRole {
    Text,
    Keyword,
    String,
    Number,
    Function,
    Type,
    Comment,
    Constant,
    Boolean,
    Operator,
    Property,
    Tag,
    Attribute,
    Variable,
    Builtin,
    Punctuation,
    Escape,
    /// Added and removed lines of a diff.
    Inserted,
    Deleted,
}

/// A styled run of text. The atom of inline content.
#[derive(Debug, Clone)]
pub struct Span {
    pub text: String,
    pub role: Role,
    pub mods: Mods,
    pub link: Option<LinkId>,
}

/// Two spans hash alike when they read alike: link ids are positions in a
/// document-wide list, so they shift whenever text is added above.
impl Hash for Span {
    fn hash<H: Hasher>(&self, state: &mut H) {
        (&self.text, self.role, self.mods).hash(state);
    }
}

impl Span {
    pub fn new(text: impl Into<String>, role: Role, mods: Mods) -> Self {
        Self {
            text: text.into(),
            role,
            mods,
            link: None,
        }
    }

    pub fn body(text: impl Into<String>) -> Self {
        Self::new(text, Role::Body, Mods::default())
    }
}

/// Column alignment for a table cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
    None,
}

/// GitHub-style alert (admonition) kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

/// The marker that precedes a list item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemMarker {
    Bullet,
    Ordered(usize),
    Task(bool),
}

/// A single list item: its marker plus nested block content.
#[derive(Debug, Clone, Hash)]
pub struct ListItem {
    pub marker: ItemMarker,
    pub blocks: Vec<Block>,
}

/// A list (ordered, unordered, or task list).
#[derive(Debug, Clone, Hash)]
pub struct ListBlock {
    pub ordered: bool,
    pub tight: bool,
    pub items: Vec<ListItem>,
}

/// A table: alignments, a header row of cells, and data rows.
#[derive(Debug, Clone, Hash)]
pub struct TableBlock {
    pub aligns: Vec<Align>,
    pub header: Vec<Vec<Span>>,
    pub rows: Vec<Vec<Vec<Span>>>,
    /// Cells that open with a picture, by row and column. The header is row 0.
    /// The text of such a cell stands in for the picture and has it all, for
    /// where the picture can't be drawn.
    pub pictures: BTreeMap<(usize, usize), Picture>,
}

/// A picture in a table.
#[derive(Debug, Clone, Hash)]
pub struct Picture {
    pub src: String,
    pub size: PictureSize,
    pub link: Option<LinkId>,
    /// What else the cell says, for below the picture.
    pub caption: Vec<Span>,
}

impl Picture {
    /// `None` when there is no picture, or a tiny one that belongs into its
    /// line of text.
    pub fn new(block: &Block, mut caption: Vec<Span>) -> Option<Self> {
        trim_start(&mut caption);
        match block {
            Block::Center(inner) if inner.len() == 1 => Self::new(&inner[0], caption),
            Block::Image { src, alt, size } if caption.is_empty() || !size.is_tiny() => {
                Some(Self {
                    src: src.clone(),
                    size: *size,
                    link: alt.link,
                    caption,
                })
            }
            _ => None,
        }
    }
}

/// Drop the space and the line breaks that text begins with.
fn trim_start(spans: &mut Vec<Span>) {
    while let Some(first) = spans.first_mut() {
        first.text = first.text.trim_start().to_string();
        if !first.text.is_empty() {
            break;
        }
        spans.remove(0);
    }
}

/// A block-level element.
#[derive(Debug, Clone, Hash)]
pub enum Block {
    Heading {
        level: u8,
        spans: Vec<Span>,
        anchor: String,
    },
    Paragraph(Vec<Span>),
    /// A fenced code block: one `Vec<Span>` per source line, each span tagged
    /// with a [`SyntaxRole`]. Plain until something highlights it.
    CodeBlock {
        lang: Option<String>,
        lines: Vec<Vec<Span>>,
    },
    Quote(Vec<Block>),
    /// Center-aligned content (from HTML `align="center"`, `<center>`, or an
    /// inline `text-align:center` style). Made by [`Block::centered`], which
    /// wraps blocks one at a time so each keeps its own place in the document.
    Center(Vec<Block>),
    List(ListBlock),
    Table(TableBlock),
    Alert {
        kind: AlertKind,
        title: String,
        body: Vec<Block>,
    },
    Details {
        summary: Vec<Span>,
        body: Vec<Block>,
        open: bool,
    },
    /// A picture. `alt` stands in for it where it can't be drawn, and carries
    /// the link when the picture is one.
    Image {
        src: String,
        alt: Span,
        size: PictureSize,
    },
    Rule,
    Math {
        source: String,
        display: bool,
    },
    /// Term/definition pairs.
    DescriptionList(Vec<DescriptionItem>),
    /// A run of `**Label:** value` metadata lines kept as hard-broken lines.
    FieldStack(Vec<Vec<Span>>),
}

/// One term/definition entry in a description list.
#[derive(Debug, Clone, Hash)]
pub struct DescriptionItem {
    pub term: Vec<Span>,
    pub details: Vec<Block>,
}

/// Where a link points.
#[derive(Debug, Clone)]
pub enum LinkTarget {
    Url(String),
    /// In-document heading anchor.
    Anchor(String),
}

/// An entry in the document outline (table of contents).
#[derive(Debug, Clone)]
pub struct OutlineItem {
    pub level: u8,
    pub title: String,
    pub anchor: String,
    /// Index into [`RenderedDoc::blocks`] of the heading.
    pub block_index: usize,
}

impl Block {
    /// This block, centered. Folds and rules span the column either way.
    #[must_use]
    pub fn centered(self) -> Self {
        match self {
            Self::Center(_) | Self::Details { .. } | Self::Rule => self,
            block => Self::Center(vec![block]),
        }
    }

    /// The block itself, without centering around it.
    pub fn uncentered(&self) -> &Self {
        match self {
            Self::Center(inner) if inner.len() == 1 => &inner[0],
            block => block,
        }
    }
}

/// A fully-walked document, ready to render to ANSI (one-shot) or lay out for
/// the TUI. Width-independent: no wrapping or screen coordinates here.
#[derive(Debug, Clone, Default)]
pub struct RenderedDoc {
    pub blocks: Vec<Block>,
    pub outline: Vec<OutlineItem>,
    pub links: Vec<LinkTarget>,
    /// 1-based source line where each block starts, parallel to `blocks`.
    pub source_lines: Vec<usize>,
    /// Block index of each footnote by its anchor.
    pub anchors: HashMap<String, usize>,
    /// Block index of each heading and named place, by [`anchors::key`].
    pub places: HashMap<String, usize>,
    pub title: Option<String>,
    pub origin: Option<DocumentOrigin>,
}

impl RenderedDoc {
    /// The block an in-document anchor points at.
    pub fn anchor_block(&self, anchor: &str) -> Option<usize> {
        let place = self.anchors.get(anchor);
        place
            .or_else(|| self.places.get(&anchors::key(anchor)))
            .copied()
            .or_else(|| anchors::is_top(anchor).then_some(0))
    }

    /// Every code block that names its language, however deeply nested.
    pub fn code_blocks_mut(&mut self) -> Vec<(&str, &mut Vec<Vec<Span>>)> {
        fn collect<'a>(blocks: &'a mut [Block], out: &mut Vec<(&'a str, &'a mut Vec<Vec<Span>>)>) {
            for block in blocks {
                match block {
                    Block::CodeBlock {
                        lang: Some(lang),
                        lines,
                    } if !lines.is_empty() => out.push((lang, lines)),
                    Block::Quote(body)
                    | Block::Center(body)
                    | Block::Alert { body, .. }
                    | Block::Details { body, .. } => collect(body, out),
                    Block::List(list) => {
                        for item in &mut list.items {
                            collect(&mut item.blocks, out);
                        }
                    }
                    Block::DescriptionList(items) => {
                        for item in items {
                            collect(&mut item.details, out);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        collect(&mut self.blocks, &mut out);
        out
    }

    /// Register a link target, returning its id.
    pub fn add_link(&mut self, target: LinkTarget) -> LinkId {
        let id = self.links.len();
        self.links.push(target);
        id
    }
}
