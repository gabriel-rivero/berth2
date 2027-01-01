//! Windows-only window services that winit does not expose.
//!
//! winit creates the window and pumps its messages, but it has no tray icon, no
//! native menu bar, no taskbar progress and no way to read the pointer while the
//! shell owns a drag. Each of those needs the raw `HWND`, so the code is split
//! per surface and compiled only for Windows.
//!
//! Everything here runs on the event-loop thread. The window procedure can send
//! a `UserEvent` back through [`crate::UserEvent`], which is how a tray click
//! reaches the same command table a chord does.

pub mod jumplist;
pub mod menu;
pub mod notify;
pub mod taskbar;

use windows::Win32::Foundation::HWND;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

/// The handle winit created, or `None` when the backend is not Win32.
pub fn hwnd(window: &Window) -> Option<HWND> {
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return None;
    };
    Some(HWND(win32.hwnd.get() as *mut core::ffi::c_void))
}

/// Restore a window from the taskbar and bring it to the front. winit has no
/// restore call, so a minimised window stays minimised without this.
pub fn restore_and_focus(window: &Window) {
    let Some(hwnd) = hwnd(window) else {
        return;
    };
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SW_RESTORE,
        SetForegroundWindow, ShowWindow,
    };
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if SetForegroundWindow(hwnd).as_bool() {
            return;
        }
        // The shell refuses a foreground change from a process that does not own
        // the foreground. A second launch run from a shell is exactly that case,
        // so borrow the foreground thread's input queue for the call.
        let foreground = GetForegroundWindow();
        let owner = GetWindowThreadProcessId(foreground, None);
        let current = GetCurrentThreadId();
        if owner == 0 || owner == current {
            return;
        }
        let _ = AttachThreadInput(owner, current, true);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = AttachThreadInput(owner, current, false);
    }
}

/// The monitor work area (excluding taskbar and docked app bars) in physical
/// pixels, for a window on that monitor.
pub fn work_area(window: &Window) -> Option<(i32, i32, u32, u32)> {
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    let hwnd = hwnd(window)?;
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool();
    if !ok {
        return None;
    }
    let width = (info.rcWork.right - info.rcWork.left).max(0) as u32;
    let height = (info.rcWork.bottom - info.rcWork.top).max(0) as u32;
    (width > 0 && height > 0).then_some((info.rcWork.left, info.rcWork.top, width, height))
}

/// The pointer in client coordinates, in physical pixels.
///
/// winit does not report pointer movement while the shell owns a file drag, so
/// the position at the moment of the drop is the only reliable answer to "which
/// pane did this land on". `DroppedFile` arrives after the cursor reached the
/// release point, so the system cursor still names it.
pub fn cursor_in_window(window: &Window) -> Option<(f64, f64)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let hwnd = hwnd(window)?;
    let mut point = POINT::default();
    unsafe {
        GetCursorPos(&mut point).ok()?;
        if !ScreenToClient(hwnd, &mut point).as_bool() {
            return None;
        }
    }
    Some((f64::from(point.x), f64::from(point.y)))
}
