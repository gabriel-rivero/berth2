//! Windows notification area: tray icon, Action Center toasts, balloon fallback.
//!
//! Installed builds use the MSI shortcut's AppUserModelID for WinRT toasts and
//! fall back to Shell_NotifyIcon balloons for portable copies. The tray icon
//! lives on a hidden event-loop window so it survives window swaps.

use std::cell::RefCell;
use std::sync::Mutex;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIIF_NOSOUND, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_BALLOONUSERCLICK, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, NOTIFYICONDATAW_0, SetCurrentProcessExplicitAppUserModelID, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ASFW_ANY, AllowSetForegroundWindow, AppendMenuW, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyMenu, DestroyWindow, FindWindowW, GetCursorPos, GetSystemMetrics, HICON,
    HMENU, IMAGE_ICON, LR_DEFAULTSIZE, LR_SHARED, LoadImageW, MF_SEPARATOR, MF_STRING,
    PostMessageW, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON,
    SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_COMMAND,
    WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_EX_TOOLWINDOW,
    WS_OVERLAPPED,
};
use windows::core::{HSTRING, PCWSTR, w};
use winit::event_loop::EventLoopProxy;

use crate::UserEvent;

/// The AppUserModelID the Start Menu shortcut registers in the MSI.
const APP_USER_MODEL_ID: &str = "dev.berth.gui";
/// The tray icon's identifier inside our hidden window.
const TRAY_ID: u32 = 1;
/// The window message the shell sends for a click on the icon.
const WM_TRAY: u32 = WM_APP + 1;
/// The class of the hidden window, which a second launch looks for.
const WINDOW_CLASS: windows::core::PCWSTR = w!("BerthNotifyWindow");
/// Menu ids for the tray's context menu.
const MENU_FOCUS: usize = 1;
const MENU_QUICK: usize = 2;
const MENU_NEW_WINDOW: usize = 3;
const MENU_QUIT: usize = 4;

/// What a tray interaction asks the window to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayCommand {
    /// Bring the current window forward (a click on the icon or its balloon).
    Focus,
    NewWindow,
    QuickTerminal,
    Quit,
}

/// The event-loop proxy, so the window procedure can hand work back.
///
/// `EventLoopProxy` is `Send` but not `Sync`, so it lives behind a mutex. The
/// lock is released before an event is sent; nothing here waits on the loop.
static PROXY: Mutex<Option<EventLoopProxy<UserEvent>>> = Mutex::new(None);
/// The hidden window, or 0 before installation failed.
static WINDOW: Mutex<isize> = Mutex::new(0);
/// `TaskbarCreated`, sent when Explorer restarts and the icon must be re-added.
static TASKBAR_CREATED: Mutex<u32> = Mutex::new(0);
/// The registered message a second launch posts to raise this window.
static ACTIVATE_MESSAGE: Mutex<u32> = Mutex::new(0);
/// The route of the last balloon shown, so a click selects its workspace.
static PENDING_ROUTE: Mutex<Option<String>> = Mutex::new(None);
thread_local! {
    /// Keep the ToastNotification alive so its Activated handler can fire.
    static ACTIVE_TOAST: RefCell<Option<ToastNotification>> = const { RefCell::new(None) };
}

/// Create the tray icon. Safe to call more than once; later calls replace the
/// proxy and re-add the icon instead of creating a second window.
pub fn install(proxy: EventLoopProxy<UserEvent>) {
    if let Ok(mut slot) = PROXY.lock() {
        *slot = Some(proxy);
    }
    if let Err(error) = unsafe { SetCurrentProcessExplicitAppUserModelID(w!("dev.berth.gui")) } {
        if std::env::var_os("BERTH_TRACE").is_some() {
            eprintln!("berth-gui: AppUserModelID: {error}");
        }
    }
    if window() != 0 {
        add_icon();
        return;
    }
    let Some(hwnd) = create_hidden_window() else {
        return;
    };
    if let Ok(mut slot) = WINDOW.lock() {
        *slot = hwnd.0 as isize;
    }
    add_icon();
}

