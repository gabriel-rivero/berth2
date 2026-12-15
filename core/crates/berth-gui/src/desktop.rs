//! Desktop notifications for terminal and agent events.
//!
//! Each platform has its own path and none blocks a frame. On macOS a bundled
//! window posts through UNUserNotificationCenter so a click can come back, and
//! falls back to `osascript` when the process has no bundle.

use winit::event_loop::EventLoopProxy;

use crate::UserEvent;
use crate::notice::Route;

/// One banner: its text, whether it should make a sound, and where a click
/// should take the window when the platform has a click channel.
pub struct Notice<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub sound: bool,
    pub route: Option<&'a Route>,
    /// Used by the Linux `notify-send --wait` click listener.
    #[allow(dead_code)]
    pub proxy: Option<&'a EventLoopProxy<UserEvent>>,
}

/// Show a desktop notification. Errors are returned for logging, not retried.
pub fn notify(notice: &Notice<'_>) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        if let Some(route) = notice.route
            && crate::notify_macos::show(route, notice.title, notice.body, notice.sound)
        {
            return Ok(());
        }
        let sound = if notice.sound {
            " sound name \"Glass\""
        } else {
            ""
        };
        let script = format!(
            "display notification {} with title {}{sound}",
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
        let mut command = std::process::Command::new("notify-send");
        command.args(["--app-name", "Berth"]);
        if !notice.sound {
            command.args(["-h", "boolean:suppress-sound:true"]);
        }
        if let (Some(route), Some(proxy)) = (notice.route, notice.proxy) {
            // `--wait` with an action blocks until the banner is clicked or
            // dismissed, giving Linux the same click channel as macOS.
            command.args(["-A", "default=Open", "--wait", "--"]);
            command.args([notice.title, notice.body]);
            command.stdout(std::process::Stdio::piped());
            let route = route.clone();
            let proxy = proxy.clone();
            std::thread::Builder::new()
                .name("berth-notify-click".into())
                .spawn(move || match command.output() {
                    Ok(output) if String::from_utf8_lossy(&output.stdout).contains("default") => {
                        let _ = proxy.send_event(UserEvent::NotificationActivated { route });
                    }
                    Ok(output) if !output.status.success() => crate::log::line(&format!(
                        "notifications: notify-send exited with {}",
                        output.status
                    )),
                    Err(error) => {
                        crate::log::line(&format!("notifications: notify-send failed: {error}"))
                    }
                    _ => {}
                })
                .ok();
            Ok(())
        } else {
            command
                .args(["--", notice.title, notice.body])
                .spawn()
                .map(|_| ())
        }
    }
    #[cfg(windows)]
    {
        // A shell balloon through the tray icon: the one notification path an
        // unpackaged Windows app can use without a package identity. Windows 10
        // and later show it as a toast and keep it in the Action Center.
        crate::win32::notify::show(notice.title, notice.body, notice.sound, notice.route)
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
