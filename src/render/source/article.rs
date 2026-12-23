//! Finds the article on a web page.
//!
//! Most pages say where their content is, through `<article>`, `<main>`, or a
//! class their publishing tool always uses. The rest are judged by where the
//! paragraphs are.

use std::collections::HashMap;

use ego_tree::{NodeId, NodeRef};
use scraper::{ElementRef, Html, Node};

use super::html::{elements, is_invisible, text_of};

/// Content shorter than this is more likely a teaser than the article.
const MIN_ARTICLE_LEN: usize = 140;

pub struct Article<'a> {
    pub root: NodeRef<'a, Node>,
    pub title: Option<String>,
}

pub fn find(page: &Html) -> Article<'_> {
    let everything = page.tree.root();
    let body = elements(everything)
        .find(|element| element.value().name() == "body")
        .map_or(everything, |body| *body);
    let lengths = visible_lengths(body);
    let root = marked_root(body, &lengths)
        .or_else(|| densest_root(body, &lengths))
        .unwrap_or(body);
    Article {
        root,
        title: title(everything, root),
    }
}

/// How specifically an element claims to be the content, most specific first.
fn claim(element: ElementRef<'_>) -> Option<usize> {
    let value = element.value();
    let named = |names: &[&str]| {
        value
            .classes()
            .chain(value.id())
            .any(|name| names.contains(&name.to_ascii_lowercase().as_str()))
    };
    if value.attr("itemprop") == Some("articleBody")
        || named(&[
            "markdown-body",
            "mw-parser-output",
            "entry-content",
            "post-content",
            "article-content",
            "article-body",
            "post-body",
            "theme-doc-markdown",
            "rst-content",
            "sl-markdown-content",
            "main-page-content",
        ])
    {
        return Some(0);
    }
    if value.name() == "article" || value.attr("role") == Some("article") {
        return Some(1);
    }
    if value.name() == "main" || value.attr("role") == Some("main") {
        return Some(2);
    }
    named(&[
        "content",
        "main-content",
        "maincontent",
        "bodycontent",
        "main",
        "prose",
    ])
    .then_some(3)
}

fn marked_root<'a>(body: NodeRef<'a, Node>, lengths: &Lengths) -> Option<NodeRef<'a, Node>> {
    let length = |node: NodeRef<'_, Node>| lengths.get(&node.id()).copied().unwrap_or(0);
    let candidates: Vec<(usize, usize, ElementRef<'_>)> = elements(body)
        .filter_map(|element| Some((claim(element)?, length(*element), element)))
        .collect();
    let longest = candidates.iter().map(|(_, len, _)| *len).max()?;
    // A page listing many articles has none that holds most of the text.
    candidates
        .into_iter()
        .filter(|(_, len, _)| *len >= MIN_ARTICLE_LEN && *len * 2 >= longest)
        .min_by_key(|(claim, len, _)| (*claim, usize::MAX - len))
        .map(|(_, _, element)| *element)
}

/// The element whose own paragraphs hold most of the text.
fn densest_root<'a>(body: NodeRef<'a, Node>, lengths: &Lengths) -> Option<NodeRef<'a, Node>> {
    let length = |node: NodeRef<'_, Node>| lengths.get(&node.id()).copied().unwrap_or(0);
    let mut scores: HashMap<NodeId, usize> = HashMap::new();
    for paragraph in elements(body).filter(|element| {
        matches!(
            element.value().name(),
            "p" | "pre" | "blockquote" | "ul" | "ol"
        )
    }) {
        let len = length(*paragraph);
        if len < 25 {
            continue;
        }
        let mut around = paragraph.ancestors();
        for share in [2, 1] {
            if let Some(ancestor) = around.next() {
                *scores.entry(ancestor.id()).or_default() += len * share;
            }
        }
    }
    let (id, _) = scores
        .into_iter()
        .max_by_key(|(id, score)| (*score, std::cmp::Reverse(*id)))?;
    let best = body.tree().get(id)?;
    let len = length(best);
    (len >= MIN_ARTICLE_LEN && len * 2 >= length(body)).then_some(best)
}

/// Length of the text below each element that would survive conversion.
type Lengths = HashMap<NodeId, usize>;

fn visible_lengths(root: NodeRef<'_, Node>) -> Lengths {
    let mut lengths = Lengths::new();
    let mut open = vec![0_usize];
    let mut hidden: Option<NodeId> = None;
    for edge in root.traverse() {
        match edge {
            ego_tree::iter::Edge::Open(node) if hidden.is_none() => match node.value() {
                Node::Text(text) => {
                    if let Some(len) = open.last_mut() {
                        *len += text.split_whitespace().map(str::len).sum::<usize>();
                    }
                }
                Node::Element(element)
                    if node != root && (is_invisible(node, element) || by_kind(node)) =>
                {
                    hidden = Some(node.id());
                }
                _ => open.push(0),
            },
            ego_tree::iter::Edge::Open(_) => {}
            ego_tree::iter::Edge::Close(node) => {
                if hidden == Some(node.id()) {
                    hidden = None;
                } else if hidden.is_none()
                    && !node.value().is_text()
                    && let Some(len) = open.pop()
                {
                    lengths.insert(node.id(), len);
                    if let Some(around) = open.last_mut() {
                        *around += len;
                    }
                }
            }
        }
    }
    lengths
}

