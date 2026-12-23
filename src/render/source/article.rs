//! Tells a page's navigation from what the page says.
//!
//! What an element holds decides, never what it's called or where it sits. A
//! class such as `sidebar`, or a place outside of `<main>`, only raises the
//! suspicion that something is a menu. It is one if it holds nothing but links
//! and controls. Text stays, whatever is around it: a stray menu is a blemish,
//! and a missing section can't even be noticed.

use std::collections::{HashMap, HashSet};

use ego_tree::iter::Edge;
use ego_tree::{NodeId, NodeRef};
use scraper::node::Element;
use scraper::{ElementRef, Html, Node};

use super::css::Css;
use super::html::{elements, is_block, is_inline, is_invisible, text_of};

/// More text than this is something to read, even inside of `<nav>`. Pages that
/// forget to close theirs have everything in it.
const PASSAGE: usize = 200;

pub struct Article {
    pub title: Option<String>,
    /// Elements that only lead to other places.
    pub navigation: HashSet<NodeId>,
}

/// Find what a page is about and which of its parts are navigation.
///
/// Some pages hide everything until their script has run. For those, `css` is
/// told to show what the page hides.
pub fn find(page: &Html, css: &mut Css) -> Article {
    let root = page.tree.root();
    for element in elements(root) {
        css.notice(element.value());
    }
    let mut survey = Survey::of(root, css);
    let mut navigation = survey.navigation(root);
    let all = survey.size(root);
    let menus: usize = navigation
        .iter()
        .filter_map(|node| survey.sizes.get(node))
        .map(|size| size.text())
        .sum();
    if survey.hidden > 4 * all.text().saturating_sub(menus) {
        css.reveal = true;
        survey = Survey::of(root, css);
        navigation = survey.navigation(root);
    }
    Article {
        title: title(root, &navigation),
        navigation,
    }
}

/// Whether a page holds a list of links and nothing else to read, apart from
/// the elements in `navigation`.
pub fn is_only_links(page: &Html, navigation: &HashSet<NodeId>) -> bool {
    let root = page.tree.root();
    let survey = Survey::of(root, &Css::default());
    let mut size = survey.size(root);
    for list in navigation.iter().filter_map(|node| survey.sizes.get(node)) {
        size.prose -= list.prose;
        size.headings -= list.headings;
        size.linked -= list.linked;
    }
    size.prose * 10 <= size.linked || size.prose + size.linked == 0
}

/// Elements that say they are navigation.
pub fn marked_navigation(page: &Html) -> HashSet<NodeId> {
    let is_inside_another = |element: &ElementRef<'_>| {
        let mut around = element.ancestors().filter_map(ElementRef::wrap);
        around.any(|around| is_marked_navigation(around.value()))
    };
    elements(page.tree.root())
        .filter(|element| is_marked_navigation(element.value()))
        .filter(|element| !is_inside_another(element))
        .map(|element| element.id())
        .collect()
}

fn is_marked_navigation(element: &Element) -> bool {
    element.name() == "nav" || element.attr("role") == Some("navigation")
}

/// Elements that say they hold the content.
fn is_marked_content(element: &Element) -> bool {
    matches!(element.name(), "main" | "article")
        || matches!(element.attr("role"), Some("main" | "article"))
        || element.attr("itemprop") == Some("articleBody")
}

/// What there is below an element, in letters and digits.
#[derive(Debug, Clone, Copy, Default)]
struct Size {
    /// Text outside of links, controls, and headings.
    prose: usize,
    headings: usize,
    /// Text of links and controls.
    linked: usize,
    /// The part of `linked` that leads to a place on the same page.
    nearby: usize,
    /// Links that say they lead to the page before or after this one.
    steps: usize,
    /// Holds what the page marks as its content, or its only title.
    content: bool,
}

impl Size {
    fn text(self) -> usize {
        self.prose + self.headings + self.linked
    }

