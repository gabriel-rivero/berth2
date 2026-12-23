//! Desktop entry for the portable Berth window.
//!
//! The window lives in the library so the Android build can load the same code
//! as a `cdylib` and enter through `android_main`.

#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    berth_gui::run();
}