/// Show one desktop notification, preferring the Action Center toast.
pub fn show(
    title: &str,
    body: &str,
    sound: bool,
    route: Option<&crate::notice::Route>,
) -> std::io::Result<()> {
    match show_toast(title, body, sound, route) {
        Ok(()) => {
            if std::env::var_os("BERTH_TRACE").is_some() {
                eprintln!("berth-gui: toast notification shown");
            }
            Ok(())
        }
        Err(error) => {
            if std::env::var_os("BERTH_TRACE").is_some() {
                eprintln!("berth-gui: toast unavailable ({error}); using balloon");
            }
            show_balloon(title, body, sound, route)
        }
    }
}

fn show_toast(
    title: &str,
    body: &str,
    sound: bool,
    route: Option<&crate::notice::Route>,
) -> windows::core::Result<()> {
    let audio = if sound {
        ""
    } else {
        r#"<audio silent="true"/>"#
    };
    let xml = format!(
        r#"<toast><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual>{audio}</toast>"#,
        escape_xml(title),
        escape_xml(body),
    );
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(xml))?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    let encoded = route.map(crate::notice::Route::encode);
    let handler = TypedEventHandler::new(move |_sender, _args| {
        if let Some(encoded) = encoded.clone()
            && let Some(route) = crate::notice::Route::decode(&encoded)
        {
            if let Ok(slot) = PROXY.lock()
                && let Some(proxy) = slot.as_ref()
            {
                let _ = proxy.send_event(UserEvent::NotificationActivated { route });
            }
        } else {
            send(TrayCommand::Focus);
        }
        Ok(())
    });
    toast.Activated(&handler)?;
    let notifier =
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_USER_MODEL_ID))?;
    notifier.Show(&toast)?;
    ACTIVE_TOAST.with(|slot| *slot.borrow_mut() = Some(toast));
    Ok(())
}

fn escape_xml(value: &str) -> String {
    value
        .chars()
        .take(400)
        .flat_map(|c| match c {
            '&' => "&amp;".chars().collect::<Vec<_>>(),
            '<' => "&lt;".chars().collect(),
            '>' => "&gt;".chars().collect(),
            '"' => "&quot;".chars().collect(),
            '\'' => "&apos;".chars().collect(),
            _ => vec![c],
        })
        .collect()
}

fn show_balloon(
    title: &str,
    body: &str,
    sound: bool,
    route: Option<&crate::notice::Route>,
) -> std::io::Result<()> {
    let hwnd = window();
    if hwnd == 0 {
        return Err(std::io::Error::other("the tray icon is not installed"));
    }
    if let Ok(mut slot) = PENDING_ROUTE.lock() {
        *slot = route.map(crate::notice::Route::encode);
    }
    let mut data = data_for(HWND(hwnd as *mut core::ffi::c_void));
    data.uFlags = NIF_INFO;
    data.szInfo = wide_256(body);
    data.szInfoTitle = wide_64(title);
    data.dwInfoFlags = if sound {
        NIIF_INFO
    } else {
        NIIF_INFO | NIIF_NOSOUND
    };
    data.Anonymous = NOTIFYICONDATAW_0 { uTimeout: 6000 };
    let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    if ok.as_bool() {
        if std::env::var_os("BERTH_TRACE").is_some() {
            eprintln!("berth-gui: tray notification shown");
        }
        Ok(())
    } else {
        Err(std::io::Error::other(
            "Shell_NotifyIcon rejected the balloon",
        ))
    }
}

/// Remove the icon. Called on the way out so Explorer does not keep a ghost
/// entry until it next refreshes.
pub fn shutdown() {
    let hwnd = window();
    if hwnd == 0 {
        return;
    }
    let data = data_for(HWND(hwnd as *mut core::ffi::c_void));
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
        let _ = DestroyWindow(HWND(hwnd as *mut core::ffi::c_void));
    }
    if let Ok(mut slot) = WINDOW.lock() {
        *slot = 0;
    }
}

fn window() -> isize {
    WINDOW.lock().map(|slot| *slot).unwrap_or(0)
}

fn send(command: TrayCommand) {
    if let Ok(slot) = PROXY.lock()
        && let Some(proxy) = slot.as_ref()
    {
        let _ = proxy.send_event(UserEvent::Tray(command));
    }
}

