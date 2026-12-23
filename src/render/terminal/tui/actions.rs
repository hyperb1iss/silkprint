//! Everything the reader can do, in one table.
//!
//! Key bindings, the help sheet, the command palette, and the names accepted
//! in `config.toml` all read from [`ACTIONS`], so they can't drift apart.

use std::collections::BTreeMap;

use ratatui::crossterm::event::{KeyCode, KeyModifiers};

/// One row of the table.
pub(super) struct ActionInfo {
    pub(super) action: Action,
    /// Name in `config.toml`; extra entries are older spellings.
    pub(super) names: &'static [&'static str],
    pub(super) keys: &'static [&'static str],
    pub(super) group: &'static str,
    pub(super) label: &'static str,
}

macro_rules! actions {
    ($($group:literal { $($action:ident $names:expr, $keys:expr, $label:literal;)* })*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub(super) enum Action { $($($action,)*)* }

        pub(super) const ACTIONS: &[ActionInfo] = &[
            $($(ActionInfo {
                action: Action::$action,
                names: &$names,
                keys: &$keys,
                group: $group,
                label: $label,
            },)*)*
        ];
    };
}

actions! {
    "move" {
        Down ["down", "scroll_down"], ["j", "down"], "scroll down";
        Up ["up", "scroll_up"], ["k", "up"], "scroll up";
        HalfDown ["half_down"], ["d", "ctrl-d"], "half a page down";
        HalfUp ["half_up"], ["u", "ctrl-u"], "half a page up";
        PageDown ["page_down"], ["space", "pagedown", "ctrl-f"], "page down";
        PageUp ["page_up"], ["pageup", "ctrl-b"], "page up";
        Top ["top"], ["g g", "home"], "top";
        Bottom ["bottom"], ["G", "end"], "bottom";
        HeadingNext ["heading_next", "next_heading"], ["] ]", "}"], "next heading";
        HeadingPrev ["heading_prev", "heading_previous", "prev_heading", "previous_heading"],
            ["[ [", "{"], "previous heading";
        NextPage ["next_page"], ["J"], "next page of a PDF";
        PrevPage ["prev_page", "previous_page"], ["K"], "previous page of a PDF";
    }
    "find" {
        Search ["search"], ["/"], "search this document";
        NextMatch ["next_match"], ["n"], "next match";
        PrevMatch ["prev_match", "previous_match"], ["N"], "previous match";
        FindHeading ["find_heading"], ["@"], "go to a heading or page";
        FindFile ["find_file"], ["ctrl-p"], "open a file";
        GlobalSearch ["global_search", "workspace_search", "search_all"], ["S"],
            "search every file here";
        Bookmarks ["bookmarks", "bookmark_picker"], ["B"], "bookmarks";
        Commands ["commands", "palette"], [":", "ctrl-k"], "all commands";
    }
    "links" {
        Follow ["follow", "follow_link"], ["f"], "follow a link by its letter";
        Back ["back"], ["b", "backspace"], "back";
        Forward ["forward"], ["F"], "forward";
    }
    "view" {
        ToggleOutline ["outline", "toggle_outline"], ["o"], "contents";
        ToggleBrowser ["browser", "file_browser", "toggle_browser"], ["e"], "files";
        ToggleFocus ["focus", "toggle_focus"], ["tab"], "switch between sidebar and page";
        Theme ["theme", "theme_picker"], ["t"], "theme";
        Measure ["width", "measure"], ["w"], "column width";
        Wider ["wider", "zoom_in"], ["+", "="], "wider, or a larger page";
        Narrower ["narrower", "zoom_out"], ["-"], "narrower, or a smaller page";
        TogglePages ["pages", "print_preview"], ["p"], "pages or text";
        OriginalColors ["original_colors"], ["i"], "a PDF's own colors";
        ToggleFold ["fold", "details", "toggle_details", "fold_details"], ["z"],
            "fold or unfold this section";
        FoldAll ["fold_all"], ["Z"], "fold or unfold everything";
        ToggleSource ["source", "raw", "reveal_raw"], ["r"], "source";
    }
    "do" {
        CopyCode ["copy_code"], ["c"], "copy a code block";
        Edit ["edit", "editor", "open_editor"], ["E"], "open in $EDITOR";
    }
    "tabs" {
        TabNext ["tab_next", "next_tab"], ["L"], "next tab";
        TabPrev ["tab_prev", "tab_previous", "prev_tab", "previous_tab"], ["H"], "previous tab";
        TabClose ["tab_close", "close_tab"], ["x"], "close tab";
    }
    "app" {
        Help ["help"], ["?"], "keys";
        Quit ["quit"], ["q", "ctrl-c"], "quit";
    }
}

/// One key press, normalized: terminals disagree about reporting Shift
/// alongside an already shifted character, so characters never carry it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Chord {
    code: KeyCode,
    mods: KeyModifiers,
}

impl Chord {
    pub(super) fn new(code: KeyCode, mods: KeyModifiers) -> Self {
        let mods = if matches!(code, KeyCode::Char(_)) {
            mods - KeyModifiers::SHIFT
        } else {
            mods
        };
        Self { code, mods }
    }
}

/// What a sequence of key presses amounts to so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Lookup {
    Run(Action),
    /// The start of a longer binding.
    Pending,
    Unbound,
}

pub(super) struct Keymap {
    /// User bindings first, so they win.
    bindings: Vec<(Vec<Chord>, Action)>,
}

