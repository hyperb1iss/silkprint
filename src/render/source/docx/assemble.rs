//! Turns Word's flat run of paragraphs into nested blocks.
//!
//! Word has no lists, code blocks, or quotations, only paragraphs that say how
//! they look. Neighbours that belong together are joined here.

use std::collections::BTreeMap;

use super::super::html::flatten;
use super::super::markup::{Block, Inlines, ListItem, Piece};
use super::numbering::Number;

/// A paragraph or table, in document order.
pub enum Flat {
    Title(Inlines),
    Heading(u8, Inlines),
    /// A heading for the table of contents, unless there is none.
    ContentsTitle(Inlines),
    Paragraph {
        content: Inlines,
        indent: i64,
        size: u32,
    },
    Figure {
        block: Block,
        indent: i64,
    },
    Item {
        number: Number,
        indent: i64,
        size: u32,
        blocks: Vec<Block>,
    },
    Quote(Block),
    /// One line of code, or several with breaks.
    Code(String),
    Block(Block),
    Anchor(String),
}

/// Longest text still taken for a heading because of how it looks.
const MAX_HEADING_CHARS: usize = 120;

/// Find headings by their looks in documents that use no heading styles.
///
/// Larger text is a heading, ranked by size. So is a short bold line with text
/// below it, ranked after those.
pub fn promote_headings(flats: &mut [Flat]) {
    if flats
        .iter()
        .any(|flat| matches!(flat, Flat::Heading(..) | Flat::Title(_)))
    {
        return;
    }
    let mut used: BTreeMap<u32, usize> = BTreeMap::new();
    for flat in flats.iter() {
        match flat {
            Flat::Paragraph { content, size, .. } => {
                *used.entry(*size).or_default() += content.plain().len();
            }
            Flat::Item { blocks, size, .. } => {
                *used.entry(*size).or_default() += flatten(blocks).plain().len();
            }
            _ => {}
        }
    }
    let Some(body) = used
        .iter()
        .max_by_key(|(_, count)| **count)
        .map(|(size, _)| *size)
    else {
        return;
    };
    // The size a paragraph ranks by, or `None` for ordinary text.
    let rank = |idx: usize| {
        let Flat::Paragraph { content, size, .. } = &flats[idx] else {
            return None;
        };
        let text = content.plain();
        if text.chars().count() > MAX_HEADING_CHARS {
            return None;
        }
        if *size * 5 >= body * 6 {
            return Some(*size);
        }
        let introduces = match flats.get(idx + 1) {
            Some(Flat::Paragraph { content, .. }) => !is_bold(content),
            Some(Flat::Item { .. } | Flat::Quote(_) | Flat::Code(_)) => true,
            _ => false,
        };
        let is_label = text.ends_with([':', '.', ',', ';']);
        (is_bold(content) && introduces && !is_label).then_some(0)
    };
    let ranks: Vec<Option<u32>> = (0..flats.len()).map(rank).collect();
    let mut sizes: Vec<u32> = ranks.iter().copied().flatten().collect();
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    sizes.dedup();
    for (flat, rank) in flats.iter_mut().zip(ranks) {
        let place = rank.and_then(|rank| sizes.iter().position(|size| *size == rank));
        if let (Some(place), Flat::Paragraph { content, .. }) = (place, &mut *flat) {
            let mut content = std::mem::take(content);
            for run in &mut content.0 {
                run.style.bold = false;
                run.style.underline = false;
            }
            let level = u8::try_from(place + 1).unwrap_or(6).min(6);
            *flat = Flat::Heading(level, content);
        }
    }
}

fn is_bold(content: &Inlines) -> bool {
    content.0.iter().all(|run| match &run.piece {
        Piece::Text(text) => run.style.bold || text.trim().is_empty(),
        Piece::Break => true,
        _ => false,
    })
}

/// A list item, or something further along that still belongs to one.
struct Item {
    level: usize,
    /// `None` when this continues the last item at the same level.
    number: Option<Number>,
    indent: i64,
    blocks: Vec<Block>,
}

#[derive(Default)]
struct Assembly {
    blocks: Vec<Block>,
    items: Vec<Item>,
    code: Vec<String>,
    anchors: Vec<String>,
}