fn data_for(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        // The struct has a union, so start from zero and set only what the
        // flags name.
        ..unsafe { std::mem::zeroed() }
    }
}

fn add_icon() {
    let hwnd = window();
    if hwnd == 0 {
        return;
    }
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    let mut data = data_for(hwnd);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = WM_TRAY;
    data.hIcon = load_icon();
    data.szTip = wide_128("Berth");
    unsafe {
        if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
            if std::env::var_os("BERTH_TRACE").is_some() {
                eprintln!("berth-gui: tray icon could not be added");
            }
            return;
        }
        if std::env::var_os("BERTH_TRACE").is_some() {
            eprintln!("berth-gui: tray icon added");
        }
        // Version 4 reports the message in the low word and the icon id in the
        // high word, and gives a balloon click its own notification.
        let mut version = data_for(hwnd);
        version.Anonymous = NOTIFYICONDATAW_0 {
            uVersion: NOTIFYICON_VERSION_4,
        };
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &version);
    }
}

/// `MAKEINTRESOURCE(1)`: the icon's resource id in pointer form. It must stay
/// the literal 1 (an aligned dangling pointer would name a different id), so
/// clippy's dangling-pointer rewrite does not apply.
#[allow(clippy::manual_dangling_ptr)]
const APP_ICON_RESOURCE: PCWSTR = PCWSTR(1 as *const u16);

/// The application icon from the executable's resource table, at tray size.
/// The resource compiler in `build.rs` writes it as id 1.
fn load_icon() -> HICON {
    let Ok(module) = (unsafe { GetModuleHandleW(None) }) else {
        return HICON::default();
    };
    let instance = HINSTANCE::from(module);
    let (width, height) = unsafe { (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)) };
    match unsafe {
        LoadImageW(
            instance,
            APP_ICON_RESOURCE,
            IMAGE_ICON,
            width,
            height,
            LR_DEFAULTSIZE | LR_SHARED,
        )
    } {
        Ok(handle) => HICON(handle.0),
        Err(_) => HICON::default(),
    }
}

fn create_hidden_window() -> Option<HWND> {
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        let instance = HINSTANCE::from(module);
        let class = WINDOW_CLASS;
        let wndclass = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: class,
            ..std::mem::zeroed()
        };
        // A second registration for the same class fails harmlessly: the class
        // already exists from the first window this process made.
        RegisterClassW(&wndclass);
        if let Ok(mut slot) = TASKBAR_CREATED.lock() {
            *slot = RegisterWindowMessageW(w!("TaskbarCreated"));
        }
        if let Ok(mut slot) = ACTIVATE_MESSAGE.lock() {
            *slot = RegisterWindowMessageW(w!("BerthActivate"));
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("Berth"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            HWND::default(),
            HMENU::default(),
            instance,
            None,
        )
        .ok()?;
        Some(hwnd)
    }
}