    fn add(&mut self, inner: Self) {
        self.prose += inner.prose;
        self.headings += inner.headings;
        self.linked += inner.linked;
        self.nearby += inner.nearby;
        self.steps += inner.steps;
        self.content |= inner.content;
    }

    /// Whether there is nothing to read here but links, and what they're under.
    fn is_all_links(self) -> bool {
        !self.content
            && self.linked > 0
            && self.prose * 10 <= self.linked
            && self.headings <= self.linked
    }

    /// Whether this leads to the pages before and after. The titles of those
    /// stand next to the links.
    fn is_all_steps(self) -> bool {
        !self.content && self.steps > 0 && self.prose + self.headings <= PASSAGE
    }
}

/// Why an element could be navigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Suspicion {
    None,
    /// It's next to the content instead of in it.
    Outside,
    /// It's named like a menu.
    Menu,
    /// It's called navigation, and may name the pages around this one.
    Steps,
    /// It's called a table of contents.
    Contents,
}

struct Survey {
    sizes: HashMap<NodeId, Size>,
    /// Text the page hides.
    hidden: usize,
    /// Whether most of the text is in elements marked as the content, so that
    /// being outside of them means something.
    marked: bool,
}

/// What the text at one place in the page counts as.
#[derive(Debug, Default)]
struct Place {
    links: usize,
    nearby: usize,
    headings: usize,
    marked: usize,
}

impl Survey {
    fn of(root: NodeRef<'_, Node>, css: &Css) -> Self {
        let ids: HashSet<&str> = elements(root)
            .flat_map(|element| [element.value().id(), element.value().attr("name")])
            .flatten()
            .collect();
        let mut titles = elements(root).filter(|element| element.value().name() == "h1");
        let only_title = titles.next().filter(|_| titles.next().is_none());

        let mut sizes = HashMap::new();
        let mut open = vec![Size::default()];
        let mut place = Place::default();
        let (mut hidden, mut marked) = (0, 0);
        // The elements at which the page stopped being visible, or readable.
        let mut unseen: Option<NodeId> = None;
        let mut dead: Option<NodeId> = None;
        for edge in root.traverse() {
            match edge {
                Edge::Open(_) if dead.is_some() => {}
                Edge::Open(node) => match node.value() {
                    Node::Text(text) => {
                        let len = text.chars().filter(|ch| ch.is_alphanumeric()).count();
                        if unseen.is_some() {
                            hidden += len;
                        } else if let Some(size) = open.last_mut() {
                            place.count(len, size);
                            if place.marked > 0 && place.links == 0 {
                                marked += len;
                            }
                        }
                    }
                    Node::Element(element) if is_invisible(node, element) => dead = Some(node.id()),
                    Node::Element(element) if unseen.is_none() => {
                        if css.hides(element) {
                            unseen = Some(node.id());
                            continue;
                        }
                        place.enter(element, &ids);
                        open.push(Size {
                            steps: usize::from(is_step(element)),
                            content: is_marked_content(element)
                                || only_title.is_some_and(|title| title.id() == node.id()),
                            ..Size::default()
                        });
                    }
                    _ => {}
                },
                Edge::Close(node) if dead == Some(node.id()) => dead = None,
                Edge::Close(_) if dead.is_some() => {}
                Edge::Close(node) if unseen == Some(node.id()) => unseen = None,
                Edge::Close(node) if unseen.is_none() => {
                    if let Some(element) = node.value().as_element()
                        && let Some(size) = open.pop()
                    {
                        place.leave(element, &ids);
                        sizes.insert(node.id(), size);
                        if let Some(around) = open.last_mut() {
                            around.add(size);
                        }
                    }
                }
                Edge::Close(_) => {}
            }
        }
        let all = open.pop().unwrap_or_default();
        sizes.insert(root.id(), all);
        Self {
            sizes,
            hidden,
            marked: marked > 0 && marked * 2 >= all.prose + all.headings,
        }
    }

