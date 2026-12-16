//! The macOS system menu bar for the portable window.
//!
//! Winit installs an application menu (About, Hide, Quit); this appends the
//! window's own menus to it and routes a chosen item back through the event
//! loop. The command table is the same one the painted bar uses on other
//! platforms, so the two can never drift apart.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{ClassType, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSEventModifierFlags, NSMenu, NSMenuItem, NSStatusBar, NSStatusBarButton,
    NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{MainThreadMarker, NSString};
use winit::event_loop::EventLoopProxy;

use crate::UserEvent;
use crate::config::{Binding, Shortcuts};
use crate::menu::{self, Entry, Row};
use crate::sessions::PastSession;

thread_local! {
    /// The proxy the menu callbacks post through. Menus live on the main
    /// thread, so a thread-local is enough and avoids asking the proxy to be
    /// shareable across threads.
    static PROXY: RefCell<Option<EventLoopProxy<UserEvent>>> = const { RefCell::new(None) };
    /// AppKit holds menu targets unretained, so the instance has to outlive the
    /// menus that point at it.
    static TARGET: RefCell<Option<Retained<MenuTarget>>> = const { RefCell::new(None) };
}

static INSTALLED: AtomicBool = AtomicBool::new(false);
/// The menu tag of `Show Attention`, so a click on the menu-bar item opens it.
static ATTENTION_TAG: AtomicI64 = AtomicI64::new(0);
/// The last attention count drawn on the dock and menu-bar item.
static ATTENTION_COUNT: AtomicU32 = AtomicU32::new(u32::MAX);
thread_local! {
    /// The menu-bar item, kept alive for the process lifetime (main thread).
    static STATUS_ITEM: RefCell<Option<Retained<NSStatusItem>>> = const { RefCell::new(None) };
}

thread_local! {
    /// The Sessions submenu, kept so a scan can refill it after install.
    static SESSIONS_SUBMENU: RefCell<Option<Retained<NSMenu>>> = const { RefCell::new(None) };
}

define_class!(
    /// Receives every menu choice. The item's tag says which entry it is.
    #[unsafe(super(NSObject))]
    struct MenuTarget;

    impl MenuTarget {
        #[unsafe(method(berthMenuAction:))]
        fn menu_action(&self, sender: &NSMenuItem) {
            let tag = sender.tag();
            PROXY.with(|proxy| {
                if let Some(proxy) = &*proxy.borrow() {
                    let _ = proxy.send_event(UserEvent::Menu { tag });
                }
            });
        }

        #[unsafe(method(berthStatusAction:))]
        fn status_action(&self, _sender: &NSStatusBarButton) {
            let tag = ATTENTION_TAG.load(Ordering::SeqCst) as isize;
            PROXY.with(|proxy| {
                if let Some(proxy) = &*proxy.borrow() {
                    let _ = proxy.send_event(UserEvent::Menu { tag });
                }
            });
        }
    }
);