impl Keymap {
    pub(super) fn new(config: &BTreeMap<String, String>) -> Self {
        let user = config
            .iter()
            .filter_map(|(name, keys)| Some((parse_keys(keys)?, find_action(name)?)));
        let defaults = ACTIONS.iter().flat_map(|info| {
            info.keys
                .iter()
                .filter_map(|keys| Some((parse_keys(keys)?, info.action)))
        });
        Self {
            bindings: user.chain(defaults).collect(),
        }
    }

    pub(super) fn lookup(&self, pressed: &[Chord]) -> Lookup {
        if let Some((_, action)) = self.bindings.iter().find(|(keys, _)| keys == pressed) {
            return Lookup::Run(*action);
        }
        if self
            .bindings
            .iter()
            .any(|(keys, _)| keys.starts_with(pressed))
        {
            return Lookup::Pending;
        }
        Lookup::Unbound
    }
}

fn find_action(name: &str) -> Option<Action> {
    let name = name.trim().replace('-', "_");
    ACTIONS
        .iter()
        .find(|info| info.names.contains(&name.as_str()))
        .map(|info| info.action)
}

/// Parse a binding such as `ctrl-d` or `g g`.
fn parse_keys(keys: &str) -> Option<Vec<Chord>> {
    let chords: Option<Vec<Chord>> = keys.split_whitespace().map(parse_chord).collect();
    chords.filter(|chords| !chords.is_empty())
}

fn parse_chord(key: &str) -> Option<Chord> {
    let mut mods = KeyModifiers::NONE;
    let mut rest = key;
    'prefix: loop {
        for (name, modifier) in [
            ("ctrl", KeyModifiers::CONTROL),
            ("alt", KeyModifiers::ALT),
            ("shift", KeyModifiers::SHIFT),
        ] {
            if let (Some(head), Some(tail)) = (rest.get(..name.len()), rest.get(name.len()..))
                && head.eq_ignore_ascii_case(name)
                && tail.len() > 1
                && tail.starts_with(['-', '+'])
            {
                mods |= modifier;
                rest = &tail[1..];
                continue 'prefix;
            }
        }
        break;
    }
    let code = match rest.to_ascii_lowercase().as_str() {
        "space" => KeyCode::Char(' '),
        "enter" | "return" => KeyCode::Enter,
        "tab" => KeyCode::Tab,
        "esc" | "escape" => KeyCode::Esc,
        "backspace" => KeyCode::Backspace,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" | "page_up" => KeyCode::PageUp,
        "pagedown" | "page_down" => KeyCode::PageDown,
        _ => {
            let mut chars = rest.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            // "shift-g" means the character Shift produces.
            if mods.contains(KeyModifiers::SHIFT) {
                KeyCode::Char(ch.to_ascii_uppercase())
            } else {
                KeyCode::Char(ch)
            }
        }
    };
    Some(Chord::new(code, mods))
}

/// How a key is written in help and hints.
pub(super) fn key_label(keys: &str) -> String {
    keys.split_whitespace()
        .map(|key| match key {
            "up" => "\u{2191}".to_string(),
            "down" => "\u{2193}".to_string(),
            "pageup" => "pgup".to_string(),
            "pagedown" => "pgdn".to_string(),
            "backspace" => "bksp".to_string(),
            other => other.replace("ctrl-", "^"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn chord(ch: char) -> Chord {
        Chord::new(KeyCode::Char(ch), KeyModifiers::NONE)
    }

    #[test]
    fn default_keys_all_parse_and_never_collide() {
        let mut seen: HashMap<&str, Action> = HashMap::new();
        for info in ACTIONS {
            for keys in info.keys {
                assert!(parse_keys(keys).is_some(), "{keys:?} should parse");
                let clash = seen.insert(keys, info.action);
                assert!(clash.is_none(), "{keys:?} is bound twice");
            }
        }
    }

    #[test]
    fn sequences_wait_for_their_second_key() {
        let keymap = Keymap::new(&BTreeMap::new());
        assert_eq!(keymap.lookup(&[chord('g')]), Lookup::Pending);
        assert_eq!(
            keymap.lookup(&[chord('g'), chord('g')]),
            Lookup::Run(Action::Top)
        );
        assert_eq!(keymap.lookup(&[chord('g'), chord('x')]), Lookup::Unbound);
    }

    #[test]
    fn user_bindings_win_and_older_names_still_work() {
        let config = BTreeMap::from([
            ("half-down".to_string(), "j".to_string()),
            ("reveal_raw".to_string(), "ctrl-r".to_string()),
            ("nonsense".to_string(), "k".to_string()),
        ]);
        let keymap = Keymap::new(&config);
        assert_eq!(keymap.lookup(&[chord('j')]), Lookup::Run(Action::HalfDown));
        assert_eq!(keymap.lookup(&[chord('k')]), Lookup::Run(Action::Up));
        let ctrl_r = Chord::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        assert_eq!(keymap.lookup(&[ctrl_r]), Lookup::Run(Action::ToggleSource));
    }

    #[test]
    fn shift_is_folded_into_characters() {
        let shifted = Chord::new(KeyCode::Char('G'), KeyModifiers::SHIFT);
        assert_eq!(shifted, chord('G'));
        assert_eq!(parse_chord("shift-g"), Some(chord('G')));
        assert_eq!(parse_chord("-"), Some(chord('-')));
    }
}
