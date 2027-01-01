//! Sparkle auto-update bridge for the macOS bundle.
//!
//! The release app embeds Sparkle.framework; branch builds do not. Loading it
//! by path keeps the portable binary buildable without the framework present.

use std::cell::RefCell;
use std::ffi::CString;
use std::path::PathBuf;

use objc2::msg_send;
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::NSBundle;

thread_local! {
    static UPDATER: RefCell<Option<*mut AnyObject>> = const { RefCell::new(None) };
}

pub fn start() {
    if UPDATER.with(|slot| slot.borrow().is_some()) {
        return;
    }
    let Some(frameworks) = NSBundle::mainBundle()
        .privateFrameworksPath()
        .map(|path| path.to_string())
    else {
        return;
    };
    let framework = PathBuf::from(frameworks).join("Sparkle.framework/Sparkle");
    if !framework.is_file() {
        return;
    }
    let Ok(path) = CString::new(framework.to_string_lossy().as_bytes()) else {
        return;
    };
    // SAFETY: the bundled framework stays loaded for the process lifetime.
    let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        return;
    }
    let Some(class) = AnyClass::get(c"SPUStandardUpdaterController") else {
        return;
    };
    // SAFETY: Sparkle starts on the main thread; the controller is kept alive below.
    let controller: *mut AnyObject = unsafe {
        let alloc: *mut AnyObject = msg_send![class, alloc];
        if alloc.is_null() {
            return;
        }
        let delegate = std::ptr::null_mut::<AnyObject>();
        msg_send![alloc, initWithStartingUpdater: true, updaterDelegate: delegate, userDriverDelegate: delegate]
    };
    if controller.is_null() {
        return;
    }
    UPDATER.with(|slot| *slot.borrow_mut() = Some(controller));
}