/// Add Berth's menus to the system menu bar. Safe to call more than once: only
/// the first call builds anything.
pub fn install(proxy: &EventLoopProxy<UserEvent>, shortcuts: &Shortcuts, sessions: &[PastSession]) {
    if INSTALLED.load(Ordering::SeqCst) {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("berth-gui: menu: not on the main thread");
        return;
    };
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    PROXY.with(|cell| *cell.borrow_mut() = Some(proxy.clone()));
    let app = NSApplication::sharedApplication(mtm);
    let menubar = match app.mainMenu() {
        Some(menu) => menu,
        None => {
            let menu = NSMenu::new(mtm);
            app.setMainMenu(Some(&menu));
            menu
        }
    };

    let target: Retained<MenuTarget> = unsafe { msg_send![MenuTarget::class(), new] };
    // SAFETY: every `Message` type may be reinterpreted as `AnyObject`, and the
    // retained instance is kept alive in `TARGET` for the process lifetime.
    let target_ref: &AnyObject = unsafe { &*(Retained::as_ptr(&target) as *const AnyObject) };

    // The app menu holds the real Quit; our own menus skip it. Without one we
    // have to keep Quit somewhere or the app has no way out.
    let app_quit = menubar.itemAtIndex(0).and_then(|item| item.submenu());
    let include_quit = app_quit.is_none();

    for (index, title) in menu::TITLES.iter().enumerate() {
        let rows = visible_rows(&menu::rows(index, sessions), include_quit);
        let top = NSMenuItem::new(mtm);
        let name = NSString::from_str(title);
        top.setTitle(&name);
        let submenu = NSMenu::new(mtm);
        submenu.setTitle(&name);
        for (row, entry) in &rows {
            if matches!(entry, Row::Entry(Entry::Separator)) {
                submenu.addItem(&NSMenuItem::separatorItem(mtm));
                continue;
            }
            let label = NSString::from_str(&entry.label(sessions));
            let equivalent = entry.chord(shortcuts).as_deref().and_then(key_equivalent);
            let key = equivalent
                .as_ref()
                .map(|(key, _)| key.as_str())
                .unwrap_or("");
            let item = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    mtm.alloc(),
                    &label,
                    Some(sel!(berthMenuAction:)),
                    &NSString::from_str(key),
                )
            };
            if let Some((_, mask)) = equivalent {
                item.setKeyEquivalentModifierMask(mask);
            }
            unsafe { item.setTarget(Some(target_ref)) };
            item.setTag(menu::tag(index, *row));
            if matches!(entry, Row::Empty(_)) {
                item.setEnabled(false);
            }
            submenu.addItem(&item);
        }
        if index == menu::SESSIONS {
            SESSIONS_SUBMENU.with(|cell| *cell.borrow_mut() = Some(submenu.clone()));
        }
        top.setSubmenu(Some(&submenu));
        menubar.addItem(&top);
    }

    if std::env::var_os("BERTH_TRACE").is_some() {
        let titles: Vec<String> = (0..menubar.numberOfItems())
            .filter_map(|index| menubar.itemAtIndex(index))
            .map(|item| item.title().to_string())
            .collect();
        eprintln!(
            "berth-gui: menu: {} items in the system menu bar: {}",
            menubar.numberOfItems(),
            titles.join(", ")
        );
    }

    // Winit's app menu Quit ends the process without saving the session. Point
    // it at our own Quit entry so it goes through the normal save-and-exit path.
    if let Some(app_menu) = app_quit
        && let Some(quit_row) = menu::entries(0)
            .iter()
            .position(|entry| matches!(entry, Entry::Quit))
    {
        for index in 0..app_menu.numberOfItems() {
            if let Some(item) = app_menu.itemAtIndex(index)
                && item.action() == Some(sel!(terminate:))
            {
                unsafe { item.setAction(Some(sel!(berthMenuAction:))) };
                unsafe { item.setTarget(Some(target_ref)) };
                item.setTag(menu::tag(0, quit_row));
            }
        }
    }

    // A menu-bar item that shows the attention count and opens the panel.
    let view_index = menu::TITLES
        .iter()
        .position(|title| *title == "View")
        .unwrap_or(4);
    if let Some((row_index, _)) =
        menu::rows(view_index, sessions)
            .iter()
            .enumerate()
            .find(|(_, row)| {
                matches!(
                    row,
                    Row::Entry(Entry::Action(crate::config::Action::ShowAttention))
                )
            })
    {
        ATTENTION_TAG.store(menu::tag(view_index, row_index) as i64, Ordering::SeqCst);
    }
    let status = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    let title = NSString::from_str("Berth");
    if let Some(button) = status.button(mtm) {
        button.setTitle(&title);
        unsafe {
            button.setAction(Some(sel!(berthStatusAction:)));
            button.setTarget(Some(target_ref));
        }
    }
    STATUS_ITEM.with(|cell| *cell.borrow_mut() = Some(status));
    ATTENTION_COUNT.store(u32::MAX, Ordering::SeqCst);

    TARGET.with(|cell| *cell.borrow_mut() = Some(target));
}

/// Mirror the unacknowledged attention count onto the dock badge and the
/// menu-bar item. Called from the event loop's main thread; a no-op when the
/// count has not changed.
pub fn set_attention(count: u32) {
    if ATTENTION_COUNT.swap(count, Ordering::SeqCst) == count {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let label = if count == 0 {
        "Berth".to_string()
    } else {
        format!("● {count}")
    };
    STATUS_ITEM.with(|cell| {
        if let Some(item) = cell.borrow().as_ref()
            && let Some(button) = item.button(mtm)
        {
            button.setTitle(&NSString::from_str(&label));
        }
    });
    let app = NSApplication::sharedApplication(mtm);
    let badge = if count == 0 {
        None
    } else {
        Some(NSString::from_str(&count.to_string()))
    };
    app.dockTile().setBadgeLabel(badge.as_deref());
}

/// Refill the Sessions submenu after a scan. Called from the window's event
/// loop, which is the thread the menu belongs to.
pub fn set_sessions(sessions: &[PastSession]) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    SESSIONS_SUBMENU.with(|cell| {
        let Some(submenu) = cell.borrow().clone() else {
            return;
        };
        fill_session_rows(&submenu, mtm, sessions);
    });
}

fn fill_session_rows(submenu: &NSMenu, mtm: MainThreadMarker, sessions: &[PastSession]) {
    let Some(target) = TARGET.with(|cell| cell.borrow().clone()) else {
        return;
    };
    let target_ref: &AnyObject = unsafe { &*(Retained::as_ptr(&target) as *const AnyObject) };
    submenu.removeAllItems();
    for (row, entry) in menu::rows(menu::SESSIONS, sessions).iter().enumerate() {
        let label = NSString::from_str(&entry.label(sessions));
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                mtm.alloc(),
                &label,
                Some(sel!(berthMenuAction:)),
                &NSString::from_str(""),
            )
        };
        unsafe { item.setTarget(Some(target_ref)) };
        item.setTag(menu::tag(menu::SESSIONS, row));
        if matches!(entry, Row::Empty(_)) {
            item.setEnabled(false);
        }
        submenu.addItem(&item);
    }
}

