//! Windows taskbar integration: progress, an attention badge and a flash.
//!
//! A terminal can spend minutes in a build; the taskbar button is where a
//! Windows user looks when the window is behind something else. OSC 9;4 gives
//! the percentage, an unacknowledged notification puts a count on the badge,
//! and a new one flashes the button until the window is focused.

use std::cell::RefCell;
use std::collections::HashMap;

use windows::Win32::Foundation::{BOOL, COLORREF, HANDLE, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_BITFIELDS, BITMAPV5HEADER, CLIP_DEFAULT_PRECIS, CreateBitmap,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen, CreateSolidBrush,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteDC,
    DeleteObject, DrawTextW, Ellipse, FF_DONTCARE, GetDC, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
    PS_NULL, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Shell::{ITaskbarList3, TBPF_NOPROGRESS, TBPF_NORMAL};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, FLASHW_ALL, FLASHW_STOP, FLASHW_TIMERNOFG, FLASHWINFO, FlashWindowEx,
    GetSystemMetrics, HICON, ICONINFO, SM_CXSMICON, SM_CYSMICON,
};
use windows::core::{GUID, Interface, PCWSTR, w};

/// `CLSID_TaskbarList`, the shell's taskbar object.
const CLSID_TASKBAR_LIST: GUID = GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090);

/// What one window's button last showed: its handle and the progress permille.
type ProgressKey = (isize, Option<u64>);
/// What one window's badge last showed: its handle and (count, colour).
type BadgeKey = (isize, Option<(u32, u32)>);