    fn size(&self, node: NodeRef<'_, Node>) -> Size {
        self.sizes.get(&node.id()).copied().unwrap_or_default()
    }

    /// The outermost elements that are navigation.
    fn navigation(&self, root: NodeRef<'_, Node>) -> HashSet<NodeId> {
        let mut found = HashSet::new();
        // Elements to look into, and whether their surroundings are suspicious.
        let mut open = vec![(root, self.marked)];
        while let Some((around, suspicious)) = open.pop() {
            // Links in a line of text are part of the sentence.
            let has_loose_text = around.children().any(|child| match child.value() {
                Node::Text(text) => text.chars().any(char::is_alphanumeric),
                Node::Element(element) => is_inline(element.name()) && self.size(child).prose > 0,
                _ => false,
            });
            for child in around.children() {
                let Some(element) = child.value().as_element() else {
                    continue;
                };
                let size = self.size(child);
                let marked = is_marked_navigation(element);
                let in_sentence = has_loose_text && is_inline(element.name());
                let suspicion = match suspicion(child, element, size) {
                    Suspicion::None | Suspicion::Contents if suspicious && !in_sentence => {
                        Suspicion::Outside
                    }
                    named => named,
                };
                let is_navigation = match suspicion {
                    _ if marked => !size.content && size.prose <= size.linked.max(PASSAGE),
                    Suspicion::None => false,
                    Suspicion::Outside | Suspicion::Menu => size.is_all_links(),
                    Suspicion::Steps => size.is_all_links() || size.is_all_steps(),
                    // Both renderers list a document's own headings already.
                    // Links to other pages would be missing.
                    Suspicion::Contents => {
                        size.is_all_links() && size.nearby * 10 >= size.linked * 9
                    }
                };
                if is_navigation {
                    found.insert(child.id());
                    continue;
                }
                // Among links, a name stands between two menus. Among text,
                // links belong to what it says.
                let mostly_links = !matches!(suspicion, Suspicion::None | Suspicion::Contents)
                    && size.linked > size.prose;
                let is_container =
                    is_block(element.name()) && !matches!(element.name(), "table" | "p");
                let inside = if size.content {
                    suspicious && !is_marked_content(element) || marked
                } else {
                    mostly_links && is_container
                };
                open.push((child, inside));
            }
        }
        found
    }
}

impl Place {
    fn count(&self, len: usize, size: &mut Size) {
        if self.headings > 0 {
            size.headings += len;
        } else if self.links > 0 {
            size.linked += len;
            size.nearby += if self.nearby > 0 { len } else { 0 };
        } else {
            size.prose += len;
        }
    }

    fn enter(&mut self, element: &Element, ids: &HashSet<&str>) {
        self.links += usize::from(is_link(element));
        self.nearby += usize::from(is_nearby(element, ids));
        self.headings += usize::from(is_heading(element));
        self.marked += usize::from(is_marked_content(element));
    }

    fn leave(&mut self, element: &Element, ids: &HashSet<&str>) {
        self.links -= usize::from(is_link(element));
        self.nearby -= usize::from(is_nearby(element, ids));
        self.headings -= usize::from(is_heading(element));
        self.marked -= usize::from(is_marked_content(element));
    }
}

fn is_heading(element: &Element) -> bool {
    matches!(
        element.name(),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "summary"
    )
}

/// Links, and controls that do what links do.
fn is_link(element: &Element) -> bool {
    element.name() == "a" && element.attr("href").is_some()
        || element.name() == "label"
        || matches!(
            element.attr("role"),
            Some("button" | "menuitem" | "option" | "switch" | "tab")
        )
}

/// Whether a link leads to a place that exists on this page. Generated pages
/// often spell out their own file name in front of it.
fn is_nearby(element: &Element, ids: &HashSet<&str>) -> bool {
    element.name() == "a"
        && element
            .attr("href")
            .and_then(|href| href.split_once('#'))
            .is_some_and(|(_, place)| ids.contains(place))
}

