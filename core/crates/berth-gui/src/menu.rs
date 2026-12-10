//! The window's menu bar: the titles and what each one drops down.
//!
//! The portable window paints its bar into the frame instead of borrowing a
//! platform menu, so the same code works on macOS, Linux and Windows. Choosing
//! an entry runs the same command the chord table would, so the two can never
//! drift apart.
//!
//! Rows are either a configurable [`Action`] (its chord comes from the shortcut
//! table and is shown beside the label) or a fixed [`Command`] that has no
//! settings entry (copy, window management, help links). The Sessions menu is
//! the one menu whose rows come from disk instead of a table.

use crate::config::{Action, Shortcuts};
use crate::keys::Command;
use crate::sessions::PastSession;

/// What choosing a row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Entry {
    Action(Action),
    /// A command outside the shortcut table: its chord, if any, is fixed.
    Command(Command),
    Quit,
    /// A spacer between groups; it is not selectable.
    Separator,
}

/// The index of the menu whose rows are read from disk, not from a table.
pub const SESSIONS: usize = 6;

/// The titles, in bar order.
pub const TITLES: [&str; 8] = [
    "Berth", "File", "Edit", "Terminal", "View", "Window", "Sessions", "Help",
];

/// A dropdown row: a fixed table entry, a session row that only exists in this
/// run, or a dim row that says the list is empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Entry(Entry),
    Session(usize),
    Empty(&'static str),
}

impl Row {
    pub fn selectable(self) -> bool {
        !matches!(self, Self::Empty(_)) && !matches!(self, Self::Entry(Entry::Separator))
    }

    /// The row's label; empty for a separator.
    pub fn label(self, sessions: &[PastSession]) -> String {
        match self {
            Self::Entry(entry) => entry.label().to_string(),
            Self::Session(index) => sessions
                .get(index)
                .map(PastSession::menu_label)
                .unwrap_or_default(),
            Self::Empty(label) => label.to_string(),
        }
    }

    pub fn chord(self, shortcuts: &Shortcuts) -> Option<String> {
        match self {
            Self::Entry(entry) => entry.chord(shortcuts),
            _ => None,
        }
    }
}

const BERTH: &[Entry] = &[
    Entry::Action(Action::Settings),
    Entry::Separator,
    Entry::Quit,
];

const FILE: &[Entry] = &[
    Entry::Action(Action::NewWindow),
    Entry::Action(Action::NewWorkspace),
    Entry::Separator,
    Entry::Action(Action::CloseTab),
    Entry::Command(Command::CloseWorkspace),
    Entry::Separator,
    Entry::Action(Action::Palette),
];

const EDIT: &[Entry] = &[
    Entry::Command(Command::Copy),
    Entry::Command(Command::Paste),
    Entry::Separator,
    Entry::Action(Action::Search),
    Entry::Action(Action::PasteHistory),
    Entry::Separator,
    Entry::Action(Action::CopyMode),
];

const TERMINAL: &[Entry] = &[
    Entry::Action(Action::NewTab),
    Entry::Action(Action::SplitRight),
    Entry::Action(Action::SplitDown),
    Entry::Separator,
    Entry::Action(Action::NextTab),
    Entry::Action(Action::PreviousTab),
    Entry::Action(Action::NextPane),
    Entry::Action(Action::PreviousPane),
    Entry::Separator,
    Entry::Action(Action::TogglePaneZoom),
    Entry::Action(Action::ToggleBroadcast),
    Entry::Action(Action::DuplicateTab),
    Entry::Action(Action::RestartTab),
    Entry::Separator,
    Entry::Action(Action::QuickTerminal),
];

const VIEW: &[Entry] = &[
    Entry::Action(Action::ToggleSidebar),
    Entry::Action(Action::SidebarFilter),
    Entry::Separator,
    Entry::Action(Action::FocusLeft),
    Entry::Action(Action::FocusRight),
    Entry::Action(Action::FocusUp),
    Entry::Action(Action::FocusDown),
    Entry::Separator,
    Entry::Action(Action::ZoomIn),
    Entry::Action(Action::ZoomOut),
    Entry::Action(Action::ZoomReset),
    Entry::Separator,
    Entry::Action(Action::ShowInbox),
    Entry::Action(Action::ShowAttention),
    Entry::Action(Action::JumpAttention),
];

const WINDOW: &[Entry] = &[
    Entry::Action(Action::NextWindow),
    Entry::Separator,
    Entry::Command(Command::Minimize),
    Entry::Command(Command::ToggleFullscreen),
    Entry::Separator,
    Entry::Command(Command::CloseWindow),
];

const HELP: &[Entry] = &[
    Entry::Command(Command::OpenDocs),
    Entry::Command(Command::OpenIssues),
];

/// The entries of the menu at `menu`, or an empty slice for an unknown index.
pub fn entries(menu: usize) -> &'static [Entry] {
    match menu {
        0 => BERTH,
        1 => FILE,
        2 => EDIT,
        3 => TERMINAL,
        4 => VIEW,
        5 => WINDOW,
        7 => HELP,
        _ => &[],
    }
}

/// The rows of `menu`: the table for most menus, the scanned sessions for
/// [`SESSIONS`]. An empty scan still gets a row so the menu explains itself.
pub fn rows(menu: usize, sessions: &[PastSession]) -> Vec<Row> {
    if menu == SESSIONS {
        if sessions.is_empty() {
            return vec![Row::Empty("No sessions found")];
        }
        return (0..sessions.len()).map(Row::Session).collect();
    }
    entries(menu).iter().copied().map(Row::Entry).collect()
}

/// The index a Sessions tag names, or `None` for any other menu's tag.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub fn session_index(tag: isize) -> Option<usize> {
    let tag = usize::try_from(tag).ok()?;
    (tag / 100 == SESSIONS).then_some(tag % 100)
}