/// Turn a config chord (`cmd+shift+]`) into an AppKit key equivalent and
/// modifier mask, so the system menu bar displays the same shortcut the chord
/// table runs. Returns `None` when the chord has no modifier at all: a bare
/// character as a menu key equivalent would swallow ordinary typing.
fn key_equivalent(chord: &str) -> Option<(String, NSEventModifierFlags)> {
    let binding = Binding::parse(chord)?;
    let key = match binding.key.as_str() {
        "up" => "\u{F700}".to_string(),
        "down" => "\u{F701}".to_string(),
        "left" => "\u{F702}".to_string(),
        "right" => "\u{F703}".to_string(),
        "home" => "\u{F729}".to_string(),
        "end" => "\u{F72B}".to_string(),
        "pageup" => "\u{F72C}".to_string(),
        "pagedown" => "\u{F72D}".to_string(),
        "enter" | "return" => "\r".to_string(),
        "tab" => "\t".to_string(),
        "escape" | "esc" => "\u{1b}".to_string(),
        "space" => " ".to_string(),
        "backspace" => "\u{8}".to_string(),
        "delete" => "\u{7f}".to_string(),
        other => {
            let f = other
                .strip_prefix('f')
                .and_then(|n| n.parse::<u8>().ok())
                .filter(|n| (1..=12).contains(n));
            if let Some(n) = f {
                char::from_u32(0xF704 + u32::from(n) - 1)?.to_string()
            } else if other.chars().count() == 1 {
                other.to_string()
            } else {
                return None;
            }
        }
    };
    let mut mask = NSEventModifierFlags::empty();
    if binding.cmd {
        mask |= NSEventModifierFlags::Command;
    }
    if binding.shift {
        mask |= NSEventModifierFlags::Shift;
    }
    if binding.alt {
        mask |= NSEventModifierFlags::Option;
    }
    if binding.ctrl {
        mask |= NSEventModifierFlags::Control;
    }
    if mask.is_empty() {
        return None;
    }
    Some((key, mask))
}

/// The rows to show, with a trailing separator trimmed and Quit optionally
/// removed. The original row index is kept so the tag still resolves.
fn visible_rows(rows: &[Row], include_quit: bool) -> Vec<(usize, Row)> {
    fn is_separator(row: &Row) -> bool {
        matches!(row, Row::Entry(Entry::Separator))
    }
    let visible: Vec<(usize, Row)> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| include_quit || !matches!(row, Row::Entry(Entry::Quit)))
        .map(|(row, entry)| (row, *entry))
        .collect();
    let start = visible
        .iter()
        .position(|(_, row)| !is_separator(row))
        .unwrap_or(0);
    let end = visible
        .iter()
        .rposition(|(_, row)| !is_separator(row))
        .map(|index| index + 1)
        .unwrap_or(0);
    visible[start..end].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_the_berth_menu_when_quit_is_in_the_app_menu_then_it_is_dropped_with_the_trailer() {
        let rows = visible_rows(&menu::rows(0, &[]), false);
        assert!(rows.iter().all(|(_, row)| *row != Row::Entry(Entry::Quit)));
        assert_eq!(
            rows.last().map(|(_, row)| *row),
            Some(Row::Entry(Entry::Action(crate::config::Action::Settings)))
        );
        assert!(
            rows.iter()
                .all(|(_, row)| *row != Row::Entry(Entry::Separator))
        );
    }

    #[test]
    fn given_the_menu_target_when_its_class_loads_then_every_action_selector_matches() {
        let _ = MenuTarget::class();
    }

    #[test]
    fn given_no_app_menu_then_our_menus_keep_quit() {
        let rows = visible_rows(&menu::rows(0, &[]), true);
        assert!(rows.iter().any(|(_, row)| *row == Row::Entry(Entry::Quit)));
    }

    #[test]
    fn given_a_config_chord_then_it_becomes_an_appkit_key_equivalent() {
        let (key, mask) = key_equivalent("cmd+shift+]").expect("a chord");
        assert_eq!(key, "]");
        assert!(mask.contains(NSEventModifierFlags::Command));
        assert!(mask.contains(NSEventModifierFlags::Shift));
        assert!(!mask.contains(NSEventModifierFlags::Option));
    }

    #[test]
    fn given_named_keys_then_they_map_to_appkit_function_keys() {
        assert_eq!(key_equivalent("cmd+opt+left").expect("left").0, "\u{F702}");
        assert_eq!(key_equivalent("cmd+shift+enter").expect("enter").0, "\r");
        assert_eq!(key_equivalent("cmd+f5").expect("f5").0, "\u{F708}");
    }

    #[test]
    fn given_a_bare_key_then_no_menu_equivalent_is_installed() {
        assert!(key_equivalent("f1").is_none());
        assert!(key_equivalent("").is_none());
    }

    #[test]
    fn given_a_row_then_its_tag_round_trips_to_the_same_entry() {
        for menu_index in 0..menu::TITLES.len() {
            for (row, entry) in menu::entries(menu_index).iter().enumerate() {
                assert_eq!(
                    menu::entry_for_tag(menu::tag(menu_index, row)),
                    Some(*entry)
                );
            }
        }
    }
}