pub fn assemble(flats: Vec<Flat>) -> Vec<Block> {
    // Below a title, the sections are one level down.
    let has_title = flats.iter().any(|flat| matches!(flat, Flat::Title(_)));
    let has_sections = flats.iter().any(|flat| matches!(flat, Flat::Heading(1, _)));
    let below = u8::from(has_title && has_sections);

    let mut out = Assembly::default();
    for flat in flats {
        match flat {
            Flat::Anchor(key) => out.anchors.push(key),
            Flat::Title(content) => out.push(Block::Heading { level: 1, content }),
            Flat::Heading(level, content) => out.push(Block::Heading {
                level: (level + below).min(6),
                content,
            }),
            Flat::ContentsTitle(content) => out.push(Block::Heading {
                level: 1 + below,
                content,
            }),
            Flat::Paragraph {
                content, indent, ..
            } => out.text(Block::Paragraph(content), indent),
            Flat::Figure { block, indent } => out.text(block, indent),
            Flat::Item {
                number,
                indent,
                blocks,
                ..
            } => {
                out.end_code();
                let mut inner: Vec<Block> = out.anchors.drain(..).map(Block::Anchor).collect();
                inner.extend(blocks);
                out.items.push(Item {
                    level: number.level,
                    number: Some(number),
                    indent,
                    blocks: inner,
                });
            }
            Flat::Quote(block) => {
                out.end_code();
                out.end_list();
                if let Some(Block::Quote(quoted)) = out.blocks.last_mut() {
                    quoted.push(block);
                } else {
                    out.push(Block::Quote(vec![block]));
                }
            }
            Flat::Code(line) => out.code.push(line),
            Flat::Block(block) => out.push(block),
        }
    }
    out.end_code();
    out.end_list();
    out.place_anchors();
    out.blocks
}

impl Assembly {
    fn push(&mut self, block: Block) {
        self.end_code();
        self.end_list();
        self.place_anchors();
        self.blocks.push(block);
    }

    /// A paragraph indented as far as a list item above it belongs to it.
    fn text(&mut self, block: Block, indent: i64) {
        self.end_code();
        let mut inside = usize::MAX;
        let mut owner = None;
        for item in self.items.iter().rev().filter(|item| item.number.is_some()) {
            // Items at the same depth as one already passed are closed.
            if item.level >= inside {
                continue;
            }
            inside = item.level;
            if indent > 0 && indent >= item.indent {
                owner = Some(item.level);
                break;
            }
        }
        match owner {
            Some(level) => self.items.push(Item {
                level,
                number: None,
                indent,
                blocks: vec![block],
            }),
            None => self.push(block),
        }
    }

    fn place_anchors(&mut self) {
        self.blocks
            .extend(self.anchors.drain(..).map(Block::Anchor));
    }

    fn end_code(&mut self) {
        let lines = std::mem::take(&mut self.code);
        let text = lines.join("\n").replace('\t', "    ");
        let text = text.trim_end().trim_start_matches('\n');
        if text.is_empty() {
            return;
        }
        let block = Block::Code {
            lang: String::new(),
            text: text.to_string(),
        };
        // Code between two steps is part of the first.
        if let Some(item) = self.items.last_mut() {
            item.blocks.push(block);
        } else {
            self.place_anchors();
            self.blocks.push(block);
        }
    }

    fn end_list(&mut self) {
        let items = std::mem::take(&mut self.items);
        if !items.is_empty() {
            self.place_anchors();
            nest(&mut items.into_iter().peekable(), 0, &mut self.blocks);
        }
    }
}

/// Build the lists at `level` and below from the items ahead.
fn nest(
    items: &mut std::iter::Peekable<std::vec::IntoIter<Item>>,
    level: usize,
    out: &mut Vec<Block>,
) {
    let mut list: Option<(Option<u64>, Vec<ListItem>)> = None;
    while let Some(item) = items.next_if(|item| item.level >= level) {
        let Some(number) = item.number else {
            if let Some(owner) = list.as_mut().and_then(|(_, entries)| entries.last_mut()) {
                owner.blocks.extend(item.blocks);
                nest(items, item.level + 1, &mut owner.blocks);
            }
            continue;
        };
        let mut entry = ListItem {
            checked: number.checked,
            blocks: item.blocks,
        };
        nest(items, item.level + 1, &mut entry.blocks);
        let value = number.value;
        // Markdown counts by itself, so a gap in the numbers starts a new list.
        let follows = list.as_ref().is_some_and(|(start, entries)| {
            let next = start.map(|start| {
                start.saturating_add(u64::try_from(entries.len()).unwrap_or(u64::MAX))
            });
            next == value
        });
        match &mut list {
            Some((_, entries)) if follows => entries.push(entry),
            _ => {
                if let Some((start, items)) = list.replace((value, vec![entry])) {
                    out.push(Block::List { start, items });
                }
            }
        }
    }
    if let Some((start, items)) = list {
        out.push(Block::List { start, items });
    }
}