/// Encode a menu row as a menu item tag: the menu index and row in one number.
/// Both native menu bars use it, so a choice always resolves the same way.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub fn tag(menu: usize, row: usize) -> isize {
    (menu * 100 + row) as isize
}

/// The entry a tag refers to, or `None` for a tag this window never created.
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub fn entry_for_tag(tag: isize) -> Option<Entry> {
    let tag = usize::try_from(tag).ok()?;
    entries(tag / 100).get(tag % 100).copied()
}

impl Entry {
    /// The row's label; empty for a separator.
    pub fn label(self) -> &'static str {
        match self {
            Self::Action(action) => action.label(),
            Self::Command(command) => command.label(),
            Self::Quit => "Quit Berth",
            Self::Separator => "",
        }
    }

    /// The chord to show beside the label, in config spelling. Actions read the
    /// user's shortcut table; fixed commands carry their own.
    pub fn chord(self, shortcuts: &Shortcuts) -> Option<String> {
        match self {
            Self::Action(action) => {
                let chord = shortcuts.label(action);
                (!chord.is_empty() && chord != "unbound").then_some(chord)
            }
            Self::Command(command) => command.chord().map(str::to_string),
            _ => None,
        }
    }
}

/// The next selectable row from `from`, stepping by `delta` and wrapping.
/// Returns `from` when nothing is selectable.
pub fn step_rows(rows: &[Row], from: usize, delta: i32) -> usize {
    let len = rows.len();
    if len == 0 {
        return 0;
    }
    let mut index = from as i32;
    for _ in 0..len {
        index = (index + delta).rem_euclid(len as i32);
        if rows[index as usize].selectable() {
            return index as usize;
        }
    }
    from.min(len - 1)
}

/// The first selectable row, for when a menu opens.
pub fn first_selectable_row(rows: &[Row]) -> usize {
    rows.iter().position(|row| row.selectable()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcuts() -> Shortcuts {
        Shortcuts::build(&std::collections::HashMap::new())
    }

    fn session(id: &str, updated: u64) -> PastSession {
        PastSession {
            harness: crate::sessions::Harness::Claude,
            id: id.to_string(),
            directory: "/tmp".to_string(),
            title: "work".to_string(),
            updated,
        }
    }

    #[test]
    fn given_every_title_then_it_has_at_least_one_selectable_row() {
        let sessions = [session("abc", 0)];
        for (index, title) in TITLES.iter().enumerate() {
            let rows = rows(index, &sessions);
            assert!(!rows.is_empty(), "{title} has no rows");
            assert!(
                rows.iter().any(|row| row.selectable()),
                "{title} has nothing to choose"
            );
        }
    }

    #[test]
    fn given_no_sessions_then_the_menu_says_so_and_is_not_selectable() {
        let rows = rows(SESSIONS, &[]);
        assert_eq!(rows, vec![Row::Empty("No sessions found")]);
        assert!(!rows[0].selectable());
    }

    #[test]
    fn given_sessions_then_each_row_names_one() {
        let sessions = [session("new", 2), session("old", 1)];
        let rows = rows(SESSIONS, &sessions);
        assert_eq!(rows, vec![Row::Session(0), Row::Session(1)]);
        assert!(rows[1].label(&sessions).contains("claude"));
    }

    #[test]
    fn given_a_sessions_tag_then_only_that_menu_resolves_to_an_index() {
        assert_eq!(session_index(tag(SESSIONS, 3)), Some(3));
        assert_eq!(session_index(tag(3, 3)), None);
    }

    #[test]
    fn given_an_action_row_then_its_chord_comes_from_the_shortcut_table() {
        let shortcuts = shortcuts();
        let entry = Entry::Action(Action::SplitRight);
        assert_eq!(
            entry.chord(&shortcuts).as_deref(),
            Some(shortcuts.label(Action::SplitRight).as_str())
        );
        assert_eq!(Entry::Separator.chord(&shortcuts), None);
    }

    #[test]
    fn given_a_fixed_command_then_it_can_still_show_a_chord() {
        assert_eq!(
            Entry::Command(Command::Copy).chord(&shortcuts()).as_deref(),
            Command::Copy.chord()
        );
    }

    #[test]
    fn given_a_separator_when_stepping_then_it_is_skipped() {
        let rows = [
            Row::Entry(Entry::Action(Action::NewTab)),
            Row::Entry(Entry::Separator),
            Row::Entry(Entry::Action(Action::CloseTab)),
        ];
        assert_eq!(step_rows(&rows, 0, 1), 2);
        assert_eq!(step_rows(&rows, 2, 1), 0);
        assert_eq!(step_rows(&rows, 0, -1), 2);
    }

    #[test]
    fn given_a_menu_that_starts_with_a_separator_then_the_first_choice_skips_it() {
        let rows = [
            Row::Entry(Entry::Separator),
            Row::Entry(Entry::Action(Action::NewTab)),
        ];
        assert_eq!(first_selectable_row(&rows), 1);
    }

    #[test]
    fn given_the_quit_entry_then_it_is_selectable_and_has_a_label() {
        assert_eq!(Entry::Quit.label(), "Quit Berth");
        assert!(Row::Entry(Entry::Quit).selectable());
        assert!(!Row::Entry(Entry::Separator).selectable());
    }

    #[test]
    fn given_a_menu_row_then_its_tag_resolves_back_to_the_entry() {
        for menu in 0..TITLES.len() {
            for (row, entry) in entries(menu).iter().enumerate() {
                assert_eq!(entry_for_tag(tag(menu, row)), Some(*entry));
            }
        }
        assert_eq!(entry_for_tag(-1), None);
        assert_eq!(entry_for_tag(tag(9, 0)), None);
    }
}