/// Whether an element belongs to the site rather than the article.
pub fn is_chrome(node: NodeRef<'_, Node>) -> bool {
    by_kind(node) || by_name(node) && !holds_content(node) || is_contents(node)
}

/// A folded table of contents, which both renderers build themselves.
fn is_contents(node: NodeRef<'_, Node>) -> bool {
    let is = |node: NodeRef<'_, Node>, name: &str| {
        node.value()
            .as_element()
            .is_some_and(|element| element.name() == name)
    };
    is(node, "details")
        && node
            .children()
            .find(|child| is(*child, "summary"))
            .is_some_and(|summary| {
                let label = text_of(summary).trim().to_lowercase();
                matches!(
                    label.as_str(),
                    "table of contents" | "contents" | "on this page"
                )
            })
}

fn by_kind(node: NodeRef<'_, Node>) -> bool {
    let Some(element) = node.value().as_element() else {
        return false;
    };
    let inside_quote = || {
        node.parent()
            .and_then(ElementRef::wrap)
            .is_some_and(|parent| parent.value().name() == "blockquote")
    };
    match element.name() {
        "nav" => true,
        "footer" => !inside_quote() && !holds_content(node),
        _ => matches!(
            element.attr("role"),
            Some(
                "navigation"
                    | "banner"
                    | "contentinfo"
                    | "search"
                    | "dialog"
                    | "alertdialog"
                    | "menu"
                    | "menubar"
                    | "toolbar"
                    | "tablist"
            )
        ),
    }
}

/// Class and id names that publishing tools give to navigation and widgets.
fn by_name(node: NodeRef<'_, Node>) -> bool {
    const NAMES: &[&str] = &[
        "nav",
        "menu",
        "navigation",
        "footer",
        "site-footer",
        "site-header",
        "toc",
        "table-of-contents",
        "on-this-page",
        "page-toc",
        "noprint",
        "navbox",
        "catlinks",
        "printfooter",
        "siteSub",
        "jump-to-nav",
        "skip-link",
        "skip-to-content",
        "share",
        "sharing",
        "social",
        "related",
        "recommended",
        "read-next",
        "prev-next",
        "post-navigation",
        "edit-this-page",
        "ads",
        "ad",
        "copy-button",
        "vector-body-before-content",
        "ambox",
        "sistersitebox",
        "mw-jump-link",
        "wy-breadcrumbs",
        "example-header",
        "language-name",
        "code-header",
        "baseline-indicator",
        "article-footer",
    ];
    const PREFIXES: &[&str] = &[
        "breadcrumb",
        "cookie",
        "navbar",
        "sidebar",
        "pagination",
        "newsletter",
        "sharedaddy",
        "share-",
        "social-",
        "related-",
        "comments",
        "comment-",
        "disqus",
        "advert",
        "promo-",
        "subscribe",
        "popup",
        "modal",
    ];
    let Some(element) = node.value().as_element() else {
        return false;
    };
    element.classes().chain(element.id()).any(|name| {
        let lower = name.to_ascii_lowercase();
        NAMES.contains(&name)
            || NAMES.contains(&lower.as_str())
            || PREFIXES.iter().any(|prefix| lower.starts_with(prefix))
    })
}

fn holds_content(node: NodeRef<'_, Node>) -> bool {
    elements(node).any(|child| matches!(child.value().name(), "main" | "article" | "h1"))
}

/// The page's title without the site's name.
fn title(page: NodeRef<'_, Node>, root: NodeRef<'_, Node>) -> Option<String> {
    let tidy = |text: String| {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (!text.is_empty()).then_some(text)
    };
    let headings = |node| -> Vec<String> {
        elements(node)
            .filter(|element| element.value().name() == "h1")
            .filter_map(|heading| tidy(heading_text(heading)))
            .collect()
    };
    if let [heading] = headings(root).as_slice() {
        return Some(heading.clone());
    }
    let shared = elements(page).find_map(|element| {
        let value = element.value();
        let is_title = value.name() == "meta" && value.attr("property") == Some("og:title");
        is_title.then(|| value.attr("content").map(str::to_string))?
    });
    let full = elements(page)
        .find(|element| {
            // An SVG icon can have a title too.
            element.value().name() == "title"
                && !element
                    .ancestors()
                    .filter_map(ElementRef::wrap)
                    .any(|around| around.value().name() == "svg")
        })
        .map(|element| element.text().collect::<String>())
        .and_then(tidy);
    if let Some(full) = &full
        && let Some(heading) = headings(page)
            .into_iter()
            .find(|heading| full.starts_with(heading.as_str()))
    {
        return Some(heading);
    }
    shared.and_then(tidy).or_else(|| {
        let full = full?;
        let name = [" | ", " - ", " \u{2013} ", " \u{2014} ", " · ", " :: "]
            .iter()
            .find_map(|separator| full.rsplit_once(separator))
            .map_or(full.as_str(), |(name, _)| name);
        Some(name.to_string())
    })
}

/// Text of a heading without the permalink next to it.
fn heading_text(heading: ElementRef<'_>) -> String {
    text_of(*heading)
        .trim_end_matches(['¶', '#', '§', ' ', '\n'])
        .to_string()
}