fn is_step(element: &Element) -> bool {
    let steps = element.name() == "a"
        && element.attr("accesskey").is_some_and(|key| {
            // Set by every version of the DocBook stylesheets.
            key.eq_ignore_ascii_case("p") || key.eq_ignore_ascii_case("n")
        });
    steps
        || element.attr("rel").is_some_and(|rel| {
            rel.split_whitespace()
                .any(|rel| matches!(rel, "prev" | "next"))
        })
}

fn suspicion(node: NodeRef<'_, Node>, element: &Element, size: Size) -> Suspicion {
    const MENUS: &[&str] = &[
        "menu",
        "sidebar",
        "breadcrumb",
        "breadcrumbs",
        "pagination",
        "footer",
        "skip",
        "noprint",
    ];
    let around = node.parent().and_then(ElementRef::wrap);
    let is_quoted =
        around.is_some_and(|around| matches!(around.value().name(), "blockquote" | "figure"));
    let has_role = matches!(
        element.attr("role"),
        Some("banner" | "contentinfo" | "search" | "menu" | "menubar" | "toolbar" | "tablist")
    );
    // The names of sections are made from their titles, and any word can be one.
    let titled = |id: &str| {
        size.headings > 0
            && node
                .descendants()
                .take(8)
                .filter(|child| child.value().as_element().is_some_and(is_heading))
                .any(|heading| letters(&text_of(heading)) == letters(id))
    };
    let words: Vec<String> = element
        .classes()
        .chain(element.id().filter(|id| !titled(id)))
        .flat_map(|name| name.split(|ch: char| !ch.is_alphanumeric()))
        .map(str::to_ascii_lowercase)
        .collect();
    let named = |known: &str| {
        words
            .iter()
            .any(|word| word.starts_with(known) || word.ends_with(known))
    };
    let is_footer = element.name() == "footer" && !is_quoted;
    if named("nav") || named("navigation") {
        Suspicion::Steps
    } else if is_footer || has_role || MENUS.iter().any(|name| named(name)) {
        Suspicion::Menu
    } else if named("toc") || is_folded_contents(node, element) {
        Suspicion::Contents
    } else {
        Suspicion::None
    }
}

fn letters(text: &str) -> String {
    text.chars()
        .filter(|ch| ch.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// `<details>` that opens a table of contents.
fn is_folded_contents(node: NodeRef<'_, Node>, element: &Element) -> bool {
    element.name() == "details"
        && node
            .children()
            .filter_map(ElementRef::wrap)
            .find(|child| child.value().name() == "summary")
            .is_some_and(|summary| {
                matches!(
                    text_of(*summary).trim().to_lowercase().as_str(),
                    "table of contents" | "contents" | "on this page"
                )
            })
}

/// The page's title without the site's name.
fn title(page: NodeRef<'_, Node>, navigation: &HashSet<NodeId>) -> Option<String> {
    let tidy = |text: String| {
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        (!text.is_empty()).then_some(text)
    };
    let headings: Vec<(bool, String)> = elements(page)
        .filter(|element| element.value().name() == "h1")
        .filter(|heading| {
            let mut around = heading.ancestors();
            !around.any(|node| navigation.contains(&node.id()))
        })
        .filter_map(|heading| {
            let mut around = heading.ancestors().filter_map(ElementRef::wrap);
            let marked = around.any(|around| is_marked_content(around.value()));
            Some((marked, tidy(heading_text(heading))?))
        })
        .collect();
    let mut in_content = headings.iter().filter(|(marked, _)| *marked);
    match (in_content.next(), in_content.next(), headings.as_slice()) {
        (Some((_, heading)), None, _) | (None, _, [(_, heading)]) => return Some(heading.clone()),
        _ => {}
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
        && let Some((_, heading)) = headings
            .iter()
            .find(|(_, heading)| full.starts_with(heading.as_str()))
    {
        return Some(heading.clone());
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
