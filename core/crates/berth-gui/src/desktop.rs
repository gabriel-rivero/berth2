//! Desktop notifications for terminal and agent events.
//!
//! Each platform has its own one-liner; the window shells out so a missing or
//! slow notification daemon can never block a frame.

/// Show a desktop notification. Errors are returned for logging, not retried.
pub fn notify(title: &str, body: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display notification {} with title {}",
            apple_script_string(body),
            apple_script_string(title)
        );
        std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn()
            .map(|_| ())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("notify-send")
            .args([title, body])
            .spawn()
            .map(|_| ())
    }
    #[cfg(windows)]
    {
        // A shell balloon through the tray icon: the one notification path an
        // unpackaged Windows app can use without a package identity. Windows 10
        // and later show it as a toast and keep it in the Action Center.
        crate::win32::notify::show(title, body)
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
