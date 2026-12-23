//! Finds the article on a web page.
//!
//! Most pages say where their content is, through `<article>`, `<main>`, or a
//! class their publishing tool always uses. The rest are judged by where the
//! paragraphs are.

use std::collections::{HashMap, HashSet};

use ego_tree::iter::Edge;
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
    let sizes = Sizes::below(body);
    let root = marked_root(body, &sizes).unwrap_or_else(|| innermost_root(body, &sizes));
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

/// The element a page says its content is in, unless much of the page's prose
/// is somewhere else.
fn marked_root<'a>(body: NodeRef<'a, Node>, sizes: &Sizes) -> Option<NodeRef<'a, Node>> {
    let candidates: Vec<(usize, Size, ElementRef<'_>)> = elements(body)
        .filter_map(|element| Some((claim(element)?, sizes.of(*element), element)))
        .collect();
    let longest = candidates.iter().map(|(_, size, _)| size.text).max()?;
    let prose = sizes.of(body).prose;
    candidates
        .into_iter()
        .filter(|(claim, size, _)| {
            // `id="content"` is on the wrong element more often than `<main>`.
            let spare = if *claim < 3 {
                (prose * 15 / 100).max(200)
            } else {
                spare_prose(prose)
            };
            size.text >= MIN_ARTICLE_LEN && size.text * 2 >= longest && prose - size.prose <= spare
        })
        .min_by_key(|(claim, size, _)| (*claim, usize::MAX - size.text))
        .map(|(_, _, element)| *element)
}

/// The smallest container with practically all of the prose.
fn innermost_root<'a>(body: NodeRef<'a, Node>, sizes: &Sizes) -> NodeRef<'a, Node> {
    let all = sizes.of(body);
    let holds_all = |node: &NodeRef<'_, Node>| {
        let size = sizes.of(*node);
        let is_container = node.value().as_element().is_some_and(|element| {
            matches!(
                element.name(),
                "div" | "section" | "main" | "article" | "center" | "form" | "font" | "span"
            )
        });
        is_container
            && size.text >= MIN_ARTICLE_LEN
            // A page of links has hardly any prose to go by.
            && size.text * 2 >= all.text
            && all.prose - size.prose <= spare_prose(all.prose)
    };
    let mut root = body;
    while let Some(inner) = root.children().find(holds_all) {
        root = inner;
    }
    root
}

/// How much prose may be left behind: a copyright line, not a section.
fn spare_prose(all: usize) -> usize {
    (all / 50).clamp(40, 200)
}

/// How much there is to read below an element.
#[derive(Debug, Clone, Copy, Default)]
struct Size {
    text: usize,
    /// Text outside of links, which is what sets an article apart from a menu.
    prose: usize,
}

struct Sizes(HashMap<NodeId, Size>);

impl Sizes {
    fn of(&self, node: NodeRef<'_, Node>) -> Size {
        self.0.get(&node.id()).copied().unwrap_or_default()
    }

    /// Measure everything below `root` that would survive conversion.
    fn below(root: NodeRef<'_, Node>) -> Self {
        let mut content = HashSet::new();
        for element in elements(root).filter(|element| is_content(*element)) {
            for around in element.ancestors() {
                if !content.insert(around.id()) {
                    break;
                }
            }
        }
        let holds_content = |node: NodeRef<'_, Node>| content.contains(&node.id());

        let mut sizes = HashMap::new();
        let mut open = vec![Size::default()];
        let mut links = 0_usize;
        let mut hidden: Option<NodeId> = None;
        let is_link = |node: NodeRef<'_, Node>| {
            let element = node.value().as_element();
            element.is_some_and(|element| element.name() == "a" && element.attr("href").is_some())
        };
        for edge in root.traverse() {
            match edge {
                Edge::Open(node) if hidden.is_none() => match node.value() {
                    Node::Text(text) => {
                        let len = text.split_whitespace().map(str::len).sum::<usize>();
                        if let Some(size) = open.last_mut() {
                            size.text += len;
                            size.prose += if links == 0 { len } else { 0 };
                        }
                    }
                    Node::Element(element)
                        if node != root
                            && (is_invisible(node, element)
                                || is_chrome_given(node, &holds_content)) =>
                    {
                        hidden = Some(node.id());
                    }
                    _ => {
                        links += usize::from(is_link(node));
                        open.push(Size::default());
                    }
                },
                Edge::Open(_) => {}
                Edge::Close(node) => {
                    if hidden == Some(node.id()) {
                        hidden = None;
                    } else if hidden.is_none()
                        && !node.value().is_text()
                        && let Some(size) = open.pop()
                    {
                        links -= usize::from(is_link(node));
                        sizes.insert(node.id(), size);
                        if let Some(around) = open.last_mut() {
                            around.text += size.text;
                            around.prose += size.prose;
                        }
                    }
                }
            }
        }
        Self(sizes)
    }
}

/// Whether an element belongs to the site rather than the article.
pub fn is_chrome(node: NodeRef<'_, Node>) -> bool {
    is_chrome_given(node, &|node| elements(node).any(|child| is_content(child)))
}

fn is_chrome_given(
    node: NodeRef<'_, Node>,
    holds_content: &dyn Fn(NodeRef<'_, Node>) -> bool,
) -> bool {
    by_kind(node, holds_content) || by_name(node) && !holds_content(node) || is_contents(node)
}

/// Elements that never sit in a menu or a footer.
fn is_content(element: ElementRef<'_>) -> bool {
    matches!(element.value().name(), "main" | "article" | "h1")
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

fn by_kind(node: NodeRef<'_, Node>, holds_content: &dyn Fn(NodeRef<'_, Node>) -> bool) -> bool {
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
