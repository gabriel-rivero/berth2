//! The Windows taskbar jump list: the menu on the taskbar button's right-click.
//!
//! Two entries, both of them the CLI rather than a second GUI: a second launch
//! finds the live endpoint and exits, so the tasks are `berth window new` and
//! `berth window quick`. The icon comes from the GUI executable, which is the
//! one that carries the icon resource.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PROPERTYKEY};
use windows::Win32::UI::Shell::{ICustomDestinationList, IShellLinkW};
use windows::core::{GUID, Interface, PCWSTR, PROPVARIANT};

use crate::log;

/// `CLSID_DestinationList`, the shell's jump-list object.
const CLSID_DESTINATION_LIST: GUID = GUID::from_u128(0x77f10cf0_3db5_4966_b520_b7c54fd35ed6);
/// `CLSID_EnumerableObjectCollection`, which gathers the tasks for `AddUserTasks`.
const CLSID_ENUMERABLE_OBJECT_COLLECTION: GUID =
    GUID::from_u128(0x2d3468c1_36a7_43b6_ac24_d3f02fd9607a);
/// `CLSID_ShellLink`, one task.
const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);
/// `PKEY_Title`, the text a jump-list task shows.
const PKEY_TITLE: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xf29f85e0_4ff9_1068_ab91_08002b27b3d9),
    pid: 2,
};

/// The tasks, in the order Windows lists them.
const TASKS: [(&str, &str); 2] = [
    ("New Window", "window new"),
    ("Quick Terminal", "window quick"),
];

/// Whether a list has been installed already. The list belongs to the app, not
/// to a window, so one attempt per process is enough.
static INSTALLED: AtomicBool = AtomicBool::new(false);

/// Replace the jump list with Berth's tasks. Best effort: a failure is logged
/// and the taskbar keeps whatever list it had.
pub fn install() {
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let Ok(gui) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = gui.parent() else {
        return;
    };
    let cli = dir.join(if cfg!(windows) { "berth.exe" } else { "berth" });
    if !cli.is_file() {
        return;
    }
    if let Err(error) = build(&cli, &gui) {
        log::line(&format!("jump list: {error}"));
    }
}

fn build(cli: &Path, gui: &Path) -> windows::core::Result<()> {
    unsafe {
        // winit already initialised COM on this thread; a second call reports
        // that and changes nothing.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let destinations: ICustomDestinationList =
            CoCreateInstance(&CLSID_DESTINATION_LIST, None, CLSCTX_INPROC_SERVER)?;
        let mut slots = 0u32;
        // The removed-destinations array is not used: Berth replaces its whole
        // list rather than merging with one the user edited.
        let _removed: IObjectArray = destinations.BeginList(&mut slots)?;
        let tasks: IObjectCollection = CoCreateInstance(
            &CLSID_ENUMERABLE_OBJECT_COLLECTION,
            None,
            CLSCTX_INPROC_SERVER,
        )?;
        for (title, arguments) in TASKS {
            let link = match task(cli, gui, title, arguments) {
                Ok(link) => link,
                Err(error) => {
                    let _ = destinations.AbortList();
                    return Err(error);
                }
            };
            if let Err(error) = tasks.AddObject(&link) {
                let _ = destinations.AbortList();
                return Err(error);
            }
        }
        let array: IObjectArray = tasks.cast()?;
        destinations.AddUserTasks(&array)?;
        destinations.CommitList()
    }
}

/// One task: run the CLI with `arguments`, shown as `title`, with the window's
/// icon.
fn task(
    cli: &Path,
    gui: &Path,
    title: &str,
    arguments: &str,
) -> windows::core::Result<IShellLinkW> {
    let cli = wide(&cli.to_string_lossy());
    let gui = wide(&gui.to_string_lossy());
    let arguments = wide(arguments);
    let description = wide(title);
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&CLSID_SHELL_LINK, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(cli.as_ptr()))?;
        link.SetArguments(PCWSTR(arguments.as_ptr()))?;
        link.SetDescription(PCWSTR(description.as_ptr()))?;
        link.SetIconLocation(PCWSTR(gui.as_ptr()), 0)?;
        // The shell shows the property-store title; the description is what a
        // tooltip reads, so both carry the same text. A shell link exposes the
        // store through QueryInterface rather than its own method.
        let store: IPropertyStore = link.cast()?;
        let value = PROPVARIANT::from(title);
        store.SetValue(&PKEY_TITLE, &value)?;
        store.Commit()?;
        Ok(link)
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_the_task_table_when_read_then_each_entry_names_a_cli_subcommand() {
        // `el` in a jump list is a shell command line, not free text: it has to
        // match a `berth` subcommand or the task opens a second window that
        // immediately exits on the busy endpoint.
        for (title, arguments) in TASKS {
            assert!(!title.is_empty());
            assert!(
                arguments.starts_with("window "),
                "{arguments} is not a window command"
            );
            let subcommand = arguments.trim_start_matches("window ");
            assert!(
                ["new", "quick"].contains(&subcommand),
                "{subcommand} is not a berth window subcommand"
            );
        }
    }

    #[test]
    fn given_text_when_packed_then_it_ends_in_one_terminator() {
        assert_eq!(wide("ab"), vec![b'a' as u16, b'b' as u16, 0]);
    }
}
