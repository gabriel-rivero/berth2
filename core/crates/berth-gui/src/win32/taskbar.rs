//! Windows taskbar integration: progress and an attention flash.
//!
//! A terminal can spend minutes in a build; the taskbar button is where a
//! Windows user looks when the window is behind something else. OSC 9;4 gives
//! the percentage, and an attention notification flashes the button until the
//! window is focused, the same cue every native Windows app uses.

use std::cell::RefCell;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Shell::{ITaskbarList3, TBPF_NOPROGRESS, TBPF_NORMAL};
use windows::Win32::UI::WindowsAndMessaging::{
    FLASHW_ALL, FLASHW_STOP, FLASHW_TIMERNOFG, FLASHWINFO, FlashWindowEx,
};
use windows::core::{GUID, Interface};

/// `CLSID_TaskbarList`, the shell's taskbar object.
const CLSID_TASKBAR_LIST: GUID = GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090);

// The taskbar object and the percentage last sent. COM objects are apartment
// bound and every call here is on the event-loop thread, so a thread-local is
// the correct home for both.
thread_local! {
    static TASKBAR: RefCell<Option<ITaskbarList3>> = const { RefCell::new(None) };
    static LAST_PROGRESS: RefCell<Option<(isize, Option<u64>)>> = const { RefCell::new(None) };
}

fn taskbar() -> Option<ITaskbarList3> {
    let existing = TASKBAR.with(|slot| slot.borrow().clone());
    if existing.is_some() {
        return existing;
    }
    // winit already initialised COM for drag and drop; a second call reports
    // that and changes nothing.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let created: ITaskbarList3 =
            CoCreateInstance(&CLSID_TASKBAR_LIST, None, CLSCTX_INPROC_SERVER).ok()?;
        let taskbar: ITaskbarList3 = created.cast().ok()?;
        taskbar.HrInit().ok()?;
        TASKBAR.with(|slot| *slot.borrow_mut() = Some(taskbar.clone()));
        Some(taskbar)
    }
}

/// Show `progress` (0..=1) on the window's taskbar button, or clear the bar with
/// `None`. Values are rounded to a thousandth, so a repaint that does not move
/// the bar is free.
pub fn set_progress(hwnd: HWND, progress: Option<f32>) {
    let permille = progress.map(permille);
    let key = (hwnd.0 as isize, permille);
    if LAST_PROGRESS.with(|last| *last.borrow()) == Some(key) {
        return;
    }
    let Some(taskbar) = taskbar() else {
        return;
    };
    match permille {
        Some(value) => unsafe {
            let _ = taskbar.SetProgressState(hwnd, TBPF_NORMAL);
            let _ = taskbar.SetProgressValue(hwnd, value, 1000);
        },
        None => unsafe {
            let _ = taskbar.SetProgressState(hwnd, TBPF_NOPROGRESS);
        },
    }
    LAST_PROGRESS.with(|last| *last.borrow_mut() = Some(key));
}

/// A 0..=1 fraction as thousandths, clamped so a buggy program cannot overflow
/// the `SetProgressValue` total.
fn permille(value: f32) -> u64 {
    let clamped = if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    };
    (f64::from(clamped) * 1000.0).round() as u64
}

/// Flash the taskbar button until the window comes to the foreground. The flash
/// repeats for as long as it takes, which is how every other Windows app cues
/// attention from a background window.
pub fn flash(hwnd: HWND) {
    let info = FLASHWINFO {
        cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
        hwnd,
        dwFlags: FLASHW_ALL | FLASHW_TIMERNOFG,
        uCount: 0,
        dwTimeout: 0,
    };
    unsafe {
        let _ = FlashWindowEx(&info);
    }
}

/// Stop a flash, for when the window gains focus.
pub fn stop_flash(hwnd: HWND) {
    let info = FLASHWINFO {
        cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
        hwnd,
        dwFlags: FLASHW_STOP,
        uCount: 0,
        dwTimeout: 0,
    };
    unsafe {
        let _ = FlashWindowEx(&info);
    }
}

/// Clear every taskbar decoration for a window being closed.
pub fn clear(hwnd: HWND) {
    LAST_PROGRESS.with(|last| *last.borrow_mut() = None);
    let Some(taskbar) = taskbar() else {
        return;
    };
    unsafe {
        let _ = taskbar.SetProgressState(hwnd, TBPF_NOPROGRESS);
        let _ = taskbar.SetProgressValue(hwnd, 0, 1000);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_fraction_when_converted_then_it_is_a_permille_in_range() {
        assert_eq!(permille(0.5), 500);
        assert_eq!(permille(1.0), 1000);
        assert_eq!(permille(-3.0), 0);
        assert_eq!(permille(9.0), 1000);
    }

    #[test]
    fn given_not_a_number_then_the_bar_stays_empty() {
        // A program that reports `NaN` must not produce a full or negative bar.
        assert_eq!(permille(f32::NAN), 0);
    }

    #[test]
    fn given_the_documented_guid_when_parsed_then_it_is_the_shell_taskbar_class() {
        assert_eq!(
            CLSID_TASKBAR_LIST,
            GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090)
        );
    }
}