/// Ask the instance that already owns the endpoint to come forward.
///
/// A second launch has no window of its own to show: it would only take the
/// socket that is in use. Instead it finds the running instance's hidden window
/// by class and posts the activate message, which the first instance turns into
/// the same command the tray's Show item runs.
///
/// Returns false when nothing is listening, so the caller can fall back to its
/// own error.
pub fn activate_existing() -> bool {
    let message = unsafe { RegisterWindowMessageW(w!("BerthActivate")) };
    if message == 0 {
        return false;
    }
    let Ok(hwnd) = (unsafe { FindWindowW(WINDOW_CLASS, PCWSTR::null()) }) else {
        return false;
    };
    if hwnd.0.is_null() {
        return false;
    }
    unsafe {
        // This process was started by the user, so it holds the foreground
        // right the other instance needs to raise itself.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        PostMessageW(hwnd, message, WPARAM(0), LPARAM(0)).is_ok()
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let created = TASKBAR_CREATED.lock().map(|slot| *slot).unwrap_or(0);
    if created != 0 && message == created {
        // Explorer restarted: the shell dropped every icon it owned.
        add_icon();
        return LRESULT(0);
    }
    let activate = ACTIVATE_MESSAGE.lock().map(|slot| *slot).unwrap_or(0);
    if activate != 0 && message == activate {
        // A second launch asked for this window.
        send(TrayCommand::Focus);
        return LRESULT(0);
    }
    match message {
        WM_TRAY => {
            // Version 4 packs the notification in the low word.
            let event = (lparam.0 as u32) & 0xFFFF;
            match event {
                WM_CONTEXTMENU | WM_RBUTTONUP => open_tray_menu(hwnd),
                WM_LBUTTONUP => send(TrayCommand::Focus),
                NIN_BALLOONUSERCLICK => {
                    let route = PENDING_ROUTE
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                        .and_then(|encoded| crate::notice::Route::decode(&encoded));
                    if let (Some(route), Ok(slot)) = (route, PROXY.lock())
                        && let Some(proxy) = slot.as_ref()
                    {
                        let _ = proxy.send_event(UserEvent::NotificationActivated { route });
                    } else {
                        send(TrayCommand::Focus);
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            // A command can arrive from the menu even though `TPM_RETURNCMD`
            // returns it directly; both paths are cheap to keep.
            match wparam.0 & 0xFFFF {
                MENU_FOCUS => send(TrayCommand::Focus),
                MENU_QUICK => send(TrayCommand::QuickTerminal),
                MENU_NEW_WINDOW => send(TrayCommand::NewWindow),
                MENU_QUIT => send(TrayCommand::Quit),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// Show the tray's menu at the pointer and, when an item is chosen, send the
/// command. `TPM_RETURNCMD` keeps `WM_COMMAND` from also firing on the window.
fn open_tray_menu(hwnd: HWND) {
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    unsafe {
        let _ = AppendMenuW(menu, MF_STRING, MENU_FOCUS, w!("Show Berth"));
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUICK, w!("Quick Terminal"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_NEW_WINDOW, w!("New Window"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit Berth"));
        let mut point = POINT::default();
        if GetCursorPos(&mut point).is_err() {
            let _ = DestroyMenu(menu);
            return;
        }
        // The shell needs the owner in front or the menu will not dismiss when
        // the user clicks elsewhere; the null post is the documented workaround.
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        match chosen.0 as usize {
            MENU_FOCUS => send(TrayCommand::Focus),
            MENU_QUICK => send(TrayCommand::QuickTerminal),
            MENU_NEW_WINDOW => send(TrayCommand::NewWindow),
            MENU_QUIT => send(TrayCommand::Quit),
            _ => {}
        }
    }
}

/// Copy `text` into a fixed UTF-16 field, truncating at a character boundary.
fn wide<const N: usize>(text: &str) -> [u16; N] {
    let mut out = [0u16; N];
    // One unit is reserved for the terminator.
    let limit = N - 1;
    let mut index = 0;
    for character in text.chars() {
        let mut units = [0u16; 2];
        let encoded = character.encode_utf16(&mut units);
        // A field cut inside a surrogate pair shows a replacement glyph, so a
        // character that does not fit whole is dropped instead.
        if index + encoded.len() > limit {
            break;
        }
        out[index..index + encoded.len()].copy_from_slice(encoded);
        index += encoded.len();
    }
    out
}

fn wide_64(text: &str) -> [u16; 64] {
    wide(text)
}

fn wide_128(text: &str) -> [u16; 128] {
    wide(text)
}

fn wide_256(text: &str) -> [u16; 256] {
    wide(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_long_title_when_packed_then_it_is_terminated_inside_the_field() {
        let packed = wide_64(&"a".repeat(500));
        assert_eq!(packed[63], 0);
        assert_eq!(packed[62], u16::from(b'a'));
    }

    #[test]
    fn given_a_body_with_emoji_when_packed_then_no_surrogate_is_split() {
        // Every emoji is a surrogate pair, so an odd unit count would mean one
        // was cut in half and the shell would render a replacement glyph.
        let packed = wide_64(&"🙂".repeat(40));
        let units: Vec<u16> = packed
            .iter()
            .copied()
            .take_while(|unit| *unit != 0)
            .collect();
        assert_eq!(units.len() % 2, 0, "a surrogate pair was split");
    }
}