// The taskbar object and what each window currently shows. COM objects are
// apartment bound and every call here is on the event-loop thread, so a
// thread-local is the correct home for all of it.
thread_local! {
    static TASKBAR: RefCell<Option<ITaskbarList3>> = const { RefCell::new(None) };
    static LAST_PROGRESS: RefCell<Option<ProgressKey>> = const { RefCell::new(None) };
    static LAST_BADGE: RefCell<Option<BadgeKey>> = const { RefCell::new(None) };
    /// One generated icon per (count, colour); the shell holds the handle until
    /// it is replaced, so they are kept for the process lifetime.
    static BADGES: RefCell<HashMap<(u32, u32), HICON>> = RefCell::new(HashMap::new());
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

/// Put an unacknowledged-notification count on the window's taskbar button, or
/// clear it with `count == 0`. `rgb` is the badge colour in `0xRRGGBB` form.
pub fn set_badge(hwnd: HWND, count: u32, rgb: u32) {
    let key = (hwnd.0 as isize, (count > 0).then_some((count, rgb)));
    if LAST_BADGE.with(|last| *last.borrow()) == Some(key) {
        return;
    }
    let Some(taskbar) = taskbar() else {
        return;
    };
    unsafe {
        if count == 0 {
            let _ = taskbar.SetOverlayIcon(hwnd, HICON::default(), PCWSTR::null());
        } else if let Some(icon) = badge_icon(count, rgb) {
            let description = format!("{count} notification{}", if count == 1 { "" } else { "s" });
            let text = wide(&description);
            let _ = taskbar.SetOverlayIcon(hwnd, icon, PCWSTR(text.as_ptr()));
        }
    }
    LAST_BADGE.with(|last| *last.borrow_mut() = Some(key));
}

/// Draw the badge once and keep it: a filled circle in `rgb` with the count in
/// white, capped at `9+` because two digits do not fit a 16-pixel icon.
fn badge_icon(count: u32, rgb: u32) -> Option<HICON> {
    let shown = count.min(9);
    if let Some(icon) = BADGES.with(|badges| badges.borrow().get(&(shown, rgb)).copied()) {
        return Some(icon);
    }
    let icon = draw_badge(shown, rgb)?;
    BADGES.with(|badges| badges.borrow_mut().insert((shown, rgb), icon));
    Some(icon)
}

fn draw_badge(count: u32, rgb: u32) -> Option<HICON> {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(8);
    let height = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(8);
    // A top-down 32-bit DIB is the one bitmap shape GDI and the icon API agree
    // on, and its alpha channel is ours to fill after drawing.
    let mut header: BITMAPV5HEADER = unsafe { std::mem::zeroed() };
    header.bV5Size = std::mem::size_of::<BITMAPV5HEADER>() as u32;
    header.bV5Width = size;
    header.bV5Height = -height;
    header.bV5Planes = 1;
    header.bV5BitCount = 32;
    header.bV5Compression = BI_BITFIELDS;
    header.bV5RedMask = 0x00FF_0000;
    header.bV5GreenMask = 0x0000_FF00;
    header.bV5BlueMask = 0x0000_00FF;
    header.bV5AlphaMask = 0xFF00_0000;

    let text = if count > 9 {
        "9+".to_string()
    } else {
        count.to_string()
    };
    let mut text: Vec<u16> = text.encode_utf16().collect();
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: size,
        bottom: height,
    };

    unsafe {
        let screen: HDC = GetDC(HWND::default());
        let memory = CreateCompatibleDC(screen);
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color = CreateDIBSection(
            memory,
            (&header as *const BITMAPV5HEADER).cast(),
            DIB_RGB_COLORS,
            &mut bits,
            HANDLE::default(),
            0,
        )
        .ok();
        let Some(color) = color else {
            let _ = DeleteDC(memory);
            ReleaseDC(HWND::default(), screen);
            return None;
        };
        SelectObject(memory, color);

        // GDI draws no alpha: clear the circle and the text first, then mark
        // every painted pixel opaque and leave the rest transparent.
        let brush = CreateSolidBrush(colour_ref(rgb));
        let pen = CreatePen(PS_NULL, 0, COLORREF(0));
        let old_brush = SelectObject(memory, brush);
        let old_pen = SelectObject(memory, pen);
        let _ = Ellipse(memory, 0, 0, size, height);

        // Two characters need a smaller face to stay inside the circle.
        let font_height = -(if count > 9 {
            size * 9 / 16
        } else {
            size * 3 / 4
        })
        .max(7);
        let font: HFONT = CreateFontW(
            font_height,
            0,
            0,
            0,
            700,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            ANTIALIASED_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            w!("Segoe UI"),
        );
        let old_font: HGDIOBJ = SelectObject(memory, font);
        let _ = SetBkMode(memory, TRANSPARENT);
        SetTextColor(memory, COLORREF(0x00FF_FFFF));
        let _ = DrawTextW(
            memory,
            &mut text,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );

        if !bits.is_null() {
            let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, (size * height) as usize);
            for pixel in pixels.iter_mut() {
                if *pixel & 0x00FF_FFFF != 0 {
                    *pixel |= 0xFF00_0000;
                }
            }
        }

        SelectObject(memory, old_font);
        SelectObject(memory, old_pen);
        SelectObject(memory, old_brush);
        let _ = DeleteObject(font);
        let _ = DeleteObject(pen);
        let _ = DeleteObject(brush);

        // A zeroed monochrome mask means "use the colour bitmap everywhere".
        let mask = CreateBitmap(size, height, 1, 1, None);
        let info = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(mask);
        let _ = DeleteObject(color);
        let _ = DeleteDC(memory);
        ReleaseDC(HWND::default(), screen);
        icon.ok()
    }
}

/// `0xRRGGBB` as the `0x00BBGGRR` a Windows colour call expects.
fn colour_ref(rgb: u32) -> COLORREF {
    let red = (rgb >> 16) & 0xFF;
    let green = (rgb >> 8) & 0xFF;
    let blue = rgb & 0xFF;
    COLORREF(red | (green << 8) | (blue << 16))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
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
    LAST_BADGE.with(|last| *last.borrow_mut() = None);
    let Some(taskbar) = taskbar() else {
        return;
    };
    unsafe {
        let _ = taskbar.SetProgressState(hwnd, TBPF_NOPROGRESS);
        let _ = taskbar.SetProgressValue(hwnd, 0, 1000);
        let _ = taskbar.SetOverlayIcon(hwnd, HICON::default(), PCWSTR::null());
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
    fn given_a_packed_colour_then_the_byte_order_is_blue_green_red() {
        assert_eq!(colour_ref(0x00FF_453A).0, 0x003A_45FF);
        assert_eq!(colour_ref(0x0000_0000).0, 0x0000_0000);
        assert_eq!(colour_ref(0x00FF_FFFF).0, 0x00FF_FFFF);
    }

    #[test]
    fn given_the_documented_guid_when_parsed_then_it_is_the_shell_taskbar_class() {
        assert_eq!(
            CLSID_TASKBAR_LIST,
            GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090)
        );
    }
}
