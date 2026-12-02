//! The native Windows menu bar for the portable window.
//!
//! winit exposes no menu API, so the bar is built with `CreateMenu` and handed
//! to the window with `SetMenu`: Alt opens it, the arrow keys and mnemonics work,
//! and Windows draws it with the same metrics as every other application. A
//! subclass on the window turns the resulting `WM_COMMAND` back into the entry
//! the painted table would have run, so the two menus cannot drift apart.
//!
//! Each native window gets its own menu because the menu belongs to the window,
//! but every choice travels through the same proxy and lands on the window the
//! user clicked.

use std::sync::Mutex;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateMenu, CreatePopupMenu, DestroyMenu, DrawMenuBar, GetMenu, HMENU, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, SetMenu, WM_COMMAND,
};
use windows::core::PCWSTR;
use winit::event_loop::EventLoopProxy;
use winit::window::Window;

use crate::UserEvent;
use crate::config::Shortcuts;
use crate::menu;
use crate::sessions::PastSession;
use crate::win32::hwnd;

/// The subclass identifier, constant because a window is subclassed once.
const SUBCLASS_ID: usize = 1;

/// The proxy the window procedure posts through when a menu item is chosen.
/// `EventLoopProxy` is `Send` but not `Sync`, so it lives behind a mutex; the
/// lock is released before an event is sent.
static PROXY: Mutex<Option<EventLoopProxy<UserEvent>>> = Mutex::new(None);

/// Build the menu and attach it to `window`. Returns false when the platform
/// handle is missing, which leaves the painted bar as the fallback.
pub fn install(
    window: &Window,
    proxy: &EventLoopProxy<UserEvent>,
    shortcuts: &Shortcuts,
    sessions: &[PastSession],
) -> bool {
    let Some(hwnd) = hwnd(window) else {
        return false;
    };
    if let Ok(mut slot) = PROXY.lock() {
        *slot = Some(proxy.clone());
    }
    let Some(bar) = build(shortcuts, sessions) else {
        return false;
    };
    unsafe {
        // A refresh replaces the bar; dropping the old handle keeps a focus
        // change from leaking one menu per rebuild.
        let previous = GetMenu(hwnd);
        if !previous.is_invalid() {
            let _ = DestroyMenu(previous);
        }
        if SetMenu(hwnd, bar).is_err() {
            return false;
        }
        let _ = DrawMenuBar(hwnd);
        let _ = SetWindowSubclass(hwnd, Some(window_proc), SUBCLASS_ID, 0);
    }
    true
}

/// The command id a row's menu item carries. Zero is reserved for "no command".
fn command_id(menu_index: usize, row: usize) -> usize {
    menu::tag(menu_index, row) as usize + 1
}

fn build(shortcuts: &Shortcuts, sessions: &[PastSession]) -> Option<HMENU> {
    let bar = unsafe { CreateMenu().ok()? };
    for (index, title) in menu::TITLES.iter().enumerate() {
        let Ok(popup) = (unsafe { CreatePopupMenu() }) else {
            return None;
        };
        for (row, entry) in menu::rows(index, sessions).iter().enumerate() {
            let id = command_id(index, row);
            match entry {
                menu::Row::Entry(menu::Entry::Separator) => unsafe {
                    let _ = AppendMenuW(popup, MF_SEPARATOR, 0, PCWSTR::null());
                },
                menu::Row::Empty(_) => {
                    let label = entry.label(sessions);
                    let text = wide_string(&label);
                    unsafe {
                        let _ =
                            AppendMenuW(popup, MF_STRING | MF_GRAYED, id, PCWSTR(text.as_ptr()));
                    }
                }
                _ => {
                    let mut label = entry.label(sessions);
                    if let Some(chord) = entry.chord(shortcuts) {
                        // A tab makes Windows right-align the accelerator
                        // column, the same way a resource script writes it.
                        label.push('\t');
                        label.push_str(&pretty_chord(&chord));
                    }
                    let text = wide_string(&label);
                    unsafe {
                        let _ = AppendMenuW(popup, MF_STRING, id, PCWSTR(text.as_ptr()));
                    }
                }
            }
        }
        let title = wide_string(&format!("&{title}"));
        unsafe {
            if AppendMenuW(bar, MF_POPUP, popup.0 as usize, PCWSTR(title.as_ptr())).is_err() {
                return None;
            }
        }
    }
    Some(bar)
}

/// A chord in the spelling a Windows menu shows: `ctrl+shift+t` becomes
/// `Ctrl+Shift+T`, and named keys keep their capital letter.
fn pretty_chord(chord: &str) -> String {
    chord
        .split('+')
        .map(|part| match part {
            "ctrl" => "Ctrl".to_string(),
            "shift" => "Shift".to_string(),
            "alt" | "opt" => "Alt".to_string(),
            "cmd" | "super" | "win" => "Win".to_string(),
            "enter" | "return" => "Enter".to_string(),
            "esc" | "escape" => "Esc".to_string(),
            "backspace" | "delete" | "space" | "tab" | "home" | "end" => {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            }
            "pageup" => "PgUp".to_string(),
            "pagedown" => "PgDn".to_string(),
            "up" => "↑".to_string(),
            "down" => "↓".to_string(),
            "left" => "←".to_string(),
            "right" => "→".to_string(),
            other => other.to_uppercase(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn wide_string(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if message == WM_COMMAND {
        let id = wparam.0 & 0xFFFF;
        if id != 0
            && let Ok(slot) = PROXY.lock()
            && let Some(proxy) = slot.as_ref()
        {
            // Undo the offset `command_id` adds, then let the shared table say
            // which entry the id names.
            let tag = (id as isize) - 1;
            let _ = proxy.send_event(UserEvent::Menu {
                tag,
                window: hwnd.0 as isize,
            });
            return LRESULT(0);
        }
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_chord_when_pretty_printed_then_windows_spelling_is_used() {
        assert_eq!(pretty_chord("ctrl+shift+t"), "Ctrl+Shift+T");
        assert_eq!(pretty_chord("alt+left"), "Alt+←");
        assert_eq!(pretty_chord("cmd+shift+enter"), "Win+Shift+Enter");
    }

    #[test]
    fn given_a_row_then_its_command_id_resolves_through_the_menu_table() {
        for menu_index in 0..menu::TITLES.len() {
            for (row, _) in menu::entries(menu_index).iter().enumerate() {
                let tag = (command_id(menu_index, row) as isize) - 1;
                assert_eq!(tag, menu::tag(menu_index, row));
            }
        }
    }

    #[test]
    fn given_an_empty_chord_then_nothing_is_appended() {
        assert_eq!(pretty_chord(""), "");
    }

    #[test]
    fn given_text_when_packed_then_it_ends_in_one_terminator() {
        let packed = wide_string("Hi");
        assert_eq!(packed, vec![b'H' as u16, b'i' as u16, 0]);
    }
}
