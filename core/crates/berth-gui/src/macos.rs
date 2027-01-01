//! macOS geometry helpers that winit does not expose: the visible screen frame
//! and the cursor position during a file drag.

use std::ffi::c_void;

use objc2_app_kit::NSScreen;
use objc2_foundation::MainThreadMarker;
use winit::window::Window;

#[repr(C)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(source: *const c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *mut c_void) -> CGPoint;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: *const c_void);
}

/// Insets from the screen frame to its visible work area: left, top, right,
/// bottom in logical points.
pub fn work_insets(window: &Window) -> Option<(f64, f64, f64, f64)> {
    let mtm = MainThreadMarker::new()?;
    let screens = NSScreen::screens(mtm);
    if screens.count() == 0 {
        return None;
    }
    let wanted = window.current_monitor().and_then(|monitor| monitor.name());
    let mut chosen = screens.objectAtIndex(0);
    if let Some(name) = wanted {
        for index in 0..screens.count() {
            let screen = screens.objectAtIndex(index);
            if screen.localizedName().to_string() == name {
                chosen = screen;
                break;
            }
        }
    }
    let frame = chosen.frame();
    let visible = chosen.visibleFrame();
    let left = (visible.origin.x - frame.origin.x).max(0.0);
    let right =
        ((frame.origin.x + frame.size.width) - (visible.origin.x + visible.size.width)).max(0.0);
    let bottom = (visible.origin.y - frame.origin.y).max(0.0);
    let top =
        ((frame.origin.y + frame.size.height) - (visible.origin.y + visible.size.height)).max(0.0);
    Some((left, top, right, bottom))
}

/// The cursor in client coordinates, in physical pixels.
pub fn cursor_in_window(window: &Window) -> Option<(f64, f64)> {
    let event = unsafe { CGEventCreate(std::ptr::null()) };
    if event.is_null() {
        return None;
    }
    let location = unsafe { CGEventGetLocation(event) };
    unsafe { CFRelease(event) };
    let origin = window.inner_position().ok()?;
    let scale = window.scale_factor();
    Some((
        location.x * scale - f64::from(origin.x),
        location.y * scale - f64::from(origin.y),
    ))
}
