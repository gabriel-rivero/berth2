//! Linux helpers that winit does not expose: the X11 pointer during a drag.

use winit::window::Window;

/// The cursor in client coordinates, in physical pixels, when the session is
/// on X11 (including XWayland). Pure Wayland has no global query here, so the
/// caller keeps the last reported pointer position.
pub fn cursor_in_window(window: &Window) -> Option<(f64, f64)> {
    std::env::var_os("DISPLAY")?;
    let xlib = x11_dl::xlib::Xlib::open().ok()?;
    let display = unsafe { (xlib.XOpenDisplay)(std::ptr::null()) };
    if display.is_null() {
        return None;
    }
    let root = unsafe { (xlib.XDefaultRootWindow)(display) };
    let mut root_return = 0;
    let mut child_return = 0;
    let mut root_x = 0;
    let mut root_y = 0;
    let mut window_x = 0;
    let mut window_y = 0;
    let mut mask = 0;
    let ok = unsafe {
        (xlib.XQueryPointer)(
            display,
            root,
            &mut root_return,
            &mut child_return,
            &mut root_x,
            &mut root_y,
            &mut window_x,
            &mut window_y,
            &mut mask,
        )
    } != 0;
    unsafe { (xlib.XCloseDisplay)(display) };
    if !ok {
        return None;
    }
    let origin = window.inner_position().ok()?;
    Some((f64::from(root_x - origin.x), f64::from(root_y - origin.y)))
}
