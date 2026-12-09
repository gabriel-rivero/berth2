//! Desktop notifications for terminal and agent events.
//!
//! Each platform has its own path and none blocks a frame. On macOS a bundled
//! window posts through UNUserNotificationCenter so a click can come back, and
//! falls back to `osascript` when the process has no bundle.

#[cfg(target_os = "macos")]
use crate::notice::Route;

/// One banner: its text, and where a click should take the window.
pub struct Notice<'a> {
    pub title: &'a str,
    pub body: &'a str,
    /// Only macOS has a click channel back into the window.
    #[cfg(target_os = "macos")]
    pub route: Option<&'a Route>,
}

/// Show a desktop notification. Errors are returned for logging, not retried.
pub fn notify(notice: &Notice<'_>) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        if let Some(route) = notice.route
            && crate::notify_macos::show(route, notice.title, notice.body)
        {
            return Ok(());
        }
        let script = format!(
            "display notification {} with title {}",
            apple_script_string(notice.body),
            apple_script_string(notice.title)
        );
        std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn()
            .map(|_| ())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("notify-send")
            .args([notice.title, notice.body])
            .spawn()
            .map(|_| ())
    }
    #[cfg(windows)]
    {
        // A shell balloon through the tray icon: the one notification path an
        // unpackaged Windows app can use without a package identity. Windows 10
        // and later show it as a toast and keep it in the Action Center.
        crate::win32::notify::show(notice.title, notice.body)
    }
}

/// Play the system bell once. Errors are returned for logging, not retried.
pub fn ring() -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("afplay")
            .arg("/System/Library/Sounds/Glass.aiff")
            .spawn()
            .map(|_| ())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("canberra-gtk-play")
            .args(["-i", "bell"])
            .spawn()
            .map(|_| ())
            .or_else(|_| {
                std::process::Command::new("paplay")
                    .arg("/usr/share/sounds/freedesktop/stereo/bell.oga")
                    .spawn()
                    .map(|_| ())
            })
    }
    #[cfg(windows)]
    {
        // `MessageBeep` is a system call: no PowerShell process per bell.
        use windows::Win32::System::Diagnostics::Debug::MessageBeep;
        use windows::Win32::UI::WindowsAndMessaging::MB_OK;
        unsafe {
            let _ = MessageBeep(MB_OK);
        }
        Ok(())
    }
}

/// Quote a string for AppleScript, escaping what would end it early.
#[cfg(target_os = "macos")]
pub fn apple_script_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn given_quotes_and_newlines_when_quoted_then_they_are_escaped() {
        assert_eq!(apple_script_string("hi"), "\"hi\"");
        assert_eq!(
            apple_script_string("say \"hi\"\\\n"),
            "\"say \\\"hi\\\"\\\\\\n\""
        );
    }
}
