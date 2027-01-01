//! Berth's portable window: Linux, Windows, macOS and Android on one shell.
//!
//! `winit` owns the window and input, `softbuffer` presents a CPU buffer, and
//! [`font`] rasterises real system fonts. The terminal engine, session and
//! protocol are `berth-headless` and `berth-server`, so the CLI and hooks keep
//! working against this window exactly as they do against the macOS app.
//!
//! The core is the only source of truth: panes, tabs, workspaces, agents and
//! notifications all come from `AppState`, and every user action goes back
//! through `berth_core::dispatch` so events are emitted on one path.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use berth_core::model::Orientation;
use berth_core::{
    AppState, CoreError, Notification, PidInfo, ReadScope, Readback, Request, Response,
    SpawnRequest, Spawned, SurfaceOps, paths,
};
#[cfg(not(target_os = "android"))]
use berth_headless::attach::SurfaceClient;
use berth_headless::host::SurfaceHost;
use berth_headless::keys::{KeyAction, KeyInput};
use berth_headless::prompt;
use berth_headless::{
    Dimension, MouseEncoding, MouseMode, PtyHost, RestorePolicy, restore_session_with, save_session,
};
use berth_server::{Server, ServerConfig, ServerHandle, SocketMode, auth};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Window, WindowId};

mod a11y;
mod clipboard;
mod config;
mod console;
mod copymode;
mod desktop;
mod drop;
mod font;
mod git;
mod icons;
mod keys;
mod layout;
mod links;
#[cfg(target_os = "linux")]
mod linux;
mod log;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
mod macos_menu;
mod menu;
mod mouse;
mod notice;
#[cfg(target_os = "macos")]
mod notify_macos;
mod output_rules;
mod paint;
mod panel;
mod paste_history;
mod picker;
mod quick;
mod search;
mod session_log;
mod sessions;
mod settings;
mod shells;
#[cfg(target_os = "macos")]
mod sparkle;
mod sync_output;
mod theme;
mod ui;
mod wallpaper;
#[cfg(windows)]
mod win32;
mod window;

use config::Config;
use font::{CellSize, FontRenderer};
use icons::Icon;
use keys::Command;
use layout::{Divider, Rect};
use notice::Route;
use paint::{Painter, ScreenOptions};
use theme::Theme;
use ui::{Cell, PaneView, Selection};

const FRAME_INTERVAL: Duration = Duration::from_millis(33);
/// The shortest gap between two frames a pty wake may trigger. A fast TUI can
/// deliver many reads per frame; painting each one copies the whole grid and
/// contends with the reader for the screen lock, which makes updates land
/// later than one coalesced frame would. 8 ms is just above a 120 Hz frame.
const MIN_FRAME_GAP: Duration = Duration::from_millis(8);
const FLASH_DURATION: Duration = Duration::from_millis(1200);
/// How long a command's timing stays in the status line after a prompt jump.
const PROMPT_TIMING_DURATION: Duration = Duration::from_secs(4);
const BLINK_INTERVAL: Duration = Duration::from_millis(530);

/// Print a startup phase time when `BERTH_TRACE` is set. The first-frame line
/// stays unconditional; these phases exist to find what delayed it.
fn trace_phase(started: Instant, label: &str) {
    if std::env::var_os("BERTH_TRACE").is_some() {
        eprintln!(
            "berth-gui: phase {label} at {} ms",
            started.elapsed().as_millis()
        );
    }
}

/// The next moment the cursor blink phase flips, in `started`-relative steps.
/// Always strictly after `now`.
fn next_blink_edge(started: Instant, now: Instant) -> Instant {
    let step = BLINK_INTERVAL.as_millis().max(1) as u64;
    let elapsed = now.saturating_duration_since(started).as_millis() as u64;
    started + Duration::from_millis((elapsed / step + 1) * step)
}
const DIVIDER_EDGE: usize = 4;
/// Let the first shell prompt (or a restore) arrive before a PNG capture.
const PNG_DELAY: Duration = Duration::from_millis(700);
/// Chrome is drawn smaller than the terminal, like the macOS window's 12pt
/// sidebar and tab labels. Points, before the display scale.
const CHROME_FONT_SIZE: f32 = 13.0;

#[derive(Debug, Default)]
struct Args {
    socket: Option<PathBuf>,
    mode: Option<SocketMode>,
    token: Option<String>,
    no_restore: bool,
    smoke_ms: Option<u64>,
    smoke_png: Option<PathBuf>,
}

#[cfg(not(target_os = "android"))]
impl Args {
    fn parse() -> Result<Self, String> {
        let mut args = std::env::args().skip(1);
        let mut parsed = Self {
            socket: None,
            mode: None,
            token: None,
            no_restore: false,
            smoke_ms: None,
            smoke_png: None,
        };
        while let Some(arg) = args.next() {
            // Finder passes -psn_<id> when it launches a bundle; it is not ours.
            if arg.starts_with("-psn_") {
                continue;
            }
            match arg.as_str() {
                "--socket" => {
                    parsed.socket = Some(
                        args.next()
                            .ok_or_else(|| "--socket needs a path".to_string())?
                            .into(),
                    );
                }
                "--mode" => {
                    let mode = args
                        .next()
                        .ok_or_else(|| "--mode needs off, local or trusted".to_string())?;
                    parsed.mode = Some(match mode.as_str() {
                        "off" => SocketMode::Off,
                        "local" => SocketMode::Local,
                        "trusted" => SocketMode::Trusted,
                        other => return Err(format!("unknown mode {other:?}")),
                    });
                }
                "--token" => {
                    parsed.token = Some(
                        args.next()
                            .ok_or_else(|| "--token needs a value".to_string())?,
                    );
                }
                "--no-restore" => parsed.no_restore = true,
                "--smoke-ms" => {
                    let value = args
                        .next()
                        .ok_or_else(|| "--smoke-ms needs milliseconds".to_string())?;
                    parsed.smoke_ms = Some(
                        value
                            .parse()
                            .map_err(|_| format!("invalid --smoke-ms {value:?}"))?,
                    );
                }
                "--smoke-png" => {
                    parsed.smoke_png = Some(
                        args.next()
                            .ok_or_else(|| "--smoke-png needs a path".to_string())?
                            .into(),
                    );
                }
                "-h" | "--help" => {
                    print_help();
                    std::process::exit(0);
                }
                "-V" | "--version" => {
                    println!("berth-gui {}", env!("CARGO_PKG_VERSION"));
                    std::process::exit(0);
                }
                other => return Err(format!("unknown argument {other:?}")),
            }
        }
        Ok(parsed)
    }
}

#[cfg(not(target_os = "android"))]
fn print_help() {
    println!(
        "berth-gui {}\n\
         \n\
         Portable Berth window for Linux, Windows and macOS.\n\
         \n\
         Usage: berth-gui [options]\n\
         \n\
           --socket <path>     socket or named pipe (default: platform path)\n\
           --mode <mode>       off | local | trusted (default: config, else local)\n\
           --token <token>     token for local mode\n\
           --no-restore        ignore the saved session\n\
           --smoke-ms <ms>     render, then exit (headless check)\n\
           --smoke-png <path>  render one frame to PNG, then exit\n\
           -h, --help          show this help\n\
           -V, --version       show the version",
        env!("CARGO_PKG_VERSION")
    );
}

/// Register the quick-terminal hotkey. The event goes to the window when it
/// fires; the manager has to stay alive for the chord to stay registered.
fn register_quick_hotkey(
    chord: &str,
    shortcuts: &config::Shortcuts,
    proxy: &EventLoopProxy<UserEvent>,
) -> Option<global_hotkey::GlobalHotKeyManager> {
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

    if chord.trim().is_empty() {
        // An empty value disables the global hotkey; the menu still opens it.
        return None;
    }
    let Some(hotkey) = quick::parse(chord) else {
        log::line(&format!("quick terminal: cannot register {chord:?}"));
        eprintln!("berth-gui: quick terminal: unusable hotkey {chord:?}");
        return None;
    };
    if let Some((action, bound)) = shortcuts
        .entries()
        .into_iter()
        .find(|(_, bound)| !bound.trim().is_empty() && quick::parse(bound) == Some(hotkey))
    {
        log::line(&format!(
            "quick terminal: {chord} collides with in-app binding {action} ({bound}); not registered"
        ));
        eprintln!(
            "berth-gui: quick terminal: {chord} collides with {bound}; the in-app binding wins"
        );
        return None;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    if std::env::var_os("WAYLAND_DISPLAY").is_some() && std::env::var_os("DISPLAY").is_none() {
        log::line("quick terminal: pure Wayland has no global hotkey; use the menu or chord");
        eprintln!(
            "berth-gui: quick terminal: a pure Wayland session has no OS-wide hotkey; use the menu or chord"
        );
        return None;
    }
    let manager = match GlobalHotKeyManager::new() {
        Ok(manager) => manager,
        Err(error) => {
            log::line(&format!("quick terminal: hotkey manager: {error}"));
            return None;
        }
    };
    if let Err(error) = manager.register(hotkey) {
        log::line(&format!("quick terminal: register {chord:?}: {error}"));
        eprintln!("berth-gui: quick terminal: {chord} is not available: {error}");
        return None;
    }
    // The manager delivers on its own thread; hand the work to the event loop.
    // `GlobalHotKeyEvent::receiver` is one process-wide channel, so the id is
    // filtered here: a second global hotkey must not open this terminal.
    let id = hotkey.id();
    let proxy = proxy.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("berth-hotkey".into())
        .spawn(move || {
            let receiver = GlobalHotKeyEvent::receiver();
            while let Ok(event) = receiver.recv() {
                if event.id == id
                    && event.state == HotKeyState::Pressed
                    && proxy.send_event(UserEvent::QuickTerminal).is_err()
                {
                    break;
                }
            }
        })
    {
        log::line(&format!("quick terminal: listener thread: {error}"));
        eprintln!("berth-gui: quick terminal: cannot start the hotkey listener: {error}");
        return None;
    }
    Some(manager)
}

/// A Finder launch carries no environment, and the AppKit app owns the default
/// data directory, so the portable window takes its own before anything reads a
/// path. The bundle's executable is the window itself: macOS gives a script
/// wrapper no notification identity, so its banners could not be posted.
#[cfg(target_os = "macos")]
fn portable_data_dir() {
    use objc2_foundation::NSBundle;
    if std::env::var_os("BERTH_DATA_DIR").is_some() {
        return;
    }
    let Some(identifier) = NSBundle::mainBundle().bundleIdentifier() else {
        return;
    };
    if identifier.to_string() != "dev.berth.gui" {
        return;
    }
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let dir = std::path::PathBuf::from(home).join("Library/Application Support/Berth-Portable");
    let _ = std::fs::create_dir_all(&dir);
    // SAFETY: called from main before any thread is spawned.
    unsafe {
        std::env::set_var("BERTH_DATA_DIR", &dir);
        if std::env::var_os("BERTH_SOCKET_PATH").is_none() {
            std::env::set_var("BERTH_SOCKET_PATH", dir.join("berth.sock"));
        }
    }
}

/// Everything needed to start `berthd` detached, kept by the recovery hook.
#[cfg(not(target_os = "android"))]
struct DaemonLaunch {
    mode: SocketMode,
    scrollback_lines: usize,
    backend: &'static str,
    graphics: bool,
    save_screens: bool,
}

/// Start `berthd` beside this executable. Returns false when the binary is
/// absent or the OS refuses the spawn.
#[cfg(not(target_os = "android"))]
fn spawn_daemon(launch: &DaemonLaunch, path: &std::path::Path) -> bool {
    let Some(exe) = std::env::current_exe().ok().map(|exe| {
        exe.with_file_name(if cfg!(windows) {
            "berthd.exe"
        } else {
            "berthd"
        })
    }) else {
        return false;
    };
    if !exe.is_file() {
        return false;
    }
    let mut command = std::process::Command::new(&exe);
    command
        .arg("--socket")
        .arg(path)
        .arg("--mode")
        .arg(launch.mode.as_str())
        .arg("--scrollback")
        .arg(launch.scrollback_lines.to_string())
        .arg("--backend")
        .arg(launch.backend);
    if !launch.graphics {
        command.arg("--no-graphics");
    }
    if launch.save_screens {
        command.arg("--save-screens");
    }
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Detach from the window's session: closing the terminal that launched
        // the window must not send SIGHUP to every agent.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP.
        command.creation_flags(0x0000_0008 | 0x0000_0200);
    }
    command.spawn().is_ok()
}

/// Connect to the surface daemon, starting `berthd` beside this executable if
/// it is not running. A daemon that speaks an older protocol is asked to shut
/// down cleanly and replaced. `None` falls back to an in-process host.
#[cfg(not(target_os = "android"))]
fn remote_host(
    config: &Config,
    mode: SocketMode,
    token: &Option<String>,
) -> Option<Arc<SurfaceHost>> {
    let path = paths::daemon_socket_path();
    let launch = DaemonLaunch {
        mode,
        scrollback_lines: config.scrollback_lines,
        backend: config.terminal_backend.name(),
        graphics: config.graphics,
        save_screens: config.scrollback_restore,
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stale = false;
    let mut last_spawn: Option<Instant> = None;
    loop {
        match SurfaceClient::connect(&path, token.clone()) {
            Ok(client) => {
                client.adopt_existing();
                configure_client(&client, config, &launch, &path);
                if stale {
                    log::line("durability: restarted a stale berthd after protocol skew");
                } else if last_spawn.is_some() {
                    log::line("durability: started berthd");
                } else {
                    log::line("durability: attached to a running berthd");
                }
                return Some(SurfaceHost::remote(client));
            }
            Err(error) if !stale && error.kind() == std::io::ErrorKind::InvalidData => {
                log::line(&format!("durability: stale daemon: {error}"));
                let _ = SurfaceClient::request_shutdown_at(&path, token);
                stale = true;
            }
            Err(_) => {}
        }
        if last_spawn.is_none_or(|at| at.elapsed() >= Duration::from_millis(250)) {
            if !spawn_daemon(&launch, &path) {
                log::line(
                    "durability: berthd is not beside this executable; hosting PTYs in-process",
                );
                return None;
            }
            last_spawn = Some(Instant::now());
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    log::line("durability: berthd did not come up; hosting PTYs in-process");
    None
}

#[cfg(not(target_os = "android"))]
fn configure_client(
    client: &Arc<SurfaceClient>,
    config: &Config,
    launch: &DaemonLaunch,
    path: &std::path::Path,
) {
    client.set_scrollback_restore(config.scrollback_restore);
    let mode = launch.mode;
    let scrollback_lines = launch.scrollback_lines;
    let backend = launch.backend;
    let graphics = launch.graphics;
    let save_screens = launch.save_screens;
    let spawn_path = path.to_path_buf();
    client.set_relauncher(Arc::new(move || {
        spawn_daemon(
            &DaemonLaunch {
                mode,
                scrollback_lines,
                backend,
                graphics,
                save_screens,
            },
            &spawn_path,
        )
    }));
}

#[cfg(target_os = "android")]
type AndroidApp = winit::platform::android::activity::AndroidApp;
#[cfg(not(target_os = "android"))]
type AndroidApp = ();

/// Android has no `$HOME` and no login shell list. The window's writable state
/// lives under the activity's internal files directory and the platform shell is
/// `/system/bin/sh`.
#[cfg(target_os = "android")]
fn configure_android(app: &AndroidApp) {
    let Some(files) = app.internal_data_path() else {
        return;
    };
    let data = files.join("berth");
    let _ = std::fs::create_dir_all(&data);
    // SAFETY: called at the start of `android_main`, before any Rust thread is
    // spawned by the window, font preload, socket server or PTY host.
    unsafe {
        std::env::set_var("HOME", &files);
        std::env::set_var("BERTH_DATA_DIR", &data);
        std::env::set_var("BERTH_SOCKET_PATH", data.join("berth.sock"));
        std::env::set_var("BERTH_TOKEN_FILE", data.join("token"));
        if std::env::var_os("SHELL").is_none() {
            std::env::set_var("SHELL", "/system/bin/sh");
        }
        if std::env::var_os("PATH").is_none() {
            std::env::set_var("PATH", "/system/bin:/system/xbin:/product/bin:/vendor/bin");
        }
    }
    let _ = std::env::set_current_dir(&files);
}

/// Desktop entry: the portable window starts from `main`.
#[cfg(not(target_os = "android"))]
pub fn run() {
    start(());
}

/// Android entry: `android-activity` calls this on its own thread after
/// `Activity.onCreate`, and winit needs the `AndroidApp` to build the loop.
#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub fn android_main(app: AndroidApp) {
    configure_android(&app);
    start(app);
}

#[cfg_attr(not(target_os = "android"), allow(unused_variables))]
fn start(app: AndroidApp) {
    console::attach_parent_console();
    #[cfg(target_os = "macos")]
    portable_data_dir();
    // The Android process is started by the framework with its own argv; only
    // desktop launchers pass window flags.
    #[cfg(not(target_os = "android"))]
    let args = match Args::parse() {
        Ok(args) => args,
        Err(error) => {
            eprintln!("berth-gui: {error}");
            std::process::exit(2);
        }
    };
    #[cfg(target_os = "android")]
    let args = Args::default();

    let (mut config, warning) = Config::load();
    Config::ensure_agents_guide();
    if let Some(warning) = warning {
        eprintln!("berth-gui: config skipped: {warning}");
    }
    let rules = output_rules::Rules::from_specs(&config.output_rules);
    for rejected in &rules.rejected {
        log::line(&format!("output rule ignored: {rejected}"));
        eprintln!("berth-gui: output rule ignored: {rejected}");
    }
    let session_log = config.session_log;
    log::init();
    // A `config.json` outlives the tools it names. Keep the window opening when
    // the configured shell was uninstalled instead of failing every spawn.
    if !shells::is_available(&config.shell) {
        let message = format!(
            "shell {} is not installed; using the platform default",
            config.shell.join(" ")
        );
        log::line(&format!("config: {message}"));
        eprintln!("berth-gui: {message}");
        config.shell.clear();
    }
    // Read the system font database while the window and shells are being set
    // up; the first frame blocks on it otherwise.
    font::preload();
    let socket = args.socket.clone().unwrap_or_else(paths::socket_path);
    let mode = args
        .mode
        .or_else(|| match config.socket_mode() {
            Some("off") => Some(SocketMode::Off),
            Some("trusted") => Some(SocketMode::Trusted),
            Some("local") => Some(SocketMode::Local),
            _ => None,
        })
        .unwrap_or(SocketMode::Local);

    let token = match mode {
        SocketMode::Local => match args.token.clone() {
            Some(token) => Some(token),
            None => match auth::load_or_create_token(&paths::token_path()) {
                Ok(token) => Some(token),
                Err(error) => {
                    eprintln!("berth-gui: token: {error}");
                    std::process::exit(1);
                }
            },
        },
        SocketMode::Trusted | SocketMode::Off => args.token.clone(),
    };

    if mode == SocketMode::Trusted {
        let message = "trusted mode: any local process can drive this instance";
        log::line(message);
        eprintln!("berth-gui: {message}");
    }
    // An Android app cannot exec a sibling `berthd` from its APK, so the window
    // hosts its PTYs in-process there.
    #[cfg(target_os = "android")]
    let remote = None;
    #[cfg(not(target_os = "android"))]
    let remote = if mode == SocketMode::Off {
        None
    } else {
        remote_host(&config, mode, &token)
    };
    let host = match remote {
        Some(host) => host,
        None => {
            let host = SurfaceHost::local(PtyHost::with_engine(
                config.terminal_backend,
                config.scrollback_lines,
                config.graphics,
            ));
            if host.backend() != config.terminal_backend {
                let message = format!(
                    "terminalBackend {} is not in this build; using {}",
                    config.terminal_backend.name(),
                    host.backend().name()
                );
                log::line(&message);
                eprintln!("berth-gui: {message}");
            }
            host
        }
    };
    host.set_transport(token.clone(), Some(paths::display(&socket)));
    // An empty `shell` asks for the platform default. On Windows that is
    // PowerShell 7 when it is installed, and `cmd.exe` otherwise.
    host.set_default_shell(shells::effective(&config.shell));

    let mut builder = EventLoop::<UserEvent>::with_user_event();
    #[cfg(target_os = "android")]
    {
        use winit::platform::android::EventLoopBuilderExtAndroid;
        builder.with_android_app(app);
    }
    let event_loop = match builder.build() {
        Ok(event_loop) => event_loop,
        Err(error) => {
            eprintln!("berth-gui: event loop: {error}");
            std::process::exit(1);
        }
    };
    let proxy = event_loop.create_proxy();
    let wake = Arc::new(Wake::new({
        let proxy = proxy.clone();
        move || {
            let _ = proxy.send_event(UserEvent::Redraw);
        }
    }));
    host.set_waker({
        let wake = Arc::clone(&wake);
        Arc::new(move || wake.wake())
    });

    // The global hotkey needs an event loop on this thread; winit has one here.
    // A chord the platform refuses is logged rather than fatal: the quick
    // terminal is still reachable from the menu and the CLI.
    let hotkey = register_quick_hotkey(&config.quick.hotkey, &config.shortcuts, &proxy);

    let state = Arc::new(Mutex::new(AppState::default()));
    lock(&state).set_muted_providers(config.mute_providers.clone());
    // The core asks `SurfaceOps` to deliver a banner, and the request may arrive
    // on the server thread. The proxy puts the work back on the event loop,
    // where the window, the tray icon and the taskbar live.
    let ops = Arc::new(GuiOps {
        host: Arc::clone(&host),
        proxy: proxy.clone(),
        drafts: Arc::default(),
    });
    lock(&state).launches = config.launches.clone();
    // Saved layouts live in a file, not the session, so they survive a quit and
    // can be edited by hand. A corrupt file is reported once and left alone.
    let (layouts, layouts_problem) = berth_headless::load_layouts();
    if let Some(problem) = layouts_problem {
        log::line(&format!("layouts: {problem}"));
        eprintln!("berth-gui: layouts: {problem}");
    }
    lock(&state).layouts = layouts;
    if !args.no_restore {
        match restore_session_with(
            &state,
            host.as_ref(),
            RestorePolicy {
                keep_launch_flags: config.restore_launch_flags,
                claude_bypass_permissions: config.claude_bypass_permissions,
                resume_args: config
                    .resume_args
                    .iter()
                    .map(|(provider, args)| (provider.clone(), args.clone()))
                    .collect(),
            },
        ) {
            Ok(0) => {}
            Ok(count) => println!("berth-gui: restored {count} session(s)"),
            Err(error) => eprintln!("berth-gui: restore skipped: {error}"),
        }
    }
    // Suppressing the close is only for the restore's reset; from here on a
    // user close must end the terminal.
    host.release_adoptions();
    if lock(&state).workspaces.is_empty()
        && let Err(error) = lock(&state).create_workspace(Some("1"), None, None, host.as_ref())
    {
        // A spawn the OS refuses must not take the window with it: the session
        // may be recoverable from the palette, but a process that exits without
        // ever showing a frame looks like the app never started.
        log::line(&format!("could not create workspace: {error}"));
        eprintln!("berth-gui: could not create workspace: {error}");
    }

    let mut server: Option<ServerHandle> = None;
    if mode != SocketMode::Off {
        let save_state = Arc::clone(&state);
        let server_config = ServerConfig::new(socket.clone(), mode)
            .with_audit_path(paths::log_dir().map(|dir| dir.join("audit.ndjson")));
        let server_config = match &token {
            Some(token) => server_config.token(token.clone()),
            None => server_config,
        };
        match Server::new(server_config, Arc::clone(&state), ops.clone())
            .on_session_save(Arc::new(move || {
                if let Err(error) = save_session(&save_state) {
                    eprintln!("berth-gui: session.save: {error}");
                }
            }))
            .on_request({
                let wake = Arc::clone(&wake);
                Arc::new(move || wake.wake())
            })
            .start()
        {
            Ok(handle) => {
                println!(
                    "berth-gui {} · socket {} · auth {}",
                    env!("CARGO_PKG_VERSION"),
                    paths::display(handle.path()),
                    mode.as_str()
                );
                server = Some(handle);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                log::line(&format!("endpoint busy: {error}"));
                // A second launch is how a Windows user asks for the window they
                // already have. Raise that instance instead of failing.
                #[cfg(windows)]
                if win32::notify::activate_existing() {
                    println!("berth-gui: raised the running instance");
                    std::process::exit(0);
                }
                eprintln!("berth-gui: {error}");
                eprintln!("berth-gui: close the other instance, or pass --socket with a new path");
                std::process::exit(1);
            }
            Err(error) => eprintln!("berth-gui: server not started: {error}"),
        }
    }

    {
        let proxy = proxy.clone();
        if let Err(error) = ctrlc::set_handler(move || {
            let _ = proxy.send_event(UserEvent::Quit);
        }) {
            eprintln!("berth-gui: signal handler: {error}");
        }
    }
    event_loop.set_control_flow(ControlFlow::Wait);
    let wallpaper = config
        .wallpaper
        .source()
        .and_then(|source| wallpaper::Wallpaper::load(&source))
        .map(Arc::new);
    let mut app = Gui {
        state,
        host,
        drafts: Arc::clone(&ops.drafts),
        ops,
        server,
        theme: config.theme(),
        wallpaper,
        system_light: false,
        font_zoom: 0.0,
        config,
        font: None,
        chrome_font: None,
        font_job: None,
        chrome_job: None,
        clipboard: clipboard::Clipboard::new().ok(),
        smoke: args.smoke_ms.map(Duration::from_millis),
        smoke_png: args.smoke_png,
        started: Instant::now(),
        window: None,
        context: None,
        surface: None,
        sized: HashMap::new(),
        pointer: (0.0, 0.0),
        modifiers: ModifiersState::empty(),
        title: String::new(),
        ready: false,
        exit_code: 0,
        scale: 1.0,
        sidebar_visible: true,
        sidebar_collapsed: false,
        sidebar_width: 0.0,
        sidebar_scroll: 0,
        drag: Drag::None,
        selection: HashMap::new(),
        last_selection: None,
        search_marks: SearchMarks::default(),
        hooks_notice: None,
        skills_notice: None,
        prompt_timing: None,
        scroll: HashMap::new(),
        last_meta: HashMap::new(),
        flashes: HashMap::new(),
        last_click: None,
        exit_announced: HashMap::new(),
        window_focused: true,
        overlay: None,
        menu_open: None,
        menu_selected: 0,
        sessions: Vec::new(),
        sessions_at: None,
        mouse_down: None,
        touch_ids: HashSet::new(),
        touch_pointer: None,
        touch_last_y: HashMap::new(),
        preedit: None,
        a11y: None,
        a11y_active: false,
        a11y_text: String::new(),
        a11y_signature: String::new(),
        attention_filter: AttentionFilter::default(),
        attention_grouped: false,
        proxy: proxy.clone(),
        wake: Arc::clone(&wake),
        blink_shown: true,
        has_blinking_content: false,
        ime_cursor: None,
        autoscroll: false,
        last_paint: None,
        repaint_deferred: false,
        cursor_icon: CursorIcon::Default,
        last_detect: Instant::now(),
        last_sweep: Instant::now(),
        save_due: None,
        save_seq: 0,
        quit: false,
        captured: false,
        frames: sync_output::FrameHold::default(),
        focus_reported: None,
        pending_clipboard: VecDeque::new(),
        stash: HashMap::new(),
        core_of: HashMap::new(),
        tab_scroll: HashMap::new(),
        sidebar_filter: String::new(),
        sidebar_filter_active: false,
        geometry_due: None,
        branch: RefCell::new(BranchCache::default()),
        prompt_surfaces: HashSet::new(),
        copy_mode: None,
        paste_history: paste_history::PasteHistory::new(),
        _hotkey: hotkey,
        quick_pending: None,
        output_rules: rules,
        session_log: match (session_log, paths::log_dir()) {
            (true, Some(dir)) => session_log::SessionLog::new(dir.join("sessions")),
            // Nothing to log to: say so rather than pretending it is on.
            (true, None) => {
                eprintln!("berth-gui: sessionLog is on but there is no log directory");
                session_log::SessionLog::disabled()
            }
            (false, _) => session_log::SessionLog::disabled(),
        },
        logged: HashMap::new(),
        dropped: Vec::new(),
        recent: Vec::new(),
        live_refresh_at: Instant::now(),
        picking_wallpaper: false,
        osc_surfaces: HashMap::new(),
        held_sends: VecDeque::new(),
    };

    if let Err(error) = event_loop.run_app(&mut app) {
        eprintln!("berth-gui: {error}");
        std::process::exit(1);
    }
    if app.exit_code != 0 {
        std::process::exit(app.exit_code);
    }
}

/// Ask the event loop for a repaint from any thread, coalescing a burst (a
/// child printing a screenful) into one wake.
struct Wake {
    pending: AtomicBool,
    notify: Arc<dyn Fn() + Send + Sync>,
}

impl Wake {
    fn new(notify: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            pending: AtomicBool::new(false),
            notify: Arc::new(notify),
        }
    }

    fn wake(&self) {
        if !self.pending.swap(true, Ordering::AcqRel) {
            (self.notify)();
        }
    }

    /// Called once the loop has picked the wake up, so the next change wakes
    /// it again.
    fn clear(&self) {
        self.pending.store(false, Ordering::Release);
    }
}

/// Events the window sends itself: a repaint request from a pty thread or the
/// socket server, accessibility requests, and a clean-quit request from the
/// signal handler.
enum UserEvent {
    /// Something outside the event loop changed: pty output, an exit, or a
    /// request handled by the socket server.
    Redraw,
    A11y(accesskit_winit::Event),
    /// The global quick-terminal hotkey fired. Emitted from the hotkey
    /// manager's own thread, so the work hops to the event loop like a wake.
    QuickTerminal,
    Quit,
    /// A banner the core asked the window to show, queued onto this thread.
    Notify {
        route: Route,
        title: String,
        body: String,
    },
    /// The user clicked a banner: select what raised it.
    NotificationActivated {
        route: Route,
    },
    /// A text send that arrived while the user was typing in that surface, and
    /// will be retried once the draft settles or the deadline passes.
    HeldSend {
        surface_id: String,
        text: String,
        due: std::time::Instant,
    },
    /// A choice from the system menu bar, encoded as an item tag.
    #[cfg(any(target_os = "macos", windows))]
    Menu {
        tag: isize,
        /// The native handle the menu belonged to. Windows only: the macOS bar
        /// is application-wide, so there is nothing to disambiguate.
        #[cfg(windows)]
        window: isize,
    },
    /// A tray icon command on Windows.
    #[cfg(windows)]
    Tray(win32::notify::TrayCommand),
}

impl From<accesskit_winit::Event> for UserEvent {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::A11y(event)
    }
}

/// Whether the platform draws the application menu itself, in which case the
/// window paints no bar and reserves no row for one.
fn native_menus() -> bool {
    cfg!(any(target_os = "macos", windows))
}

/// The panel lists the newest rows; `agent.inbox` serves the rest.
const INBOX_PANEL_ROWS: usize = 200;

/// The project license and bundled third-party notices for the Licenses panel.
fn license_lines() -> Vec<String> {
    let mut lines: Vec<String> = include_str!("../../../../LICENSE")
        .lines()
        .map(str::to_string)
        .collect();
    lines.push(String::new());
    lines.push("Third-party notices (THIRD-PARTY-NOTICES.md)".to_string());
    lines.extend(
        include_str!("../../../../THIRD-PARTY-NOTICES.md")
            .lines()
            .map(str::to_string),
    );
    lines
}

/// One attention row: notification id, workspace, surface and display row.
type AttentionEntry = (String, Option<String>, Option<String>, panel::PanelRow);
/// The same row with its workspace name for grouping.
type GroupedAttentionRow = (
    String,
    Option<String>,
    Option<String>,
    panel::PanelRow,
    Option<String>,
);

/// How long ago an inbox entry happened, in the shortest readable form.
fn age_label(ts_ms: u64, now_ms: u64) -> String {
    let secs = now_ms.saturating_sub(ts_ms) / 1000;
    match secs {
        0..=9 => "just now".to_string(),
        10..=59 => format!("{secs}s ago"),
        60..=3599 => format!("{}m ago", secs / 60),
        3600..=86_399 => format!("{}h ago", secs / 3600),
        _ => format!("{}d ago", secs / 86_400),
    }
}

/// The highest OSC 9;4 progress across one window's workspaces. One build at
/// 40% and another at 90% means 90% done, not two bars.
#[cfg(windows)]
fn window_progress_in(state: &AppState, window_id: &str) -> Option<f32> {
    let workspaces: HashSet<&str> = state
        .workspaces
        .iter()
        .filter(|workspace| ui::in_window(workspace, Some(window_id)))
        .map(|workspace| workspace.id.as_str())
        .collect();
    state
        .surfaces
        .values()
        .filter(|surface| workspaces.contains(surface.workspace_id.as_str()))
        .filter_map(|surface| surface.progress)
        .reduce(f32::max)
}

/// The unacknowledged notifications that belong to one window, and whether any
/// of them is an error. A notification with no workspace is shown on the active
/// window, which is where the program that raised it ran.
#[cfg(windows)]
fn window_attention(state: &AppState, window_id: &str, is_active: bool) -> (u32, bool) {
    let mut count = 0;
    let mut is_error = false;
    for notification in state.notifications.iter().filter(|item| !item.acked) {
        let belongs = match notification
            .workspace_id
            .as_deref()
            .and_then(|id| state.workspace(id))
        {
            Some(workspace) => ui::in_window(workspace, Some(window_id)),
            None => is_active,
        };
        if !belongs {
            continue;
        }
        count += 1;
        if notification.level == berth_core::model::NotifLevel::Error {
            is_error = true;
        }
    }
    (count, is_error)
}

#[derive(Clone, Debug)]
struct SearchHighlight {
    surface_id: String,
    line: usize,
    col: usize,
    len: usize,
}

/// The results of a closed search panel, kept so the hits stay tinted after
/// the list is dismissed. `current` is the one the panel was on.
#[derive(Default)]
struct SearchMarks {
    /// Hits per surface, so each pane tints only its own rows.
    by_surface: HashMap<String, Vec<search::Span>>,
    current: Option<SearchHighlight>,
}

/// Which notifications the attention panel lists. Cycle with `f`; `all` is
/// the default so a new user never misses one because a filter stuck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum AttentionFilter {
    #[default]
    All,
    NeedsInput,
    Errors,
}

impl AttentionFilter {
    fn next(self) -> Self {
        match self {
            Self::All => Self::NeedsInput,
            Self::NeedsInput => Self::Errors,
            Self::Errors => Self::All,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::NeedsInput => "needs you",
            Self::Errors => "errors",
        }
    }

    fn matches(self, level: berth_core::model::NotifLevel) -> bool {
        use berth_core::model::NotifLevel;
        match self {
            Self::All => true,
            Self::NeedsInput => level == NotifLevel::NeedsInput,
            Self::Errors => level == NotifLevel::Error,
        }
    }
}

/// A modal panel over the window. Both variants are lists driven by the core.
enum Overlay {
    Palette {
        query: String,
        selected: usize,
        /// The filtered rows for `query`, built once when the query changes
        /// instead of on every paint.
        entries: Vec<PaletteEntry>,
    },
    Attention {
        selected: usize,
    },
    /// The agent inbox: transitions, notifications and usage for this window.
    Inbox {
        selected: usize,
    },
    Settings {
        selected: usize,
        /// The action whose next chord is being captured.
        recording: Option<config::Action>,
    },
    /// Multi-line paste preview. The text is sent only on confirmation.
    Confirm {
        text: String,
    },
    /// A tab, workspace or group name being edited.
    Rename {
        target: RenameTarget,
        value: String,
    },
    /// Search every pane of the workspace: literal or regex, whole-word
    /// optional, case-insensitive.
    Search {
        /// One buffer per pane, captured when the panel opened.
        panes: Vec<search::PaneBuffer>,
        query: String,
        options: search::Options,
        /// The compiled query, so a keystroke does not recompile per pane.
        compiled: search::Query,
        hits: Vec<search::Hit>,
        selected: usize,
    },
    /// A program asked to read the clipboard; allow or deny.
    ClipboardRead {
        surface_id: String,
        selection: String,
        selected: usize,
    },
    /// The last few clipboard entries, newest first, to paste one of them.
    PasteHistory {
        selected: usize,
    },
    /// The tabs a pane's strip cannot show.
    TabMenu {
        pane_id: String,
        selected: usize,
    },
    /// Right-click actions for a tab or pane.
    Context {
        surface_id: Option<String>,
        pane_id: Option<String>,
        selected: usize,
    },
    /// A read-only preview of another terminal without leaving this tab.
    Peek {
        surface_id: String,
    },
    /// The project license and bundled third-party notices.
    Licenses {
        selected: usize,
    },
}

#[derive(Clone, Debug)]
enum RenameTarget {
    Tab(String),
    Workspace(String),
    Group(String),
}

impl Overlay {
    fn selected(&self) -> usize {
        match self {
            Overlay::Palette { selected, .. }
            | Overlay::Attention { selected }
            | Overlay::Inbox { selected }
            | Overlay::Settings { selected, .. }
            | Overlay::Licenses { selected } => *selected,
            Overlay::ClipboardRead { selected, .. } | Overlay::PasteHistory { selected } => {
                *selected
            }
            Overlay::TabMenu { selected, .. } | Overlay::Context { selected, .. } => *selected,
            Overlay::Rename { .. } | Overlay::Confirm { .. } | Overlay::Peek { .. } => 0,
            Overlay::Search { selected, .. } => *selected,
        }
    }

    fn select(&mut self, index: usize) {
        match self {
            Overlay::Palette { selected, .. }
            | Overlay::Attention { selected }
            | Overlay::Inbox { selected }
            | Overlay::Settings { selected, .. }
            | Overlay::Search { selected, .. }
            | Overlay::ClipboardRead { selected, .. }
            | Overlay::PasteHistory { selected }
            | Overlay::TabMenu { selected, .. }
            | Overlay::Context { selected, .. }
            | Overlay::Licenses { selected } => *selected = index,
            Overlay::Rename { .. } | Overlay::Confirm { .. } | Overlay::Peek { .. } => {}
        }
    }
}

/// Hard cap on palette rows so a huge session cannot make each frame allocate
/// without bound.
const MAX_PALETTE_ROWS: usize = 500;

/// One row in the command palette. The palette indexes more than the chord
/// table, so a row is what to run rather than only which action it is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PaletteEntry {
    Action(config::Action),
    /// A configured profile, opened as a tab or as a workspace.
    Launch {
        name: String,
        workspace: bool,
    },
    /// A configured one-shot command.
    Command(String),
    /// A saved layout, opened as a workspace.
    Layout(String),
    /// Save the visible workspace's tree under this name.
    SaveLayout(String),
    /// Switch to a workspace by id, labelled with its name.
    Workspace {
        id: String,
        name: String,
    },
    /// Switch to a tab (a surface) by id.
    Tab {
        surface_id: String,
        label: String,
        /// One-based pane number, so identical tab titles stay distinguishable.
        pane: usize,
    },
    /// Toggle a group's collapsed state.
    Group {
        id: String,
        name: String,
        collapsed: bool,
    },
}

impl PaletteEntry {
    fn label(&self) -> String {
        match self {
            PaletteEntry::Action(action) => action.label().to_string(),
            PaletteEntry::Launch {
                name,
                workspace: true,
            } => format!("{name} Workspace"),
            PaletteEntry::Launch { name, .. } => format!("Launch {name}"),
            PaletteEntry::Command(name) => format!("Command {name}"),
            PaletteEntry::Layout(name) => format!("Layout {name}"),
            PaletteEntry::SaveLayout(name) => format!("Save Layout {name}"),
            PaletteEntry::Workspace { name, .. } => format!("Workspace {name}"),
            PaletteEntry::Tab { label, .. } => format!("Tab {label}"),
            PaletteEntry::Group { name, .. } => format!("Group {name}"),
        }
    }

    fn detail(&self, shortcuts: &config::Shortcuts) -> String {
        match self {
            PaletteEntry::Action(action) => shortcuts.label(*action),
            PaletteEntry::Launch { .. } => String::from("profile"),
            PaletteEntry::Command(_) => String::from("command"),
            PaletteEntry::Layout(_) => String::from("layout"),
            PaletteEntry::SaveLayout(_) => String::from("save"),
            PaletteEntry::Workspace { .. } => String::from("go"),
            PaletteEntry::Tab { pane, .. } => format!("pane {pane}"),
            PaletteEntry::Group { collapsed, .. } => {
                if *collapsed {
                    String::from("expand")
                } else {
                    String::from("collapse")
                }
            }
        }
    }

    /// Whether picking this entry is safe to repeat. Recency puts the last
    /// pick on row 0, which the palette preselects, so a destructive action
    /// would be one Enter away on open.
    fn repeat_safe(&self) -> bool {
        match self {
            PaletteEntry::Action(action) => matches!(
                action,
                // Navigation, toggles and searches repeat harmlessly.
                config::Action::Palette
                    | config::Action::Search
                    | config::Action::Settings
                    | config::Action::ShowAttention
                    | config::Action::ShowInbox
                    | config::Action::JumpAttention
                    | config::Action::SidebarFilter
                    | config::Action::ToggleSidebar
                    | config::Action::NextTab
                    | config::Action::PreviousTab
                    | config::Action::NextPane
                    | config::Action::PreviousPane
                    | config::Action::FocusLeft
                    | config::Action::FocusRight
                    | config::Action::FocusUp
                    | config::Action::FocusDown
                    | config::Action::NextWindow
                    | config::Action::PreviousPrompt
                    | config::Action::NextPrompt
                    | config::Action::CopyMode
                    | config::Action::PasteHistory
                    | config::Action::ZoomIn
                    | config::Action::ZoomOut
                    | config::Action::ZoomReset
            ),
            // Switching to a workspace, tab or group is a navigation, not a
            // change, and a launch repeats cleanly.
            _ => true,
        }
    }

    /// A stable key for recent-choice ranking. Actions and named things have
    /// natural names; the id-keyed rows use it so two workspaces with the same
    /// name are still distinct.
    fn recent_key(&self) -> String {
        match self {
            PaletteEntry::Action(action) => format!("action:{}", action.key()),
            PaletteEntry::Launch { name, workspace } => {
                format!("launch:{}{}", if *workspace { "w:" } else { "" }, name)
            }
            PaletteEntry::Command(name) => format!("command:{name}"),
            PaletteEntry::Layout(name) => format!("layout:{name}"),
            PaletteEntry::SaveLayout(name) => format!("save-layout:{name}"),
            PaletteEntry::Workspace { id, .. } => format!("workspace:{id}"),
            PaletteEntry::Tab { surface_id, .. } => format!("tab:{surface_id}"),
            PaletteEntry::Group { id, .. } => format!("group:{id}"),
        }
    }

    fn row(&self, shortcuts: &config::Shortcuts) -> panel::PanelRow {
        panel::PanelRow {
            label: self.label(),
            detail: self.detail(shortcuts),
            color: None,
        }
    }
}

/// What the pointer is holding, if anything.
enum Drag {
    None,
    Divider(Divider),
    /// A workspace row being dragged to a new position.
    Workspace {
        id: String,
        last_target: Option<String>,
    },
    SidebarWidth {
        start_x: f64,
        start_width: f64,
    },
    /// A file is hovering over the window. winit reports each file
    /// separately, so this only marks the drop target for the frame.
    FileDrop,
    /// A tab being dragged along its strip.
    Tab {
        surface_id: String,
        pane_id: String,
        start_x: usize,
    },
}

struct Click {
    at: Instant,
    point: (usize, usize),
    target: ClickTarget,
}

#[derive(Clone, PartialEq, Eq)]
enum ClickTarget {
    Pane(String),
    Tab(String),
    TabStrip(String),
    SidebarEmpty,
    WorkspaceRow(String),
    GroupRow(String),
}

/// Hit boxes for the painted menu bar and, when one is open, its dropdown.
struct MenuBarGeometry {
    /// Each title's clickable rect, with the menu index it opens.
    titles: Vec<(Rect, usize)>,
    open: Option<MenuGeometry>,
}

/// One open dropdown: its frame and the selectable rows.
struct MenuGeometry {
    panel: Rect,
    /// One hit box per visible row, `None` for a separator.
    rows: Vec<(Rect, Option<menu::Row>)>,
}

/// The metadata last applied to the core, so a frame only emits changes.
#[derive(PartialEq, Default)]
struct AppliedMeta {
    title: Option<String>,
    cwd: Option<String>,
    bells: u32,
    progress: Option<Option<f32>>,
}

struct Gui {
    state: Arc<Mutex<AppState>>,
    host: Arc<SurfaceHost>,
    /// The `SurfaceOps` the core sees: the host, plus the window's own delivery
    /// for a notification.
    ops: Arc<GuiOps>,
    server: Option<ServerHandle>,
    theme: Theme,
    /// The picture drawn behind the terminal, decoded once per source. Held
    /// behind an `Arc` so the paint pass can borrow the pixels without keeping
    /// a borrow of `self` alive across the font lookups.
    wallpaper: Option<Arc<wallpaper::Wallpaper>>,
    /// Whether the OS currently reports a light appearance, from the window's
    /// theme and the `ThemeChanged` event.
    system_light: bool,
    /// Session offset from `config.font_size` that the zoom chords set.
    font_zoom: f32,
    config: Config,
    font: Option<FontRenderer>,
    chrome_font: Option<FontRenderer>,
    font_job: Option<font::FontSlot>,
    chrome_job: Option<font::FontSlot>,
    clipboard: Option<clipboard::Clipboard>,
    smoke: Option<Duration>,
    smoke_png: Option<PathBuf>,
    started: Instant,
    window: Option<Arc<Window>>,
    context: Option<softbuffer::Context<Arc<Window>>>,
    surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    sized: HashMap<String, (u16, u16, u32, u32)>,
    pointer: (f64, f64),
    modifiers: ModifiersState,
    title: String,
    ready: bool,
    exit_code: i32,
    scale: f64,
    sidebar_visible: bool,
    /// The collapsed rail: the sidebar narrows to an icon strip instead of
    /// hiding, so its workspaces and the expand toggle stay reachable.
    sidebar_collapsed: bool,
    sidebar_width: f64,
    sidebar_scroll: usize,
    drag: Drag,
    selection: HashMap<String, Selection>,
    /// The surface that last held a selection, so copy still works when focus
    /// and the selection disagree.
    last_selection: Option<String>,
    /// The search hits to tint, per pane, plus the one the panel was on.
    search_marks: SearchMarks,
    /// Last result of the Settings "reinstall hooks" row.
    hooks_notice: Option<String>,
    /// Last result of the Settings "reinstall skills" row.
    skills_notice: Option<String>,
    /// How long the command above the prompt the user just jumped to took,
    /// shown in the status line for a moment. Keyed by surface so a switch to
    /// another pane does not leave one pane's timing beside another's name.
    prompt_timing: Option<(String, String, Instant)>,
    scroll: HashMap<String, usize>,
    last_meta: HashMap<String, AppliedMeta>,
    flashes: HashMap<String, Instant>,
    last_click: Option<Click>,
    exit_announced: HashMap<String, bool>,
    window_focused: bool,
    overlay: Option<Overlay>,
    /// Index of the open menu dropdown, if any.
    menu_open: Option<usize>,
    /// Selected row index inside the open menu.
    menu_selected: usize,
    /// Sessions read from disk for the Sessions menu, refreshed when the menu
    /// opens and whenever the window regains focus.
    sessions: Vec<sessions::PastSession>,
    sessions_at: Option<Instant>,
    last_detect: Instant,
    last_sweep: Instant,
    /// Button currently held, for drag reports and local selection.
    mouse_down: Option<MouseButton>,
    /// Touches currently down, so the pointer and two-finger scroll know how
    /// many fingers are on the glass.
    touch_ids: HashSet<u64>,
    /// The single finger driving the mouse pointer, when one is down.
    touch_pointer: Option<u64>,
    /// Last y of each finger, in physical pixels, for two-finger scroll deltas.
    touch_last_y: HashMap<u64, f64>,
    /// Composing text from an input method, shown at the cursor until commit.
    preedit: Option<String>,
    a11y: Option<accesskit_winit::Adapter>,
    a11y_active: bool,
    a11y_text: String,
    /// Sidebar and tab names the last published tree carried.
    a11y_signature: String,
    /// The attention panel's level filter; survives switching windows.
    attention_filter: AttentionFilter,
    /// Group the attention list by workspace instead of newest-first.
    attention_grouped: bool,
    proxy: EventLoopProxy<UserEvent>,
    wake: Arc<Wake>,
    /// Blink phase of the last frame, so a phase flip is what schedules a
    /// repaint instead of a fixed frame timer.
    blink_shown: bool,
    /// Set at paint time when visible content blinks, so the loop wakes on the
    /// phase edge only then.
    has_blinking_content: bool,
    /// Cursor cell and pixel origin the IME window was last placed at.
    ime_cursor: Option<(String, u16, u16, i32, i32)>,
    /// Set by `tick_selection_autoscroll` while a drag sits past a pane edge,
    /// so the loop keeps a frame cadence only while scrolling.
    autoscroll: bool,
    /// When the last frame was presented. A pty wake that lands within
    /// [`MIN_FRAME_GAP`] of it is deferred instead of painted, so a burst of
    /// reads from a fast TUI cannot repaint faster than the display needs and
    /// starve the reader's own thread.
    last_paint: Option<Instant>,
    /// A pty wake arrived too soon after the last frame; `about_to_wait`
    /// schedules one repaint when the gap has elapsed.
    repaint_deferred: bool,
    cursor_icon: CursorIcon,
    save_due: Option<Instant>,
    save_seq: u64,
    /// Set when a one-frame run (PNG smoke) has written its frame.
    quit: bool,
    captured: bool,
    /// The frame each surface last showed, held while a program has DECSET
    /// 2026 set.
    frames: sync_output::FrameHold,
    /// The surface we last told the program has focus.
    focus_reported: Option<String>,
    /// OSC 52 read requests waiting for the modal confirmation.
    pending_clipboard: VecDeque<(String, String)>,
    /// Windows that are not the one currently taking events. The active
    /// window's state stays in the fields above so every existing helper keeps
    /// working; switching swaps a `WinStash` in and out.
    stash: HashMap<WindowId, WinStash>,
    /// Native window id to the core window that owns it.
    core_of: HashMap<WindowId, String>,
    /// First visible tab of a pane whose tabs overflow the strip.
    tab_scroll: HashMap<String, usize>,
    sidebar_filter: String,
    /// The sidebar filter field is taking keystrokes.
    sidebar_filter_active: bool,
    /// Debounced geometry write after a move or resize.
    geometry_due: Option<Instant>,
    /// The focused pane's git branch, cached so the status line does not walk
    /// the filesystem every frame.
    branch: RefCell<BranchCache>,
    /// Surfaces whose program emits OSC 133 prompt marks. Only these panes
    /// spend columns on the gutter.
    prompt_surfaces: HashSet<String>,
    /// The copy-mode session, while one is open. It captures every key before
    /// the shell sees it.
    copy_mode: Option<copymode::CopyMode>,
    /// The last few clipboards, in memory only.
    paste_history: paste_history::PasteHistory,
    /// The registered global hotkey. Kept only so the manager lives for the
    /// session: dropping it unregisters the chord, so it is never read.
    _hotkey: Option<global_hotkey::GlobalHotKeyManager>,
    /// The quick window the hotkey asked for, until its native window exists.
    quick_pending: Option<String>,
    /// Regexes that tint the rows they match.
    output_rules: output_rules::Rules,
    /// Per-pane session logs, when `sessionLog` is on.
    session_log: session_log::SessionLog,
    /// Paths dropped since the last frame, typed together as one command line.
    dropped: Vec<String>,
    /// Palette keys the user picked in this window, most recent first, so the
    /// palette opens on the thing they keep reaching for here.
    recent: Vec<String>,
    /// How much of each pane has been written to its log, so output already
    /// logged is not written twice.
    logged: HashMap<String, usize>,
    /// Set while the wallpaper picker is up. On macOS the dialog runs a nested
    /// event loop, so a keypress can re-enter the window's handler while it is
    /// open; without this a second dialog would stack on the first.
    picking_wallpaper: bool,
    /// When each surface last reported agent status through OSC 7501. Passive
    /// detection stays out of the way for a while, because a program that
    /// reports status itself should not also be guessed at.
    osc_surfaces: HashMap<String, Instant>,
    /// Text sends waiting for the user's draft to settle. Drained on the event
    /// loop tick.
    held_sends: VecDeque<HeldSend>,
    /// When the user last typed into each surface. Shared with `GuiOps`, which
    /// stamps the same map when a held send is requested.
    drafts: Arc<Mutex<HashMap<String, Instant>>>,
    /// Last time search and copy-mode buffers were refreshed from the host.
    live_refresh_at: Instant,
}

/// How long a surface that reported OSC 7501 is exempt from passive detection.
const OSC_DETECT_GRACE: Duration = Duration::from_secs(10);

/// Map an OSC 7501 state word onto the typed agent state. Herdr's `blocked` is
/// "waiting for you", which is Berth's `waiting_input`; Berth's own `blocked`
/// is the error-level state. An unknown word has no mapping.
fn osc_state(word: &str) -> Option<berth_core::AgentState> {
    use berth_core::AgentState;
    Some(match word {
        "working" => AgentState::Thinking,
        "blocked" => AgentState::WaitingInput,
        "done" => AgentState::Done,
        "error" => AgentState::Errored,
        "idle" => AgentState::Idle,
        _ => return None,
    })
}

/// Last branch read for a cwd, with the time it was read. A cwd change or a
/// stale entry triggers a fresh read.
#[derive(Default)]
struct BranchCache {
    cwd: String,
    branch: Option<String>,
    at: Option<Instant>,
}

/// Per-window presentation state stored while another window is active.
struct WinStash {
    window: Arc<Window>,
    context: softbuffer::Context<Arc<Window>>,
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    pointer: (f64, f64),
    modifiers: ModifiersState,
    title: String,
    scale: f64,
    sidebar_visible: bool,
    sidebar_collapsed: bool,
    sidebar_width: f64,
    sidebar_scroll: usize,
    drag: Drag,
    overlay: Option<Overlay>,
    menu_open: Option<usize>,
    menu_selected: usize,
    window_focused: bool,
    a11y: Option<accesskit_winit::Adapter>,
    a11y_active: bool,
    a11y_text: String,
    a11y_signature: String,
    tab_scroll: HashMap<String, usize>,
    sidebar_filter: String,
    sidebar_filter_active: bool,
    copy_mode: Option<copymode::CopyMode>,
    paste_history: paste_history::PasteHistory,
    recent: Vec<String>,
}

/// The core's view of the window: the PTY host for everything terminal, and a
/// queued event for a notification, so the banner is shown on the event-loop
/// thread even when the request arrived on the socket's thread.
///
/// It deliberately holds no state handle: the core calls `notify_os` while it
/// owns the `AppState` lock (inside `dispatch`), so re-locking here would
/// deadlock the caller that produced the notification.
struct GuiOps {
    host: Arc<SurfaceHost>,
    proxy: EventLoopProxy<UserEvent>,
    /// When the user last typed into each surface, so a text send can hold off
    /// while a draft is in progress. Shared with the event loop, which stamps
    /// it on every keystroke.
    drafts: Arc<Mutex<HashMap<String, std::time::Instant>>>,
}

/// Text waiting for the user's draft to settle before it is typed in.
struct HeldSend {
    surface_id: String,
    text: String,
    /// Absolute deadline: the send goes in by then even if the user keeps
    /// typing, so a report can never be eaten by a busy prompt.
    due: std::time::Instant,
}

/// Decide whether a text send can go in now. A surface untouched for `hold_ms`
/// is safe; one typed in more recently holds until it quiets down.
fn send_is_clear(
    last_input: Option<std::time::Instant>,
    now: std::time::Instant,
    hold_ms: u64,
) -> bool {
    match last_input {
        None => true,
        Some(at) => now.saturating_duration_since(at).as_millis() >= u128::from(hold_ms),
    }
}

impl SurfaceOps for GuiOps {
    fn spawn(&self, req: SpawnRequest) -> Result<Spawned, CoreError> {
        self.host.spawn(req)
    }

    fn send_text(&self, surface_id: &str, text: &str) -> Result<(), CoreError> {
        self.host.send_text(surface_id, text)
    }

    /// Hold the text while the user is typing in this surface. The event loop
    /// drains the queue; when a send is held, the proxy wakes it so the send
    /// is retried on the next tick.
    fn send_text_held(&self, surface_id: &str, text: &str, hold_ms: u64) -> Result<(), CoreError> {
        let now = std::time::Instant::now();
        let last = lock(&self.drafts).get(surface_id).copied();
        if send_is_clear(last, now, hold_ms) {
            return self.host.send_text(surface_id, text);
        }
        let _ = self.proxy.send_event(UserEvent::HeldSend {
            surface_id: surface_id.to_string(),
            text: text.to_string(),
            due: now + std::time::Duration::from_millis(hold_ms),
        });
        Ok(())
    }

    fn send_key(&self, surface_id: &str, key: &str, mods: &[String]) -> Result<(), CoreError> {
        self.host.send_key(surface_id, key, mods)
    }

    fn read_text(
        &self,
        surface_id: &str,
        scope: ReadScope,
        max_bytes: usize,
    ) -> Result<Readback, CoreError> {
        self.host.read_text(surface_id, scope, max_bytes)
    }

    fn close(&self, surface_id: &str) -> Result<(), CoreError> {
        self.host.close(surface_id)
    }

    fn focus(&self, surface_id: &str) -> Result<(), CoreError> {
        self.host.focus(surface_id)
    }

    fn resize(&self, surface_id: &str, cols: u16, rows: u16) -> Result<(), CoreError> {
        self.host.resize(surface_id, cols, rows)
    }

    fn resize_pixels(
        &self,
        surface_id: &str,
        cols: u16,
        rows: u16,
        pixels: Option<(u32, u32)>,
    ) -> Result<(), CoreError> {
        self.host.resize_pixels(surface_id, cols, rows, pixels)
    }

    fn pid_info(&self, surface_id: &str) -> Result<PidInfo, CoreError> {
        self.host.pid_info(surface_id)
    }

    fn notify_os(&self, notification: &Notification) -> Result<(), CoreError> {
        // `muteProviders` is the user's own switch for banners, and the core
        // already applied it before calling here; the row and the attention ring
        // stay either way.
        let _ = self.proxy.send_event(UserEvent::Notify {
            route: Route {
                notification_id: notification.id.clone(),
                workspace_id: notification.workspace_id.clone(),
                surface_id: notification.surface_id.clone(),
                agent_id: notification.agent_id.clone(),
            },
            title: notification.title.clone(),
            body: notification.body.clone(),
        });
        Ok(())
    }
}

impl ApplicationHandler<UserEvent> for Gui {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        // macOS draws the menus in the system bar; other platforms paint them
        // into the frame below. Installing is idempotent across resumes.
        #[cfg(target_os = "macos")]
        {
            self.refresh_sessions();
            macos_menu::install(&self.proxy, &self.config.shortcuts, &self.sessions);
            notify_macos::install(&self.proxy);
            sparkle::start();
        }
        // Windows has no application-wide menu: each native window gets one
        // when it is created. The tray icon is process-wide and survives the
        // window swap, so it is installed once here.
        #[cfg(windows)]
        {
            // The first window is built below and takes its rows from this
            // scan; later focus changes refresh the menu again.
            self.refresh_sessions();
            win32::notify::install(self.proxy.clone());
            win32::jumplist::install();
        }
        if self.window.is_some() || !self.stash.is_empty() {
            return;
        }
        // One native window per core window. A fresh state has none, so mint
        // the first one through the protocol and let reconcile build from it.
        let (windows, selected) = {
            let mut state = lock(&self.state);
            if state.windows.is_empty() {
                let request = Request {
                    id: serde_json::Value::Null,
                    method: "window.create".to_string(),
                    params: serde_json::json!({"name": "main"}),
                };
                let _ = berth_core::dispatch(&mut state, self.ops.as_ref(), &request);
            }
            (state.windows.clone(), state.selected_window.clone())
        };
        self.flush_events();

        for core in &windows {
            if let Err(error) = self.open_window(event_loop, core) {
                eprintln!("berth-gui: window: {error}");
                self.exit_code = 1;
                event_loop.exit();
                return;
            }
            self.stash_active();
        }
        let target = selected
            .as_deref()
            .and_then(|id| self.core_of.iter().find(|(_, core)| *core == id))
            .map(|(native, _)| *native)
            .or_else(|| self.stash.keys().next().copied());
        if let Some(id) = target {
            self.load_window(id);
        }
        trace_phase(self.started, "adapter");
        self.request_redraw();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if self.current_window_id() != Some(window_id) && !self.load_window(window_id) {
            return;
        }
        if let Some(window) = self.window.clone()
            && let Some(adapter) = self.a11y.as_mut()
        {
            adapter.process_event(&window, &event);
        }
        match event {
            WindowEvent::CloseRequested => {
                if self.window_count() <= 1 {
                    self.save_and_close();
                    event_loop.exit();
                    return;
                }
                if let Some(core_id) = self.current_core_window() {
                    let _ =
                        self.dispatch("window.close", serde_json::json!({"window_id": core_id}));
                }
                self.core_of.remove(&window_id);
                self.window = None;
                self.context = None;
                self.surface = None;
                self.a11y = None;
                self.overlay = None;
                self.drag = Drag::None;
                if let Some(next) = self.stash.keys().next().copied() {
                    self.load_window(next);
                }
                self.request_redraw();
            }
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                self.sync_scale();
                self.geometry_due = Some(Instant::now());
                self.request_redraw();
            }
            WindowEvent::Moved(_) => {
                self.geometry_due = Some(Instant::now());
            }
            WindowEvent::Focused(focused) => {
                self.window_focused = focused;
                // The session stores change while the window is elsewhere, so
                // the native menus are rebuilt when the user comes back.
                if focused
                    && self
                        .sessions_at
                        .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
                {
                    self.refresh_sessions();
                }
                #[cfg(windows)]
                if focused
                    && let Some(window) = &self.window
                    && let Some(hwnd) = win32::hwnd(window)
                {
                    // The user is looking at the window; stop the taskbar cue.
                    win32::taskbar::stop_flash(hwnd);
                }
                if !focused {
                    self.menu_open = None;
                }
                // The dropdown is dismissed like a menu: losing focus hides it.
                // The window and its shell stay alive, so the next press shows
                // the same session rather than a fresh one.
                if !focused
                    && let Some(core_id) = self.current_core_window()
                    && lock(&self.state)
                        .window(&core_id)
                        .is_some_and(|w| w.kind == berth_core::model::WindowKind::Quick)
                    && let Some(native) = self.current_window_id()
                {
                    self.hide_quick_window(native);
                }
                if !focused
                    && let Some(Overlay::ClipboardRead {
                        surface_id,
                        selection,
                        ..
                    }) = self.overlay.take()
                {
                    self.send_clipboard_response(&surface_id, &selection, None);
                }
                if focused {
                    // The dropdown is presented over the user's window and must
                    // not become the core's selected window: dismissing it
                    // restores the selection the user was working in.
                    if !self.active_core_is_quick()
                        && let Some(core_id) = self.current_core_window()
                    {
                        let _ = self
                            .dispatch("window.select", serde_json::json!({"window_id": core_id}));
                    }
                    if let Some(surface_id) = self.active_surface() {
                        let _ = self.host.focus(&surface_id);
                    }
                }
                self.request_redraw();
            }
            WindowEvent::ThemeChanged(theme) => {
                self.system_light = theme == winit::window::Theme::Light;
                self.theme = self.config.theme_with(self.system_light);
                self.request_redraw();
            }
            WindowEvent::Ime(ime) => self.ime(ime),
            WindowEvent::ModifiersChanged(modifiers) => {
                let was = keys::primary_held(self.modifiers);
                self.modifiers = modifiers.state();
                // Holding the chord modifier paints each workspace's number.
                if was != keys::primary_held(self.modifiers) {
                    self.request_redraw();
                }
            }
            WindowEvent::Touch(touch) => self.touch(touch),
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = (position.x, position.y);
                if self.mouse_down.is_some() && self.report_motion() {
                    return;
                }
                self.drag_to_pointer();
                self.update_cursor_icon();
                // The open dropdown highlights the row under the pointer.
                if self.menu_open.is_some() {
                    self.request_redraw();
                }
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button,
                ..
            } => self.mouse_pressed(button),
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button,
                ..
            } => self.mouse_released(button),
            WindowEvent::MouseWheel { delta, .. } => self.wheel(delta),
            // A drop types the paths into the pane under the pointer, the way
            // a user would: there is no way to hand a file to the program.
            WindowEvent::HoveredFile(_) => {
                // winit sends no pointer movement during a shell drag, so the
                // system cursor is consulted once here to light the right pane.
                #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
                self.pointer_at_cursor();
                self.drag = Drag::FileDrop;
                self.request_redraw();
            }
            WindowEvent::HoveredFileCancelled => {
                if matches!(self.drag, Drag::FileDrop) {
                    self.drag = Drag::None;
                }
                self.request_redraw();
            }
            WindowEvent::DroppedFile(path) => {
                #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
                self.pointer_at_cursor();
                self.drag = Drag::None;
                self.queue_drop(path);
            }
            WindowEvent::KeyboardInput { event, .. } => match event.state {
                ElementState::Pressed => self.key(event),
                ElementState::Released => self.key_release(event),
            },
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Redraw => {
                self.wake.clear();
                // Coalesce a burst of pty wakes into one frame. Painting every
                // read copies the whole grid and holds the screen lock the
                // reader needs; deferring a too-soon wake makes the pane update
                // sooner, not later, under continuous TUI output.
                if let Some(last) = self.last_paint
                    && last.elapsed() < MIN_FRAME_GAP
                {
                    self.repaint_deferred = true;
                } else {
                    self.request_redraw();
                }
            }
            UserEvent::QuickTerminal => self.show_quick_terminal(),
            UserEvent::Notify { route, title, body } => {
                self.show_notification(&route, &title, &body)
            }
            UserEvent::NotificationActivated { route } => self.activate_notification(route),
            UserEvent::HeldSend {
                surface_id,
                text,
                due,
            } => self.queue_held_send(HeldSend {
                surface_id,
                text,
                due,
            }),
            UserEvent::Quit => {
                self.save_and_close();
                event_loop.exit();
            }
            #[cfg(target_os = "macos")]
            UserEvent::Menu { tag, .. } => {
                if let Some(index) = menu::session_index(tag) {
                    self.resume_session(index);
                } else if let Some(entry) = menu::entry_for_tag(tag) {
                    self.menu_activate(menu::Row::Entry(entry));
                }
            }
            #[cfg(windows)]
            UserEvent::Menu { tag, window } => {
                // The click may have landed on a window that is not the loaded
                // one; the menu acts on the window the user chose it from.
                if let Some(id) = self.window_by_handle(window) {
                    self.switch_window(id);
                }
                if let Some(index) = menu::session_index(tag) {
                    self.resume_session(index);
                } else if let Some(entry) = menu::entry_for_tag(tag) {
                    self.menu_activate(menu::Row::Entry(entry));
                }
            }
            #[cfg(windows)]
            UserEvent::Tray(command) => self.tray_command(command),
            UserEvent::A11y(event) => match event.window_event {
                accesskit_winit::WindowEvent::InitialTreeRequested => {
                    self.a11y_active = true;
                    self.refresh_a11y();
                }
                accesskit_winit::WindowEvent::ActionRequested(request) => {
                    self.a11y_action(request);
                }
                accesskit_winit::WindowEvent::AccessibilityDeactivated => {
                    self.a11y_active = false;
                }
            },
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let smoke_done = self
            .smoke
            .is_some_and(|smoke| self.started.elapsed() >= smoke);
        let capture_pending = self.smoke_png.is_some() && !self.captured;
        if smoke_done && !capture_pending {
            if !self.ready {
                eprintln!("berth-gui: smoke finished before the first frame");
                self.exit_code = 1;
            }
            self.save_and_close();
            event_loop.exit();
            return;
        }
        self.tick_agents();
        self.tick_save();
        self.drain_held_sends();
        self.tick_selection_autoscroll();
        self.sync_focus_events();
        self.open_pending_clipboard();
        if self
            .geometry_due
            .is_some_and(|at| at.elapsed() >= Duration::from_millis(250))
        {
            self.geometry_due = None;
            self.persist_window_state();
        }
        self.sync_windows(event_loop);
        let selected_core = lock(&self.state).selected_window.clone();
        if let Some(core_id) = selected_core
            && !self.active_core_is_quick()
            && self.current_core_window().as_deref() != Some(core_id.as_str())
            && let Some(native) = self
                .core_of
                .iter()
                .find(|(_, core)| **core == core_id)
                .map(|(native, _)| *native)
        {
            self.switch_window(native);
            if let Some(window) = &self.window {
                window.focus_window();
            }
            self.request_redraw();
        }
        if self.frames.release_expired(Instant::now()) {
            self.request_redraw();
        }
        if self.a11y_active {
            self.refresh_a11y();
        }
        if self.quit {
            self.save_and_close();
            event_loop.exit();
            return;
        }
        // Repaint only when something changed. A pty read, a child exit or a
        // socket request arrives as `UserEvent::Redraw`; everything the window
        // does itself already called `request_redraw`.
        let blink_on = self.blink_on();
        if blink_on != self.blink_shown {
            self.blink_shown = blink_on;
            self.request_redraw();
        }
        self.expire_flashes();
        self.poll_daemon_recovery();
        self.refresh_live_panels();
        #[cfg(target_os = "macos")]
        self.sync_macos_attention();
        #[cfg(windows)]
        self.sync_taskbar();
        // A deferred pty wake paints once the gap since the last frame has
        // elapsed. Clearing the flag here means `next_deadline` stops waking for
        // it; the redraw sets `last_paint` again.
        if self.repaint_deferred
            && self
                .last_paint
                .is_none_or(|last| last.elapsed() >= MIN_FRAME_GAP)
        {
            self.request_redraw();
        }
        // The agent poll always schedules a deadline, so `Wait` is only a
        // fallback for a build with the poll compiled out.
        event_loop.set_control_flow(match self.next_deadline(Instant::now()) {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.server.take();
    }
}

/// Blinking text keeps the timer awake in any pane; a blinking cursor only
/// counts where it is drawn, which needs focus and no scrollback.
fn blinks_needing_timer(window_focused: bool, cursor_blinks: bool, cell_blinks: bool) -> bool {
    window_focused && (cursor_blinks || cell_blinks)
}

impl Gui {
    /// Keep search and copy-mode buffers live: output that arrives while
    /// either is open becomes searchable and selectable, at a bounded refresh
    /// rate so a fast producer does not copy scrollback on every tick.
    fn refresh_live_panels(&mut self) {
        if self.live_refresh_at.elapsed() < Duration::from_millis(300) {
            return;
        }
        let search_open = matches!(self.overlay, Some(Overlay::Search { .. }));
        let copy_open = self.copy_mode.is_some();
        if !search_open && !copy_open {
            return;
        }
        self.live_refresh_at = Instant::now();
        if search_open {
            let fresh = self.search_buffers();
            if let Some(Overlay::Search {
                panes,
                query,
                options,
                compiled,
                hits,
                selected,
            }) = self.overlay.as_mut()
            {
                let changed = fresh.len() != panes.len()
                    || fresh
                        .iter()
                        .zip(panes.iter())
                        .any(|(a, b)| a.surface_id != b.surface_id || a.lines != b.lines);
                if changed {
                    *panes = fresh;
                    let (new_compiled, new_hits) = Self::search_run(panes, query, *options);
                    *compiled = new_compiled;
                    *hits = new_hits;
                    *selected = panel::clamp_selection(*selected, hits.len());
                    let marks = Self::marks_from(hits);
                    let current = hits.get(*selected).cloned().map(|hit| SearchHighlight {
                        surface_id: hit.surface_id.clone(),
                        line: hit.line,
                        col: hit.col,
                        len: hit.len,
                    });
                    self.search_marks = SearchMarks {
                        by_surface: marks,
                        current,
                    };
                    self.request_redraw();
                }
            }
        }
        if let Some(mode) = self.copy_mode.as_ref() {
            let surface_id = mode.surface_id.clone();
            if let Ok(lines) = self.host.scrollback_lines(&surface_id)
                && lines != mode.lines
                && let Some(mode) = self.copy_mode.as_mut()
            {
                mode.refresh(lines);
                self.request_redraw();
            }
        }
    }

    /// A daemon that stopped killed every agent it hosted. Its surfaces were
    /// respawned as fresh shells; mark the agents errored so nobody mistakes
    /// them for still running, and let the user see what happened.
    fn poll_daemon_recovery(&mut self) {
        let recovered = self.host.take_recovered();
        if recovered.is_empty() {
            return;
        }
        let agents: Vec<String> = {
            let state = lock(&self.state);
            state
                .agents
                .values()
                .filter(|agent| recovered.contains(&agent.surface_id))
                .filter(|agent| agent.state != berth_core::AgentState::Errored)
                .map(|agent| agent.id.clone())
                .collect()
        };
        for agent_id in agents {
            let _ = self.dispatch(
                "agent.update",
                serde_json::json!({
                    "agent_id": agent_id,
                    "state": "errored",
                    "detail": "daemon stopped",
                }),
            );
        }
        log::line(&format!(
            "durability: recovered {} surface(s) after daemon stop",
            recovered.len()
        ));
        self.request_redraw();
    }

    /// Mirror the unacknowledged attention count onto the macOS dock badge
    /// and menu-bar item, so a hidden window still signals what needs a look.
    #[cfg(target_os = "macos")]
    fn sync_macos_attention(&self) {
        let count = lock(&self.state)
            .notifications
            .iter()
            .filter(|notification| !notification.acked)
            .count() as u32;
        macos_menu::set_attention(count);
    }

    /// Mirror progress and the attention count onto every window's taskbar
    /// button, so a window the user is not looking at still shows both.
    #[cfg(windows)]
    fn sync_taskbar(&self) {
        let state = lock(&self.state);
        let active = self.current_core_window();
        for (id, window) in self.native_windows() {
            let Some(core_id) = self.core_of.get(&id) else {
                continue;
            };
            let Some(hwnd) = win32::hwnd(window) else {
                continue;
            };
            win32::taskbar::set_progress(hwnd, window_progress_in(&state, core_id));
            let is_active = active.as_deref() == Some(core_id.as_str());
            let (count, is_error) = window_attention(&state, core_id, is_active);
            if count == 0 {
                win32::taskbar::set_badge(hwnd, 0, 0);
            } else {
                let rgb = if is_error {
                    self.theme.attention_error
                } else {
                    self.theme.attention_input
                };
                win32::taskbar::set_badge(hwnd, count, rgb);
            }
        }
    }

    /// Cursor blink phase: `true` draws the cursor. The loop wakes on the phase
    /// change, not on a frame timer.
    fn blink_on(&self) -> bool {
        let step = BLINK_INTERVAL.as_millis() as u64;
        (self.started.elapsed().as_millis() as u64 / step.max(1)).is_multiple_of(2)
    }

    fn needs_blink(&self) -> bool {
        self.has_blinking_content
    }

    /// Drop bells whose flash has finished, repainting once so the pane border
    /// returns to normal.
    fn expire_flashes(&mut self) {
        let before = self.flashes.len();
        self.flashes.retain(|_, at| at.elapsed() < FLASH_DURATION);
        if self.flashes.len() != before {
            self.request_redraw();
        }
        if self
            .prompt_timing
            .as_ref()
            .is_some_and(|(_, _, at)| at.elapsed() >= PROMPT_TIMING_DURATION)
        {
            self.prompt_timing = None;
            self.request_redraw();
        }
    }

    /// Show a command's duration in the status line after a jump. A prompt
    /// with nothing to report clears the notice, so a jump cannot leave the
    /// previous command's timing beside a different prompt.
    fn show_prompt_timing(&mut self, surface_id: &str, mark: Option<&prompt::PromptMark>) {
        let timing = mark.and_then(|mark| match (mark.duration_ms, mark.status) {
            (Some(ms), Some(status)) => {
                let outcome = if status == 0 { "ok" } else { "failed" };
                Some(format!("{} · {outcome}", format_duration(ms)))
            }
            // No status was reported, so the outcome is unknown: show only the
            // time rather than claiming success.
            (Some(ms), None) => Some(format_duration(ms)),
            (None, Some(status)) if status != 0 => Some(format!("exit {status}")),
            (None, _) => None,
        });
        self.prompt_timing = timing.map(|timing| (surface_id.to_string(), timing, Instant::now()));
    }

    /// When the loop next has to run with nothing else waking it: the blink
    /// edge, a flash ending, the autosave debounce, an agent sweep, or a drag
    /// that keeps auto-scrolling.
    fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let mut next: Option<Instant> = None;
        let mut consider = |at: Instant| {
            next = Some(match next {
                Some(current) => current.min(at),
                None => at,
            });
        };
        if self.needs_blink() {
            consider(next_blink_edge(self.started, now));
        }
        for at in self.flashes.values() {
            let end = *at + FLASH_DURATION;
            if end > now {
                consider(end);
            }
        }
        if let Some((_, _, at)) = &self.prompt_timing {
            let end = *at + PROMPT_TIMING_DURATION;
            if end > now {
                consider(end);
            }
        }
        if let Some(due) = self.save_due
            && due > now
        {
            consider(due);
        }
        // A held send wakes the loop at its hard deadline at the latest; the
        // draft-quiet check happens on that wake.
        for send in &self.held_sends {
            if send.due > now {
                consider(send.due);
            }
        }
        consider(self.last_detect + Duration::from_secs(1));
        consider(self.last_sweep + Duration::from_secs(30));
        if self.smoke.is_some() || (self.smoke_png.is_some() && !self.captured) {
            // A smoke run wakes on a frame cadence instead of spinning, and
            // exits once the frame is captured.
            consider(now + FRAME_INTERVAL);
        }
        if self.autoscroll {
            consider(now + FRAME_INTERVAL);
        }
        if self.repaint_deferred {
            // A pty wake was deferred to coalesce it; paint as soon as the
            // gap allows. `last_paint` is always set once a deferred wake
            // exists, so the fallback is unreachable but harmless.
            let at = self.last_paint.map_or(now, |last| last + MIN_FRAME_GAP);
            consider(if at > now {
                at
            } else {
                now + Duration::from_millis(1)
            });
        }
        if let Some(at) = self.frames.deadline() {
            // A wake can land a hair before the deadline; retry shortly rather
            // than leaving the pane held.
            consider(if at > now {
                at
            } else {
                now + Duration::from_millis(1)
            });
        }
        next
    }

    /// Tell the focused program when focus enters or leaves. A program opts in
    /// with CSI ?1004; the old surface gets FocusOut before the new gets FocusIn.
    fn sync_focus_events(&mut self) {
        if let Some(surface_id) = self.focus_reported.clone()
            && !self.host.is_focus_reporting(&surface_id).unwrap_or(false)
        {
            self.focus_reported = None;
        }
        let current = if self.window_focused {
            self.active_surface()
        } else {
            None
        };
        if self.focus_reported.as_deref() == current.as_deref() {
            return;
        }
        if let Some(old) = self.focus_reported.take() {
            let _ = self.host.send_bytes(&old, b"\x1b[O");
        }
        if let Some(new) = current
            && self.host.is_focus_reporting(&new).unwrap_or(false)
        {
            let _ = self.host.send_bytes(&new, b"\x1b[I");
            self.focus_reported = Some(new);
        }
    }

    /// Record that the user typed into `surface_id`, so a text send can wait for
    /// the draft to settle instead of interleaving with it.
    fn note_input(&mut self, surface_id: &str) {
        lock(&self.drafts).insert(surface_id.to_string(), Instant::now());
    }

    /// Accept a held send from the core. Net-new text arrives as an event; it
    /// joins the queue and the tick decides when to type it in.
    fn queue_held_send(&mut self, send: HeldSend) {
        self.held_sends.push_back(send);
        self.request_redraw();
    }

    /// Type in any send whose surface has been quiet for the hold period, or
    /// whose hard deadline has passed.
    fn drain_held_sends(&mut self) {
        if self.held_sends.is_empty() {
            return;
        }
        let now = Instant::now();
        let drafts = lock(&self.drafts).clone();
        let mut keep = VecDeque::with_capacity(self.held_sends.len());
        while let Some(send) = self.held_sends.pop_front() {
            let last = drafts.get(&send.surface_id).copied();
            let quiet =
                self.config.send_hold_ms == 0 || send_is_clear(last, now, self.config.send_hold_ms);
            if quiet || now >= send.due {
                if let Err(error) = self.host.send_text(&send.surface_id, &send.text) {
                    log::line(&format!("held send to {}: {error}", send.surface_id));
                }
            } else {
                keep.push_back(send);
            }
        }
        self.held_sends = keep;
    }

    /// Passive detection, the same cadence as the macOS shell: once a second for
    /// surfaces without an agent, then a stale sweep every 30 seconds.
    fn tick_agents(&mut self) {
        if self.last_detect.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_detect = Instant::now();
        let candidates: Vec<String> = {
            let state = lock(&self.state);
            state
                .surfaces
                .values()
                .filter(|surface| surface.pid.is_some())
                .filter(|surface| state.agent_for_surface(&surface.id).is_none())
                // A program that reports OSC 7501 has said what it is; do not
                // also guess at it for a while.
                .filter(|surface| {
                    self.osc_surfaces
                        .get(&surface.id)
                        .is_none_or(|at| at.elapsed() >= OSC_DETECT_GRACE)
                })
                .map(|surface| surface.id.clone())
                .collect()
        };
        for surface_id in candidates {
            if !self.host.is_alive(&surface_id) {
                continue;
            }
            let params = serde_json::json!({"surface_id": surface_id});
            match self.dispatch("agent.detect", params) {
                // The core answers `{"agent": null}` when it recognised
                // nothing, so the inner field is what says a row appeared.
                Ok(result) if result.get("agent").is_some_and(|agent| !agent.is_null()) => {
                    self.request_redraw();
                }
                Ok(_) => {}
                Err(error) => eprintln!("berth-gui: agent.detect: {error}"),
            }
        }
        if self.last_sweep.elapsed() >= Duration::from_secs(30) {
            self.last_sweep = Instant::now();
            let now = berth_core::time::now_ms();
            let changed = {
                let mut state = lock(&self.state);
                state.sweep_stale(now, 180_000, self.ops.as_ref())
            };
            if !changed.is_empty() {
                self.flush_events();
                self.request_redraw();
            }
        }
    }

    /// Drag past the top or bottom of a pane and the view scrolls, extending the
    /// selection with it.
    fn tick_selection_autoscroll(&mut self) {
        self.autoscroll = false;
        let Some(surface_id) = self.active_surface() else {
            return;
        };
        if !self
            .selection
            .get(&surface_id)
            .is_some_and(|selection| selection.dragging)
        {
            return;
        }
        let nav = self.nav();
        let pane = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                nav.area,
                nav.cell.height,
                nav.tab_height,
                None,
                self.pane_options(),
            )
            .0
            .into_iter()
            .find(|pane| pane.surface.as_deref() == Some(surface_id.as_str()))
        };
        let Some(pane) = pane else {
            return;
        };
        let y = self.pointer.1.max(0.0) as usize;
        let rows = (pane.content.h / nav.cell.height.max(1)).max(1);
        let (older, row) = if y < pane.content.y {
            (true, 0u16)
        } else if y >= pane.content.bottom() {
            (false, (rows - 1) as u16)
        } else {
            return;
        };
        let current = self.scroll.get(&surface_id).copied().unwrap_or(0);
        let target = if older {
            current + 1
        } else {
            current.saturating_sub(1)
        };
        if target == current {
            return;
        }
        self.autoscroll = true;
        match self.host.set_scrollback(&surface_id, target) {
            Ok(applied) => {
                if applied == current {
                    return;
                }
                let shift = applied as i32 - current as i32;
                self.scroll.insert(surface_id.clone(), applied);
                if let Some(selection) = self.selection.get_mut(&surface_id) {
                    selection.shift(shift, u16::MAX);
                    selection.head = Cell {
                        row,
                        col: selection.head.col,
                    };
                }
                self.request_redraw();
            }
            Err(error) => eprintln!("berth-gui: autoscroll: {error}"),
        }
    }

    /// Write the snapshot half a second after the last core event, like the
    /// macOS autosave. Watching the event sequence covers changes made by the
    /// server thread, not only the ones this window dispatched.
    fn tick_save(&mut self) {
        let seq = lock(&self.state).last_seq();
        if seq != self.save_seq {
            self.save_seq = seq;
            self.save_due = Some(Instant::now() + Duration::from_millis(500));
        }
        if let Some(due) = self.save_due
            && Instant::now() >= due
        {
            self.save_due = None;
            if let Err(error) = save_session(&self.state) {
                log::line(&format!("autosave failed: {error}"));
                eprintln!("berth-gui: autosave: {error}");
            }
        }
    }

    fn sync_scale(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        let scale = window.scale_factor();
        if (scale - self.scale).abs() > f64::EPSILON {
            self.scale = scale;
            self.invalidate_fonts();
        }
    }

    fn font(&mut self) -> &mut FontRenderer {
        if self.font.is_none() {
            self.font = self.font_job.take().and_then(|mut job| job.take());
        }
        if self.font.is_none() {
            let pixels = self.config.font_pixels(self.font_points(), self.scale);
            self.font = Some(FontRenderer::new(
                pixels,
                &self.config.font_family,
                self.config.font_options(),
            ));
        }
        self.font.as_mut().expect("font just created")
    }

    fn cell(&mut self) -> CellSize {
        self.font().cell()
    }

    fn chrome_font(&mut self) -> &mut FontRenderer {
        if self.chrome_font.is_none() {
            self.chrome_font = self.chrome_job.take().and_then(|mut job| job.take());
        }
        if self.chrome_font.is_none() {
            self.chrome_font = Some(FontRenderer::new(
                CHROME_FONT_SIZE * self.scale as f32,
                &self.config.ui_font_family,
                self.config.ui_font_options(),
            ));
        }
        self.chrome_font.as_mut().expect("chrome font just created")
    }

    fn request_redraw(&self) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }

    // ---- native windows ------------------------------------------------

    fn current_window_id(&self) -> Option<WindowId> {
        self.window.as_ref().map(|window| window.id())
    }

    fn current_core_window(&self) -> Option<String> {
        self.current_window_id()
            .and_then(|id| self.core_of.get(&id).cloned())
    }

    /// The native window whose platform handle is `handle`. A menu command
    /// names the window it came from so the action lands there.
    #[cfg(windows)]
    fn window_by_handle(&self, handle: isize) -> Option<WindowId> {
        let matches =
            |window: &Window| win32::hwnd(window).map(|hwnd| hwnd.0 as isize) == Some(handle);
        if let Some(window) = &self.window
            && matches(window)
        {
            return Some(window.id());
        }
        self.stash
            .iter()
            .find(|(_, stash)| matches(&stash.window))
            .map(|(id, _)| *id)
    }

    /// Run a tray icon command as if its chord or menu row had been chosen.
    #[cfg(windows)]
    fn tray_command(&mut self, command: win32::notify::TrayCommand) {
        use win32::notify::TrayCommand;
        match command {
            TrayCommand::Focus => {
                if let Some(window) = self.window.clone() {
                    window.set_visible(true);
                    win32::restore_and_focus(&window);
                }
            }
            TrayCommand::NewWindow => self.run_command(Command::NewWindow),
            TrayCommand::QuickTerminal => self.show_quick_terminal(),
            TrayCommand::Quit => self.quit = true,
        }
        self.request_redraw();
    }

    /// Whether the active native window is the quick dropdown. `window.quick`
    /// deliberately leaves the core's selected window alone, so the
    /// follow-the-selection rule in `about_to_wait` must not drag focus back
    /// out of the dropdown the moment it opens.
    fn active_core_is_quick(&self) -> bool {
        let Some(core_id) = self.current_core_window() else {
            return false;
        };
        lock(&self.state)
            .window(&core_id)
            .is_some_and(|window| window.kind == berth_core::model::WindowKind::Quick)
    }

    fn window_count(&self) -> usize {
        self.stash.len() + usize::from(self.window.is_some())
    }

    /// Every native window, active one first, with its id for the core mapping.
    #[cfg(windows)]
    fn native_windows(&self) -> Vec<(WindowId, &Window)> {
        let mut windows = Vec::with_capacity(self.window_count());
        if let Some(window) = &self.window {
            windows.push((window.id(), window.as_ref()));
        }
        for (id, stash) in &self.stash {
            windows.push((*id, &stash.window));
        }
        windows
    }

    /// Build the presentation state for one core window and leave it active.
    fn open_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        core: &berth_core::model::Window,
    ) -> Result<(), String> {
        let is_quick = core.kind == berth_core::model::WindowKind::Quick;
        let mut attributes = Window::default_attributes()
            .with_title(if core.name.is_empty() {
                "Berth"
            } else {
                &core.name
            })
            .with_min_inner_size(LogicalSize::new(640.0, 320.0))
            // The accessibility adapter must exist before the window is shown,
            // so it starts hidden and is revealed below.
            .with_visible(false);
        if is_quick {
            // A dropdown: borderless, above other windows, no taskbar entry
            // (winit has no skip-taskbar, so the borderless shape carries it).
            attributes = attributes
                .with_decorations(false)
                .with_resizable(true)
                .with_window_level(winit::window::WindowLevel::AlwaysOnTop);
        }
        match core.bounds {
            Some(bounds) => {
                if let Some((x, y, width, height)) = clamp_bounds_to_monitors(event_loop, &bounds) {
                    attributes = attributes
                        .with_position(winit::dpi::LogicalPosition::new(x, y))
                        .with_inner_size(LogicalSize::new(width, height));
                } else {
                    // Saved bounds land outside every monitor: a window saved
                    // while minimized (Windows reports -32000,-32000), or a
                    // display that is no longer attached. Open at the default
                    // size and let the platform centre it, instead of restoring
                    // off-screen where the user cannot reach it.
                    attributes = attributes.with_inner_size(LogicalSize::new(
                        bounds.width.max(320) as f64,
                        bounds.height.max(240) as f64,
                    ));
                }
            }
            None if is_quick => {
                attributes = attributes
                    .with_position(LogicalPosition::new(0.0, 0.0))
                    .with_inner_size(LogicalSize::new(1180.0, 420.0));
            }
            None => {
                attributes = attributes.with_inner_size(LogicalSize::new(1180.0, 720.0));
            }
        }
        let window = Arc::new(
            event_loop
                .create_window(attributes)
                .map_err(|error| error.to_string())?,
        );
        self.scale = window.scale_factor();
        self.copy_mode = None;
        self.paste_history = paste_history::PasteHistory::new();
        // Follow the OS appearance when the config asks for it. The window
        // reports the platform's current theme at creation and again through
        // `ThemeChanged` when the user switches.
        self.system_light = matches!(window.theme(), Some(winit::window::Theme::Light));
        self.theme = self.config.theme_with(self.system_light);
        self.font_job = Some(font::FontSlot::spawn(
            self.config.font_pixels(self.font_points(), self.scale),
            self.config.font_family.clone(),
            self.config.font_options(),
        ));
        self.chrome_job = Some(font::FontSlot::spawn(
            CHROME_FONT_SIZE * self.scale as f32,
            self.config.ui_font_family.clone(),
            self.config.ui_font_options(),
        ));
        let context = softbuffer::Context::new(window.clone())
            .map_err(|error| format!("softbuffer context: {error}"))?;
        let surface = softbuffer::Surface::new(&context, window.clone())
            .map_err(|error| format!("softbuffer surface: {error}"))?;
        window.set_ime_allowed(true);
        set_window_icon(&window);
        // winit exposes no menu API on Windows, so the bar is built directly on
        // the new handle. A failure leaves the painted bar as the fallback. The
        // quick dropdown is borderless by design, so it gets no bar.
        #[cfg(windows)]
        if !is_quick
            && !win32::menu::install(&window, &self.proxy, &self.config.shortcuts, &self.sessions)
        {
            log::line("menu: could not install the native Windows menu bar");
        }
        self.a11y = Some(accesskit_winit::Adapter::with_event_loop_proxy(
            event_loop,
            &window,
            self.proxy.clone(),
        ));
        // A quick window is revealed by `reveal_window`, which places it first;
        // showing it here would flash it at the default frame.
        if !is_quick {
            window.set_visible(true);
        }
        crate::window::set_opacity(&window, self.config.opacity);

        self.sidebar_width = core
            .sidebar_width
            .unwrap_or(self.config.sidebar_pixels())
            .clamp(config::MIN_SIDEBAR_WIDTH, config::MAX_SIDEBAR_WIDTH);
        // The dropdown is all terminal: a sidebar would make it a second
        // workspace browser.
        self.sidebar_visible = !is_quick;
        self.sidebar_scroll = 0;
        self.sidebar_filter.clear();
        self.sidebar_filter_active = false;
        self.pointer = (0.0, 0.0);
        self.modifiers = ModifiersState::empty();
        self.title = core.name.clone();
        self.drag = Drag::None;
        self.overlay = None;
        self.menu_open = None;
        self.menu_selected = 0;
        self.window_focused = false;
        self.a11y_active = false;
        self.a11y_text.clear();
        self.a11y_signature.clear();
        self.tab_scroll.clear();
        self.context = Some(context);
        self.surface = Some(surface);
        self.core_of.insert(window.id(), core.id.clone());
        self.window = Some(window);
        Ok(())
    }

    fn stash_active(&mut self) {
        let Some(window) = self.window.take() else {
            return;
        };
        let id = window.id();
        let (Some(context), Some(surface)) = (self.context.take(), self.surface.take()) else {
            self.window = Some(window);
            return;
        };
        let stash = WinStash {
            window,
            context,
            surface,
            pointer: self.pointer,
            modifiers: self.modifiers,
            title: std::mem::take(&mut self.title),
            scale: self.scale,
            sidebar_visible: self.sidebar_visible,
            sidebar_collapsed: self.sidebar_collapsed,
            sidebar_width: self.sidebar_width,
            sidebar_scroll: self.sidebar_scroll,
            drag: std::mem::replace(&mut self.drag, Drag::None),
            overlay: self.overlay.take(),
            menu_open: self.menu_open.take(),
            menu_selected: self.menu_selected,
            window_focused: self.window_focused,
            a11y: self.a11y.take(),
            a11y_active: self.a11y_active,
            a11y_text: std::mem::take(&mut self.a11y_text),
            a11y_signature: std::mem::take(&mut self.a11y_signature),
            tab_scroll: std::mem::take(&mut self.tab_scroll),
            sidebar_filter: std::mem::take(&mut self.sidebar_filter),
            sidebar_filter_active: self.sidebar_filter_active,
            copy_mode: self.copy_mode.take(),
            paste_history: std::mem::take(&mut self.paste_history),
            recent: std::mem::take(&mut self.recent),
        };
        self.stash.insert(id, stash);
    }

    fn load_window(&mut self, id: WindowId) -> bool {
        let Some(stash) = self.stash.remove(&id) else {
            return false;
        };
        self.window = Some(stash.window);
        self.context = Some(stash.context);
        self.surface = Some(stash.surface);
        self.pointer = stash.pointer;
        self.modifiers = stash.modifiers;
        self.title = stash.title;
        self.scale = stash.scale;
        self.sidebar_visible = stash.sidebar_visible;
        self.sidebar_collapsed = stash.sidebar_collapsed;
        self.sidebar_width = stash.sidebar_width;
        self.sidebar_scroll = stash.sidebar_scroll;
        self.drag = stash.drag;
        self.overlay = stash.overlay;
        self.menu_open = stash.menu_open;
        self.menu_selected = stash.menu_selected;
        self.window_focused = stash.window_focused;
        self.a11y = stash.a11y;
        self.a11y_active = stash.a11y_active;
        self.a11y_text = stash.a11y_text;
        self.a11y_signature = stash.a11y_signature;
        self.tab_scroll = stash.tab_scroll;
        self.sidebar_filter = stash.sidebar_filter;
        self.sidebar_filter_active = stash.sidebar_filter_active;
        self.copy_mode = stash.copy_mode;
        self.paste_history = stash.paste_history;
        self.recent = stash.recent;
        // Transient input state must not follow the pointer between windows.
        self.preedit = None;
        self.mouse_down = None;
        true
    }

    fn switch_window(&mut self, id: WindowId) {
        if self.current_window_id() == Some(id) {
            return;
        }
        self.stash_active();
        if !self.load_window(id) {
            // The target vanished; keep whatever window is still available.
            if let Some(id) = self.stash.keys().next().copied() {
                self.load_window(id);
            }
        }
    }

    /// Persist geometry and sidebar width for the active core window.
    fn persist_window_state(&mut self) {
        let Some(core_id) = self.current_core_window() else {
            return;
        };
        let Some(window) = self.window.clone() else {
            return;
        };
        // A minimized window reports an outer position of -32000,-32000 on
        // Windows and no useful size (or a maximized one reports the work area).
        // Saving either would restore the window off-screen or shrink it, so the
        // geometry is left as it was until the window is normal again.
        if window.is_minimized().unwrap_or(false) {
            return;
        }
        let size = window.inner_size();
        let position = window
            .outer_position()
            .unwrap_or(PhysicalPosition::new(0, 0));
        let scale = window.scale_factor();
        let monitor = window.current_monitor().and_then(|monitor| monitor.name());
        let bounds = serde_json::json!({
            "x": position.x,
            "y": position.y,
            "width": size.width,
            "height": size.height,
            "maximized": window.is_maximized(),
            "scale": scale,
        });
        let mut params = serde_json::json!({
            "window_id": core_id,
            "bounds": bounds,
            "sidebar_width": self.sidebar_width,
        });
        if let Some(monitor) = monitor {
            params["monitor"] = serde_json::json!(monitor);
        }
        let _ = self.dispatch("window.update", params);
    }

    /// The surface the selected workspace wants shown.
    fn active_surface(&self) -> Option<String> {
        ui::active_surface(&lock(&self.state))
    }

    fn dispatch(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, CoreError> {
        let response = {
            let mut state = lock(&self.state);
            let request = Request {
                id: serde_json::Value::Null,
                method: method.to_string(),
                params,
            };
            berth_core::dispatch(&mut state, self.ops.as_ref(), &request)
        };
        self.flush_events();
        match response {
            Response {
                ok: true, result, ..
            } => Ok(result.unwrap_or(serde_json::Value::Null)),
            Response {
                error: Some(error), ..
            } => Err(CoreError::new(error.code, error.message)),
            _ => Err(CoreError::internal("dispatch returned no result")),
        }
    }

    /// Publish core events produced by actions the window took directly.
    fn flush_events(&mut self) {
        let events = lock(&self.state).drain_events();
        if events.is_empty() {
            return;
        }
        if let Some(server) = &self.server {
            for event in events {
                if let Ok(line) = serde_json::to_string(&event) {
                    server.broadcast(&line);
                }
            }
        }
    }

    /// One desktop banner, on the event-loop thread.
    fn show_notification(&mut self, route: &Route, title: &str, body: &str) {
        // A banner for the workspace already on screen would only repeat the
        // sidebar ring, so it is dropped (the AppKit shell has the same rule).
        let already_here = self.window_focused && {
            let state = lock(&self.state);
            route.workspace_id.is_some() && route.workspace_id == state.selected_workspace
        };
        if already_here {
            return;
        }
        let notice = desktop::Notice {
            title,
            body,
            sound: self.config.notification_sound,
            route: Some(route),
            proxy: Some(&self.proxy),
        };
        if let Err(error) = desktop::notify(&notice) {
            log::line(&format!("desktop notification failed: {error}"));
        }
        // A window behind another one cannot be seen, so the taskbar button
        // flashes until the user comes back.
        #[cfg(windows)]
        if !self.window_focused
            && let Some(window) = &self.window
            && let Some(hwnd) = win32::hwnd(window)
        {
            win32::taskbar::flash(hwnd);
        }
    }

    fn sidebar_pixels(&self) -> usize {
        if !self.sidebar_visible {
            return 0;
        }
        if self.sidebar_collapsed {
            return (config::SIDEBAR_RAIL_WIDTH * self.scale) as usize;
        }
        (self.sidebar_width * self.scale) as usize
    }

    fn content_area(&self, width: usize, height: usize) -> Rect {
        let sidebar = self.sidebar_pixels().min(width.saturating_sub(120));
        let top = self.menu_bar_height();
        let bottom = self.status_height();
        Rect::new(
            sidebar,
            top,
            width.saturating_sub(sidebar),
            height.saturating_sub(top + bottom),
        )
    }

    fn menu_bar_height(&self) -> usize {
        // macOS and Windows draw the menu in the system bar, so the window
        // reserves no row for it.
        if native_menus() {
            0
        } else {
            (24.0 * self.scale) as usize
        }
    }

    /// Titles and, when one is open, the dropdown's frame and row hit boxes.
    fn menu_bar_geometry(&mut self) -> MenuBarGeometry {
        let scale = self.scale;
        let bar_height = self.menu_bar_height();
        let padding = (10.0 * scale) as usize;
        // The bar shares the content column with the panes, so it starts where
        // the sidebar ends; the sidebar paints over anything to its left.
        let mut x = self.sidebar_pixels() + (6.0 * scale) as usize;
        let mut titles = Vec::new();
        for (index, title) in menu::TITLES.iter().enumerate() {
            let width = self.chrome_font().advance(title, font::TextStyle::BOLD);
            let rect = Rect::new(x, 0, width + padding * 2, bar_height);
            titles.push((rect, index));
            x = rect.right();
        }
        let open_menu = self.menu_open;
        let open = open_menu.map(|menu| self.menu_geometry(menu, &titles));
        MenuBarGeometry { titles, open }
    }

    fn menu_geometry(&mut self, menu: usize, titles: &[(Rect, usize)]) -> MenuGeometry {
        let scale = self.scale;
        let rows = menu::rows(menu, &self.sessions);
        // The labels are owned so the font borrow below is the only one alive.
        let labels: Vec<String> = rows.iter().map(|row| row.label(&self.sessions)).collect();
        let padding = (10.0 * scale) as usize;
        let gap = (24.0 * scale) as usize;
        let row_height = self.chrome_font().cell().height + (10.0 * scale) as usize;
        let mut content = 0;
        for (row, label) in rows.iter().zip(&labels) {
            let mut width = self.chrome_font().advance(label, font::TextStyle::NORMAL);
            if let Some(chord) = row.chord(&self.config.shortcuts) {
                width += gap + self.chrome_font().advance(&chord, font::TextStyle::NORMAL);
            }
            content = content.max(width);
        }
        let anchor = titles
            .iter()
            .find(|(_, index)| *index == menu)
            .map(|(rect, _)| *rect)
            .unwrap_or(Rect::new(0, 0, 0, self.menu_bar_height()));
        let panel = Rect::new(
            anchor.x,
            self.menu_bar_height(),
            content + padding * 2 + gap,
            rows.len() * row_height + (8.0 * scale) as usize,
        );
        let mut geometry = Vec::new();
        let mut y = panel.y + (4.0 * scale) as usize;
        for row in rows {
            // An empty row still paints its label; only a separator is blank.
            let hit = (!matches!(row, menu::Row::Entry(menu::Entry::Separator))).then_some(row);
            geometry.push((Rect::new(panel.x, y, panel.w, row_height), hit));
            y += row_height;
        }
        MenuGeometry {
            panel,
            rows: geometry,
        }
    }

    fn open_menu(&mut self, index: usize) {
        // Reading the sessions is bounded and only happens when the list is
        // about to be shown, so a session finished seconds ago is in it.
        if index == menu::SESSIONS {
            self.refresh_sessions();
        }
        self.menu_open = Some(index);
        self.menu_selected = menu::first_selectable_row(&menu::rows(index, &self.sessions));
        self.request_redraw();
    }

    /// Handle a click on the bar or an open dropdown. Returns true when the
    /// click belonged to the menu and must not reach a pane.
    fn menu_click(&mut self, point: (usize, usize)) -> bool {
        let geometry = self.menu_bar_geometry();
        if let Some(open) = &geometry.open
            && open.panel.contains(point.0, point.1)
        {
            let row = open
                .rows
                .iter()
                .find(|(rect, _)| rect.contains(point.0, point.1))
                .and_then(|(_, row)| *row);
            self.menu_open = None;
            if let Some(row) = row {
                self.menu_activate(row);
            }
            return true;
        }
        let title = geometry
            .titles
            .iter()
            .find(|(rect, _)| rect.contains(point.0, point.1))
            .map(|(_, index)| *index);
        if let Some(index) = title {
            if self.menu_open == Some(index) {
                self.menu_open = None;
            } else {
                self.open_menu(index);
            }
            return true;
        }
        if self.menu_open.take().is_some() {
            return true;
        }
        point.1 < self.menu_bar_height()
    }

    fn menu_activate(&mut self, row: menu::Row) {
        self.menu_open = None;
        self.menu_selected = 0;
        match row {
            menu::Row::Entry(menu::Entry::Action(action)) => {
                self.run_command(Command::for_action(action))
            }
            menu::Row::Entry(menu::Entry::Command(command)) => self.run_command(command),
            menu::Row::Entry(menu::Entry::Quit) => self.quit = true,
            menu::Row::Entry(menu::Entry::Separator) | menu::Row::Empty(_) => {}
            menu::Row::Session(index) => self.resume_session(index),
        }
        self.request_redraw();
    }

    /// Read the sessions menu's rows from disk. Called when the menu opens and
    /// when the window regains focus, so the native menus are fresh without a
    /// timer.
    fn refresh_sessions(&mut self) {
        self.sessions = sessions::recent(sessions::DEFAULT_LIMIT);
        self.sessions_at = Some(Instant::now());
        #[cfg(target_os = "macos")]
        macos_menu::set_sessions(&self.sessions);
        #[cfg(windows)]
        if let Some(window) = &self.window {
            win32::menu::install(window, &self.proxy, &self.config.shortcuts, &self.sessions);
        }
    }

    /// Open a session from the Sessions menu: a tab in the session's directory
    /// that runs the CLI's resume command in a normal shell, so PATH and the
    /// user's aliases apply and the tab survives the agent exiting.
    fn resume_session(&mut self, index: usize) {
        let Some(session) = self.sessions.get(index).cloned() else {
            return;
        };
        if !session.has_safe_id() || !std::path::Path::new(&session.directory).is_dir() {
            return;
        }
        let pane_id = {
            let state = lock(&self.state);
            ui::active_surface(&state)
                .and_then(|surface| state.surface(&surface).map(|s| s.pane_id.clone()))
        };
        let params = serde_json::json!({
            "pane_id": pane_id,
            "cwd": session.directory,
            "focus": true,
            "label": session.tab_label(),
        });
        let surface_id = match self.dispatch("surface.create", params) {
            Ok(result) => result
                .get("surface_id")
                .and_then(|id| id.as_str())
                .unwrap_or_default()
                .to_string(),
            Err(error) => {
                eprintln!("berth-gui: resume session: {error}");
                return;
            }
        };
        if surface_id.is_empty() {
            return;
        }
        // Text and then Enter, the same two steps a person types.
        if let Err(error) = self.host.send_text(&surface_id, &session.resume_command()) {
            eprintln!("berth-gui: resume session: {error}");
            return;
        }
        if let Err(error) = self.host.send_key(&surface_id, "enter", &[]) {
            eprintln!("berth-gui: resume session: {error}");
        }
    }

    /// Keys while a menu is open. Returns false to let the key fall through to
    /// the chord table, after closing the menu.
    fn menu_key(&mut self, event: &KeyEvent) -> bool {
        let Some(menu) = self.menu_open else {
            return false;
        };
        let rows = menu::rows(menu, &self.sessions);
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                self.menu_open = None;
                true
            }
            Key::Named(NamedKey::ArrowDown) => {
                self.menu_selected = menu::step_rows(&rows, self.menu_selected, 1);
                true
            }
            Key::Named(NamedKey::ArrowUp) => {
                self.menu_selected = menu::step_rows(&rows, self.menu_selected, -1);
                true
            }
            Key::Named(NamedKey::ArrowRight) => {
                self.open_menu((menu + 1) % menu::TITLES.len());
                true
            }
            Key::Named(NamedKey::ArrowLeft) => {
                self.open_menu((menu + menu::TITLES.len() - 1) % menu::TITLES.len());
                true
            }
            Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space) => {
                let selected = rows.get(self.menu_selected).copied();
                if let Some(row) = selected {
                    self.menu_activate(row);
                }
                true
            }
            _ => {
                self.menu_open = None;
                false
            }
        }
    }

    fn status_height(&self) -> usize {
        (22.0 * self.scale) as usize
    }

    /// The branch checked out at `cwd`, re-read when the pane moves or the
    /// cached answer is more than a couple of seconds old.
    fn branch_text(&self, cwd: &str) -> Option<String> {
        let mut cache = self.branch.borrow_mut();
        let now = Instant::now();
        let stale = cache.cwd != cwd
            || cache
                .at
                .is_none_or(|at| now.duration_since(at) >= Duration::from_secs(2));
        if stale {
            cache.cwd.clear();
            cache.cwd.push_str(cwd);
            cache.branch = git::branch(cwd);
            cache.at = Some(now);
        }
        cache.branch.clone()
    }

    /// One line for the status bar: mode chips, the workspace and the window.
    fn status_text(&self) -> String {
        let (broadcast, window_index, workspace, agents) = {
            let state = lock(&self.state);
            let current = self.current_core_window();
            let broadcast = current
                .as_deref()
                .and_then(|id| state.window(id))
                .map(|window| window.broadcast)
                .unwrap_or(false);
            let index = current
                .as_deref()
                .and_then(|id| state.windows.iter().position(|window| window.id == id))
                .map(|index| (index + 1, state.windows.len()))
                .unwrap_or((0, 0));
            let workspace = ui::active_workspace(&state).and_then(|id| {
                let workspace = state.workspace(&id)?;
                let zoomed = workspace.zoomed_pane.is_some();
                let cwd = workspace
                    .active_surface
                    .as_deref()
                    .and_then(|surface| state.surface(surface))
                    .map(|surface| surface.cwd.clone())
                    .unwrap_or_default();
                Some((workspace.name.clone(), cwd, zoomed))
            });
            // Scoped to the workspace this window shows, not every window.
            let agents = self
                .current_core_window()
                .and_then(|window| crate::ui::active_workspace_in(&state, Some(window.as_str())))
                .and_then(|id| {
                    let counts =
                        berth_core::model::working_counts(state.agents.values(), Some(&id));
                    let usage = state.workspace_usage(Some(&id));
                    match (counts.label(), crate::ui::usage_label(&usage)) {
                        (Some(label), Some(cost)) => Some(format!("{label} · {cost}")),
                        (label, cost) => label.or(cost),
                    }
                });
            (broadcast, index, workspace, agents)
        };
        let mut parts = Vec::new();
        if let Some(agents) = agents {
            parts.push(agents);
        }
        let mut modifiers = String::new();
        if self.modifiers.control_key() {
            modifiers.push('⌃');
        }
        if self.modifiers.alt_key() {
            modifiers.push('⌥');
        }
        if self.modifiers.shift_key() {
            modifiers.push('⇧');
        }
        if self.modifiers.super_key() {
            modifiers.push('⌘');
        }
        if !modifiers.is_empty() {
            parts.push(modifiers);
        }
        if broadcast {
            parts.push("BROADCAST".to_string());
        }
        let active = self.active_surface();
        if let Some((timing, _)) = self
            .prompt_timing
            .as_ref()
            .filter(|(_, _, at)| at.elapsed() < PROMPT_TIMING_DURATION)
            .filter(|(surface, _, _)| active.as_deref() == Some(surface.as_str()))
            .map(|(_, timing, at)| (timing, at))
        {
            parts.push(timing.clone());
        }
        if let Some(mode) = self.copy_mode.as_ref() {
            // The chip tells the user the shell is not receiving their keys.
            parts.push(if mode.is_visual() {
                "COPY-V".to_string()
            } else {
                "COPY".to_string()
            });
        }
        if let Some((name, cwd, zoomed)) = workspace {
            if zoomed {
                parts.push("ZOOM".to_string());
            }
            parts.push(name);
            if let Some(base) = cwd.trim_end_matches('/').rsplit('/').next()
                && !base.is_empty()
            {
                parts.push(base.to_string());
            }
            if let Some(branch) = self.branch_text(&cwd) {
                parts.push(format!("⑂ {branch}"));
            }
        }
        if window_index.1 > 0 {
            parts.push(format!("{}/{}", window_index.0, window_index.1));
        }
        parts.join("  ·  ")
    }

    fn tab_height(&self) -> usize {
        (ui::TAB_HEIGHT * self.scale) as usize
    }

    fn pane_options(&self) -> ui::PaneOptions<'_> {
        ui::PaneOptions {
            zoom: None,
            tab_scroll: Some(&self.tab_scroll),
            prompt_marks: Some(&self.prompt_surfaces),
            pointer: Some(self.pointer),
        }
    }

    fn sidebar_filter_arg(&self) -> Option<&str> {
        if self.sidebar_filter.is_empty() {
            None
        } else {
            Some(self.sidebar_filter.as_str())
        }
    }

    /// The sidebar rows for this window.
    ///
    /// Painting and hit-testing must build the same list: a row that is drawn
    /// has to be clickable, and a row that is not drawn must not be. Each
    /// window sees only its own workspaces, so this resolves the window first
    /// and never falls back to the global selection.
    fn sidebar_rows(
        &self,
        state: &berth_core::AppState,
        area: crate::layout::Rect,
    ) -> Vec<ui::SidebarRow> {
        let layout = self.sidebar_layout();
        match self.current_core_window() {
            Some(core_id) => ui::build_sidebar_for_window(
                state,
                &core_id,
                area,
                layout,
                &self.theme,
                self.sidebar_scroll,
                self.sidebar_filter_arg(),
            ),
            None => ui::build_sidebar_filtered(
                state,
                area,
                layout,
                &self.theme,
                self.sidebar_scroll,
                self.sidebar_filter_arg(),
            ),
        }
        .rows
    }

    fn workspace_row_height(&self) -> f64 {
        let logical = if self.config.compact_sidebar {
            ui::WORKSPACE_ROW_COMPACT
        } else {
            ui::WORKSPACE_ROW_HEIGHT
        };
        logical * self.scale
    }

    /// The sidebar's scaled header and row height.
    ///
    /// Both are logical sizes multiplied by the window scale. The header used
    /// to stay at a fixed pixel height while the rows grew, so at a 2× scale
    /// the first row painted over the bottom of the "WORKSPACES" label.
    fn sidebar_layout(&self) -> ui::SidebarLayout {
        ui::SidebarLayout {
            header: ui::sidebar_header(self.scale),
            row_height: self.workspace_row_height(),
        }
    }

    fn nav(&mut self) -> Nav {
        let cell = self.cell();
        let (width, height) = self
            .window
            .as_ref()
            .map(|window| {
                let size = window.inner_size();
                (size.width as usize, size.height as usize)
            })
            .unwrap_or((0, 0));
        let area = self.content_area(width, height);
        Nav {
            cell,
            height,
            area,
            sidebar: Rect::new(0, 0, area.x, height),
            tab_height: self.tab_height(),
        }
    }

    /// Apply OSC title, cwd, bell, progress, clipboard and notification
    /// requests from every surface. Only changes reach the core.
    fn poll_meta(&mut self) {
        let surfaces: Vec<String> = lock(&self.state).surfaces.keys().cloned().collect();
        self.prompt_surfaces.retain(|id| surfaces.contains(id));
        self.osc_surfaces.retain(|id, _| surfaces.contains(id));
        // Drain each pane's raw output into its log. This runs in the poll the
        // window already does, so logging costs no extra thread or timer.
        if self.session_log.is_enabled() {
            for surface_id in &surfaces {
                if let Ok(text) = self.host.take_output(surface_id) {
                    self.session_log.append(surface_id, &text);
                }
            }
        }
        for surface_id in surfaces {
            // Whether the program emits prompt marks decides the layout, so it
            // is checked here rather than every frame of the paint loop. The
            // answer is latched: showing the gutter narrows the grid, and a
            // grid change re-wraps the history and drops the marks, so deriving
            // the gutter from the current marks would make it blink on and off.
            if self.host.has_prompt_marks(&surface_id).unwrap_or(false) {
                self.prompt_surfaces.insert(surface_id.clone());
            }
            let Ok(meta) = self.host.take_screen_meta_requests(&surface_id) else {
                continue;
            };
            let mut params = serde_json::json!({"surface_id": surface_id});
            let mut changed = false;
            let mut bell_rang = false;
            {
                let applied = self.last_meta.entry(surface_id.clone()).or_default();
                if meta.title.is_some() && meta.title != applied.title {
                    params["title"] = serde_json::json!(meta.title);
                    applied.title = meta.title.clone();
                    changed = true;
                }
                if meta.cwd.is_some() && meta.cwd != applied.cwd {
                    params["cwd"] = serde_json::json!(meta.cwd);
                    applied.cwd = meta.cwd.clone();
                    changed = true;
                }
                if meta.progress.is_some() && meta.progress != applied.progress {
                    match meta.progress {
                        Some(Some(value)) => {
                            params["progress"] = serde_json::json!(value);
                        }
                        _ => params["clear_progress"] = serde_json::json!(true),
                    }
                    applied.progress = meta.progress;
                    changed = true;
                }
                if meta.bells > applied.bells {
                    applied.bells = meta.bells;
                    bell_rang = true;
                    if self.config.bell != config::BellMode::None {
                        params["bell"] = serde_json::json!(true);
                        changed = true;
                    }
                }
            }
            if changed {
                if bell_rang {
                    match self.config.bell {
                        config::BellMode::None => {}
                        config::BellMode::Visual => {
                            self.flashes.insert(surface_id.clone(), Instant::now());
                        }
                        config::BellMode::Audio => {
                            if let Err(error) = desktop::ring() {
                                log::line(&format!("bell failed: {error}"));
                            }
                        }
                    }
                }
                if let Err(error) = self.dispatch("surface.update", params) {
                    eprintln!("berth-gui: surface.update: {error}");
                }
            }
            if let Some(text) = meta.clipboard
                && let Some(clipboard) = self.clipboard.as_mut()
            {
                let _ = clipboard.set_text(text);
            }
            if let Some(selection) = meta.clipboard_read {
                self.pending_clipboard
                    .push_back((surface_id.clone(), selection));
                self.request_redraw();
            }
            if let Some(body) = meta.notification {
                let workspace_id = lock(&self.state)
                    .surface(&surface_id)
                    .map(|surface| surface.workspace_id.clone());
                let params = serde_json::json!({
                    "level": "info",
                    "title": body,
                    "surface_id": surface_id,
                    "workspace_id": workspace_id,
                });
                if let Err(error) = self.dispatch("notification.create", params) {
                    eprintln!("berth-gui: notification.create: {error}");
                }
            }
            if let Some(report) = meta.agent_status {
                self.apply_osc_status(&surface_id, &report);
            }
            if let Some(body) = meta.agent_resume {
                self.apply_osc_resume(&surface_id, &body);
            }
        }
    }

    /// Apply an OSC 7501 report: register the agent when the surface has none,
    /// then move it to the reported state.
    ///
    /// The report comes from the program, so it may skip states the state
    /// machine would not normally allow (a script that goes straight to
    /// `done`). Rather than loosen `transition_allowed`, an illegal hop is
    /// routed through `idle`, which is reachable from, and reaches, every
    /// state the report can name.
    fn apply_osc_status(&mut self, surface_id: &str, report: &berth_headless::AgentReport) {
        self.osc_surfaces
            .insert(surface_id.to_string(), Instant::now());
        let Some(target) = osc_state(&report.state) else {
            return;
        };
        let existing = lock(&self.state)
            .agent_for_surface(surface_id)
            .map(|agent| agent.id.clone());
        let agent_id = match existing {
            Some(id) => id,
            None => {
                let name = report
                    .app
                    .clone()
                    .or_else(|| {
                        lock(&self.state)
                            .surface(surface_id)
                            .map(|surface| surface.title.clone())
                    })
                    .unwrap_or_else(|| "agent".to_string());
                let params = serde_json::json!({
                    "surface_id": surface_id,
                    "provider": "custom",
                    "name": name,
                });
                match self.dispatch("agent.register", params) {
                    Ok(result) => match result["agent"]["id"].as_str() {
                        Some(id) => id.to_string(),
                        None => return,
                    },
                    Err(error) => {
                        eprintln!("berth-gui: agent.register (osc): {error}");
                        return;
                    }
                }
            }
        };
        let detail = report.app.clone();
        let update = |gui: &mut Self, state: berth_core::AgentState| {
            let mut params = serde_json::json!({
                "agent_id": agent_id,
                "state": state.as_str(),
                "meta": {"source": "osc"},
            });
            if let Some(detail) = &detail {
                params["detail"] = serde_json::json!(detail);
            }
            gui.dispatch("agent.update", params)
        };
        match update(self, target) {
            Ok(_) => {}
            Err(error) if error.code == berth_core::ErrorCode::InvalidState => {
                // An illegal hop: step through idle, which is legal both ways.
                if update(self, berth_core::AgentState::Idle).is_err()
                    || update(self, target).is_err()
                {
                    log::line(&format!(
                        "osc status: {agent_id} could not reach {}: {error}",
                        target.as_str()
                    ));
                }
            }
            Err(error) => eprintln!("berth-gui: agent.update (osc): {error}"),
        }
        self.request_redraw();
    }

    /// Keep an OSC 7577 resume report as the agent's resume payload. The
    /// report is unverified here; the shell stores it on the agent's meta so
    /// session restore can use it without inventing a provider.
    fn apply_osc_resume(&mut self, surface_id: &str, body: &str) {
        let Some(agent_id) = lock(&self.state)
            .agent_for_surface(surface_id)
            .map(|agent| agent.id.clone())
        else {
            return;
        };
        let params = serde_json::json!({
            "agent_id": agent_id,
            "meta": {"osc_resume": body},
        });
        if let Err(error) = self.dispatch("agent.update", params) {
            eprintln!("berth-gui: agent.update (osc resume): {error}");
        }
    }

    /// Tell the core when a child process exits, once per surface.
    fn poll_exits(&mut self) {
        let surfaces: Vec<String> = lock(&self.state)
            .surfaces
            .values()
            .filter(|surface| surface.pid.is_some())
            .map(|surface| surface.id.clone())
            .collect();
        for surface_id in surfaces {
            let alive = self.host.is_alive(&surface_id);
            let announced = *self
                .exit_announced
                .entry(surface_id.clone())
                .or_insert(!alive);
            if alive || announced {
                continue;
            }
            self.exit_announced.insert(surface_id.clone(), true);
            if self.config.close_exited_panes {
                self.close_surface(&surface_id);
                // The last pane leaving the last workspace is the window's
                // exit, not an empty frame: closing it matches the macOS
                // shell, which terminates when the core reports no workspaces.
                if lock(&self.state).workspaces.is_empty() {
                    self.quit = true;
                    return;
                }
                continue;
            }
            let params = serde_json::json!({
                "surface_id": surface_id,
                "exited": true,
            });
            if let Err(error) = self.dispatch("surface.update", params) {
                eprintln!("berth-gui: surface.update exited: {error}");
            }
        }
    }

    /// Give every visible surface the grid that fits its pane.
    fn sync_sizes(&mut self, panes: &[PaneView], cell: CellSize) {
        for pane in panes {
            let Some(surface_id) = &pane.surface else {
                continue;
            };
            let cols = (pane.content.w / cell.width).max(1).min(u16::MAX as usize) as u16;
            let rows = (pane.content.h / cell.height).max(1).min(u16::MAX as usize) as u16;
            let pixel_width = pane.content.w.min(u32::MAX as usize) as u32;
            let pixel_height = pane.content.h.min(u32::MAX as usize) as u32;
            if self.sized.get(surface_id) == Some(&(cols, rows, pixel_width, pixel_height)) {
                continue;
            }
            let params = serde_json::json!({
                "surface_id": surface_id,
                "cols": cols,
                "rows": rows,
                "pixel_width": pixel_width,
                "pixel_height": pixel_height,
            });
            match self.dispatch("surface.resize", params) {
                Ok(_) => {
                    self.sized
                        .insert(surface_id.clone(), (cols, rows, pixel_width, pixel_height));
                }
                Err(error) => eprintln!("berth-gui: surface.resize: {error}"),
            }
        }
    }

    fn sync_title(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        let state = lock(&self.state);
        let Some(workspace_id) = ui::active_workspace(&state) else {
            return;
        };
        let Some(workspace) = state.workspace(&workspace_id) else {
            return;
        };
        let title = format!("Berth — {}", workspace.name);
        if title != self.title {
            window.set_title(&title);
            self.title = title;
        }
    }

    fn redraw(&mut self) {
        let Some(window) = self.window.clone() else {
            return;
        };
        self.poll_meta();
        self.poll_exits();
        // Typed after the meta poll so a drop is not lost to a state refresh,
        // and before the frame so the text lands with this redraw.
        self.flush_drops();
        let PhysicalSize { width, height } = window.inner_size();
        let (width, height) = (width as usize, height as usize);
        if width == 0 || height == 0 {
            return;
        }
        // Take the presenter out of `self` so painting can borrow the rest of
        // the window state while it owns the pixel buffer.
        let Some(mut soft) = self.surface.take() else {
            return;
        };
        if let Err(error) = self.paint(&mut soft, width, height) {
            eprintln!("berth-gui: {error}");
            self.exit_code = 1;
        }
        self.surface = Some(soft);
    }

    fn paint(
        &mut self,
        soft: &mut softbuffer::Surface<Arc<Window>, Arc<Window>>,
        width: usize,
        height: usize,
    ) -> Result<(), String> {
        let trace_started = Instant::now();
        let cell = self.cell();
        let area = self.content_area(width, height);
        let theme = self.theme;
        self.has_blinking_content = false;
        let tab_height = self.tab_height();
        let flash = self
            .flashes
            .iter()
            .find(|(_, at)| at.elapsed() < FLASH_DURATION)
            .map(|(surface, _)| surface.clone());

        let (panes, _dividers) = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                area,
                cell.height,
                tab_height,
                flash.as_deref(),
                self.pane_options(),
            )
        };
        let rows = if area.x > 0 && !self.sidebar_collapsed {
            let state = lock(&self.state);
            self.sidebar_rows(&state, Rect::new(0, 0, area.x, height))
        } else {
            Vec::new()
        };
        self.sync_sizes(&panes, cell);
        self.sync_title();
        // Computed before the frame borrows the buffer: it measures the chrome
        // font, which needs the renderer.
        let menu_bar = self.menu_bar_geometry();

        let (Some(nonzero_w), Some(nonzero_h)) = (
            std::num::NonZeroU32::new(width as u32),
            std::num::NonZeroU32::new(height as u32),
        ) else {
            return Ok(());
        };
        soft.resize(nonzero_w, nonzero_h)
            .map_err(|error| format!("softbuffer resize: {error}"))?;
        let mut buffer = soft
            .buffer_mut()
            .map_err(|error| format!("softbuffer buffer: {error}"))?;
        // Held for the whole frame: the painter borrows the pixels, so the
        // picture must outlive the block that draws it.
        let wallpaper = self.wallpaper.clone();
        {
            let mut painter = Painter::new(&mut buffer, width, height);
            // The picture is laid over the base background, so the whole window
            // gets it once here and every pane fill composites on top.
            if let Some(image) = wallpaper.as_deref() {
                painter.set_wallpaper(Some(paint::WallpaperLayer {
                    window: Rect::new(0, 0, width, height),
                    width: image.width,
                    height: image.height,
                    pixels: &image.pixels,
                    alpha: self.config.wallpaper.alpha(),
                }));
            }
            painter.terminal(Rect::new(0, 0, width, height), theme.terminal_bg);
            // Menu and status strips belong to the content column, so the
            // sidebar keeps full height for its own rows.
            let menu_height = self.menu_bar_height();
            let status_height = self.status_height();
            let menu_rect = Rect::new(
                area.x,
                0,
                width.saturating_sub(area.x),
                menu_height.min(height),
            );
            let status_rect = Rect::new(
                area.x,
                height.saturating_sub(status_height),
                width.saturating_sub(area.x),
                status_height.min(height),
            );
            let status_text = self.status_text();
            let status_bg = if status_text.contains("BROADCAST") {
                theme.attention_input
            } else {
                theme.tab_bar_bg
            };
            let chrome_cell = self.chrome_font().cell();
            painter.fill(menu_rect, theme.tab_bar_bg);
            // macOS puts these menus in the system bar instead.
            if !native_menus() {
                for (rect, index) in &menu_bar.titles {
                    let active = self.menu_open == Some(*index);
                    if active {
                        painter.fill(*rect, theme.tab_active_bg);
                    }
                    let title = menu::TITLES[*index];
                    let font = self.chrome_font();
                    let used = font.advance(title, font::TextStyle::BOLD);
                    let x = rect.x + rect.w.saturating_sub(used) / 2;
                    let y = rect.y + rect.h.saturating_sub(chrome_cell.height) / 2;
                    painter.text(
                        font,
                        (x, y),
                        title,
                        font::TextStyle::BOLD,
                        if active {
                            theme.text_primary
                        } else {
                            theme.text_secondary
                        },
                        rect.w,
                    );
                }
            }
            painter.fill(status_rect, status_bg);
            let status_font = self.chrome_font();
            painter.text_elided(
                status_font,
                (
                    status_rect.x + 10,
                    status_rect.y + status_rect.h.saturating_sub(chrome_cell.height) / 2,
                ),
                &status_text,
                font::TextStyle::NORMAL,
                theme.text_secondary,
                status_rect.w.saturating_sub(20),
            );
            if area.x > 0 {
                self.paint_sidebar(&mut painter, &rows, Rect::new(0, 0, area.x, height), theme);
            }
            // The content column sits on the shell background; each pane then
            // paints its own tab strip (shell) and terminal canvas (`#141519`),
            // so the 2px inter-pane padding reads as a light seam, not a border.
            // Painted before the empty-state label and the panes, so both draw on
            // top of it.
            painter.fill(area, theme.shell_bg);
            if panes.is_empty() {
                let font = self.chrome_font();
                painter.text(
                    font,
                    (area.x + 12, 12),
                    "berth: no live surface",
                    font::TextStyle::NORMAL,
                    theme.text_tertiary,
                    area.w.saturating_sub(24),
                );
            }
            let blink_on = self.blink_on();
            let now = Instant::now();
            let drop_target = if matches!(self.drag, Drag::FileDrop) {
                let point = (
                    self.pointer.0.max(0.0) as usize,
                    self.pointer.1.max(0.0) as usize,
                );
                ui::pane_at(&panes, point.0, point.1)
                    .and_then(|pane| pane.surface.clone())
                    .or_else(|| self.active_surface())
            } else {
                None
            };
            // The content column sits on the shell background; each pane then
            // paints its own tab strip (shell) and terminal canvas (`#141519`),
            // so the 2px inter-pane padding reads as a light seam, not a border.
            for pane in &panes {
                // No focus border: the active tab merges into the canvas, and
                // focus is shown by that merge rather than an accent outline.
                if pane.attention_flash {
                    painter.stroke(pane.rect, theme.attention_input);
                }
                // Show where a hovering drop would land: the whole window is a
                // target, but the path is typed into one pane.
                if matches!(self.drag, Drag::FileDrop)
                    && pane.surface.as_deref() == drop_target.as_deref()
                {
                    painter.stroke(pane.rect, theme.accent);
                }
                painter.terminal(pane.content, theme.terminal_bg);
                let font = self.chrome_font();
                painter.tab_strip(font, pane, theme);
                if let Drag::Tab {
                    surface_id,
                    pane_id,
                    ..
                } = &self.drag
                    && &pane.pane_id == pane_id
                {
                    if let Some(tab) = pane.tabs.iter().find(|tab| &tab.id == surface_id) {
                        painter.stroke(tab.rect, theme.accent);
                    }
                    let x = self.pointer.0.max(0.0) as usize;
                    let target = ui::tab_index_at(&pane.tabs, x);
                    let marker = pane
                        .tabs
                        .last()
                        .filter(|tab| x >= tab.rect.x + tab.rect.w)
                        .map(|tab| tab.rect.right())
                        .or_else(|| pane.tabs.get(target).map(|tab| tab.rect.x))
                        .unwrap_or_else(|| pane.tab_bar.right());
                    painter.fill(
                        Rect::new(marker.saturating_sub(1), pane.tab_bar.y, 2, pane.tab_bar.h),
                        theme.accent,
                    );
                }
                let Some(surface_id) = &pane.surface else {
                    continue;
                };
                let Ok(fresh) = self.host.screen_view(surface_id) else {
                    continue;
                };
                let screen = self.frames.frame_to_paint(surface_id, fresh, now);
                let cursor_blinks = pane.focused
                    && !screen.cursor_hidden
                    && screen.scrollback == 0
                    && screen.cursor_style.blinks;
                self.has_blinking_content |= blinks_needing_timer(
                    self.window_focused,
                    cursor_blinks,
                    screen.cells.iter().any(|cell| cell.blink),
                );
                let selection = self.selection.get(surface_id).copied();
                let exited = !self.host.is_alive(surface_id);
                // Every hit in this pane tints; the one the panel is on tints
                // in the accent so it reads as the current result.
                let (search_hits, search_current) = self.search_marks_for(surface_id);
                // Rule tints are computed from the visible rows' text, which
                // the view already carries, so a rule applies to scrollback as
                // well as to new output without a second copy of the line. With
                // no rules configured the row strings are pointless, so skip
                // building them.
                let rule_formats = if self.output_rules.is_empty() {
                    Vec::new()
                } else {
                    let rule_rows: Vec<String> = (0..usize::from(screen.rows))
                        .map(|row| {
                            let start = row * usize::from(screen.cols);
                            screen
                                .cells
                                .iter()
                                .skip(start)
                                .take(usize::from(screen.cols))
                                .map(|cell| cell.contents.as_str())
                                .collect::<String>()
                        })
                        .collect();
                    self.output_rules.row_formats(&rule_rows, &screen.wrapped)
                };
                let pointer = (
                    self.pointer.0.max(0.0) as usize,
                    self.pointer.1.max(0.0) as usize,
                );
                let hover_link = if pane.content.contains(pointer.0, pointer.1) {
                    let col = (pointer.0 - pane.content.x) / cell.width.max(1);
                    let row = (pointer.1 - pane.content.y) / cell.height.max(1);
                    screen
                        .cells
                        .get(row * usize::from(screen.cols) + col)
                        .and_then(|cell| cell.hyperlink.as_deref())
                } else {
                    None
                };
                let options = ScreenOptions {
                    theme: &theme,
                    focused: pane.focused,
                    cursor_visible: pane.focused
                        && self.window_focused
                        && (!screen.cursor_style.blinks || blink_on),
                    selection: selection.as_ref(),
                    exited,
                    search: &search_hits,
                    search_current,
                    rules: &rule_formats,
                    hover_link,
                    // Blinking text stays solid while the window is unfocused,
                    // since no timer runs to flip the phase.
                    blink_on: blink_on || !self.window_focused,
                };
                let font = self.font();
                painter.screen(font, &screen, pane.content, &options);
                let cell = font.cell();
                painter.prompt_gutter(pane, &screen, theme, cell.height);
                let first_line = screen.scrollback_len.saturating_sub(screen.scrollback);
                for image in &screen.images {
                    let row = image.anchor_line as isize - first_line as isize;
                    let x = pane.content.x as isize + (image.col * cell.width) as isize;
                    let y = pane.content.y as isize + row * cell.height as isize;
                    let mut width = image.width as usize;
                    let mut height = image.height as usize;
                    let mut sized_width = false;
                    let mut sized_height = false;
                    match image.target_width {
                        Dimension::Cells(cells) => {
                            width = cells * cell.width;
                            sized_width = true;
                        }
                        Dimension::Pixels(pixels) => {
                            width = pixels as usize;
                            sized_width = true;
                        }
                        Dimension::Auto => {}
                    }
                    match image.target_height {
                        Dimension::Cells(cells) => {
                            height = cells * cell.height;
                            sized_height = true;
                        }
                        Dimension::Pixels(pixels) => {
                            height = pixels as usize;
                            sized_height = true;
                        }
                        Dimension::Auto => {}
                    }
                    if sized_width && !sized_height {
                        height =
                            (width * image.height as usize / image.width.max(1) as usize).max(1);
                    } else if sized_height && !sized_width {
                        width =
                            (height * image.width as usize / image.height.max(1) as usize).max(1);
                    }
                    painter.image(
                        x as i32,
                        y as i32,
                        width,
                        height,
                        image.pixels.as_slice(),
                        image.width,
                        image.height,
                        pane.content,
                    );
                }
                if pane.focused
                    && let Some(preedit) = self.preedit.clone()
                {
                    let (row, col) = screen.cursor;
                    let origin = (
                        pane.content.x + usize::from(col) * cell.width,
                        pane.content.y + usize::from(row) * cell.height,
                    );
                    let text_width = preedit.chars().count() * cell.width;
                    painter.fill(
                        Rect::new(origin.0, origin.1, text_width.max(cell.width), cell.height),
                        theme.terminal_bg,
                    );
                    let font = self.font();
                    painter.text(
                        font,
                        origin,
                        &preedit,
                        font::TextStyle::NORMAL,
                        theme.terminal_fg,
                        pane.content.right().saturating_sub(origin.0),
                    );
                    painter.fill(
                        Rect::new(
                            origin.0,
                            origin.1 + cell.height.saturating_sub(4),
                            text_width.max(cell.width),
                            1,
                        ),
                        theme.accent,
                    );
                }
            }

            if !native_menus()
                && let Some(open) = &menu_bar.open
            {
                painter.fill(open.panel, theme.panel_bg);
                painter.stroke(open.panel, theme.pane_border);
                let pointer = (
                    self.pointer.0.max(0.0) as usize,
                    self.pointer.1.max(0.0) as usize,
                );
                for (index, (rect, row)) in open.rows.iter().enumerate() {
                    let Some(row) = row else {
                        let y = rect.y + rect.h / 2;
                        painter.fill(
                            Rect::new(rect.x + 8, y, rect.w.saturating_sub(16), 1),
                            theme.pane_border,
                        );
                        continue;
                    };
                    let hovered = rect.contains(pointer.0, pointer.1) && row.selectable();
                    if hovered || index == self.menu_selected {
                        painter.fill(*rect, theme.sidebar_active);
                    }
                    let chord = row.chord(&self.config.shortcuts);
                    let label = row.label(&self.sessions);
                    let font = self.chrome_font();
                    let y = rect.y + rect.h.saturating_sub(chrome_cell.height) / 2;
                    let chord_width = chord
                        .as_deref()
                        .map(|chord| font.advance(chord, font::TextStyle::NORMAL) + 12)
                        .unwrap_or(0);
                    painter.text_elided(
                        font,
                        (rect.x + 12, y),
                        &label,
                        font::TextStyle::NORMAL,
                        theme.text_primary,
                        rect.w.saturating_sub(chord_width + 24),
                    );
                    if let Some(chord) = chord {
                        let font = self.chrome_font();
                        let width = font.advance(&chord, font::TextStyle::NORMAL);
                        painter.text(
                            font,
                            (rect.right().saturating_sub(width + 12), y),
                            &chord,
                            font::TextStyle::NORMAL,
                            theme.text_tertiary,
                            rect.w,
                        );
                    }
                }
            }
            if let Some(content) = self.panel_data() {
                let geometry = panel::geometry(
                    Rect::new(0, 0, width, height),
                    self.scale,
                    content.query.is_some(),
                );
                let font = self.chrome_font();
                let row_height = font.cell().height + 8;
                let visible = panel::visible_rows(geometry.rows, row_height);
                let first = panel::first_visible(content.selected, content.rows.len(), visible);
                painter.panel(
                    font,
                    &paint::PanelStyle {
                        theme: &theme,
                        geometry: &geometry,
                        title: &content.title,
                        query: content.query.as_deref(),
                        rows: &content.rows,
                        selected: content.selected,
                        first,
                        hint: &content.hint,
                    },
                );
            }
        }

        let capture_at = self.smoke.unwrap_or(PNG_DELAY);
        if !self.captured
            && self.started.elapsed() >= capture_at
            && let Some(path) = self.smoke_png.clone()
        {
            write_png(&path, &buffer, width, height)
                .map_err(|error| format!("png {}: {error}", path.display()))?;
            self.captured = true;
            if self.smoke.is_none() {
                self.quit = true;
            }
        }

        self.update_ime_cursor(width, height);
        if !self.ready {
            trace_phase(self.started, "first paint");
        }
        buffer
            .present()
            .map_err(|error| format!("softbuffer present: {error}"))?;
        self.last_paint = Some(Instant::now());
        self.repaint_deferred = false;
        if std::env::var_os("BERTH_TRACE").is_some() {
            eprintln!(
                "berth-gui: paint {} ms",
                trace_started.elapsed().as_millis()
            );
        }
        if !self.ready {
            self.ready = true;
            println!(
                "berth-gui: window ready {width}x{height} ({} pane(s), {}x{} cell) in {} ms",
                panes.len(),
                cell.width,
                cell.height,
                self.started.elapsed().as_millis()
            );
        }
        Ok(())
    }

    fn paint_sidebar(
        &mut self,
        painter: &mut Painter<'_>,
        rows: &[ui::SidebarRow],
        area: Rect,
        theme: Theme,
    ) {
        painter.fill(area, theme.shell_bg);
        if self.sidebar_collapsed {
            self.paint_sidebar_rail(painter, area, theme);
            return;
        }
        let compact = self.config.compact_sidebar;
        let top_row = ui::sidebar_top_row(self.scale);
        let header = self.sidebar_layout().header;
        let scale = self.scale;
        // Compute the pill's text and colour before borrowing the chrome font,
        // so the filter fields can be read without a second `&mut self`.
        let hint = if self.sidebar_filter_active || !self.sidebar_filter.is_empty() {
            (
                format!(
                    "{}{}",
                    if self.sidebar_filter_active { "/" } else { "" },
                    self.sidebar_filter
                ),
                if self.sidebar_filter_active {
                    theme.text_primary
                } else {
                    theme.text_tertiary
                },
            )
        } else {
            ("Search or run".to_string(), theme.text_tertiary)
        };
        // While the chord modifier is held, every workspace row shows the number
        // that selects it, so a row that moved is still findable by its chord.
        let numbers = keys::primary_held(self.modifiers).then(|| {
            let state = lock(&self.state);
            ui::numbered_workspaces(&state, self.current_core_window().as_deref())
        });
        let font = self.chrome_font();
        let cell = font.cell();
        // Top band: the `Search or run` pill on the left, the collapse toggle on
        // the right.
        if let Some(pill) = ui::sidebar_search_pill(area, top_row) {
            painter.fill_rounded(pill, (8.0 * scale).round() as usize, theme.field_bg);
            let ty = pill.y + pill.h.saturating_sub(cell.height) / 2;
            painter.text_elided(
                font,
                (pill.x + 10, ty),
                &hint.0,
                font::TextStyle::NORMAL,
                hint.1,
                pill.w.saturating_sub(20),
            );
        }
        let toggle = ui::sidebar_toggle_button(area, top_row);
        painter.icon(
            Icon::PanelLeftClose,
            ui::button_icon(toggle),
            theme.text_tertiary,
        );
        // Section band: `Spaces` label with the group and workspace "+" buttons.
        let section = ui::sidebar_section_row(top_row, header);
        let label_y = section.y + section.h.saturating_sub(cell.height) / 2;
        painter.text(
            font,
            (14, label_y),
            "Spaces",
            font::TextStyle::BOLD,
            theme.text_tertiary,
            area.w.saturating_sub(90),
        );
        let button = ui::new_workspace_button(area, top_row, header);
        painter.icon(Icon::Plus, ui::button_icon(button), theme.text_secondary);
        let group_button = ui::new_group_button(area, top_row, header);
        painter.icon(
            Icon::FolderPlus,
            ui::button_icon(group_button),
            theme.text_tertiary,
        );
        for row in rows {
            painter.sidebar_row(font, row, theme, compact);
            if let Some(numbered) = numbers.as_deref()
                && let ui::RowKind::Workspace(workspace) = &row.kind
                && let Some(number) = ui::workspace_number(numbered, &workspace.id)
            {
                painter.number_badge(font, row.rect, number, theme);
            }
        }
        // Settings cog, pinned to the bottom corner. It stays in the footer; the
        // collapse toggle lives up in the top row.
        let footer = Rect::new(0, 0, area.w, area.h);
        let cog = ui::settings_button(footer, top_row);
        painter.icon(
            Icon::SlidersHorizontal,
            ui::button_icon(cog),
            theme.text_tertiary,
        );
        // A single hairline separates the column from the canvas.
        painter.fill(
            Rect::new(area.w.saturating_sub(1), 0, 1, area.h),
            theme.pane_border,
        );
    }

    /// Paint the collapsed icon rail: the expand toggle, the new-workspace `+`
    /// and one centred coloured dot per workspace, each in a rounded tile.
    fn paint_sidebar_rail(&mut self, painter: &mut Painter<'_>, area: Rect, theme: Theme) {
        let (workspaces, active_id) = {
            let state = lock(&self.state);
            let scope = self.current_core_window();
            let ids: Vec<String> = state
                .workspaces
                .iter()
                .filter(|workspace| ui::in_window(workspace, scope.as_deref()))
                .map(|workspace| workspace.id.clone())
                .collect();
            let active = ui::active_workspace_in(&state, scope.as_deref());
            let mut list: Vec<(String, u32)> = Vec::new();
            for id in ui::ordered_workspaces(&state, &ids) {
                let Some(workspace) = state.workspace(&id) else {
                    continue;
                };
                let dot =
                    ui::parse_color(workspace.color.as_deref()).unwrap_or(theme.text_tertiary);
                list.push((workspace.id.clone(), dot));
            }
            (list, active)
        };
        let scale = self.scale;
        let layout = ui::rail_layout(area, scale, workspaces.len());
        // Expand toggle at the top so the sidebar can always be reopened.
        painter.icon(
            Icon::PanelLeftOpen,
            ui::button_icon(layout.toggle),
            theme.text_tertiary,
        );
        // New-workspace `+`.
        painter.icon(
            Icon::Plus,
            ui::button_icon(layout.plus),
            theme.text_secondary,
        );
        // Held chord modifier: the tiles show shortcut numbers instead of dots,
        // so a rail scrambled by attention still names each workspace.
        let numbers = keys::primary_held(self.modifiers).then(|| {
            let state = lock(&self.state);
            ui::numbered_workspaces(&state, self.current_core_window().as_deref())
        });
        let font = self.chrome_font();
        let cell = font.cell();
        // One tile per workspace, the active one filled under its coloured dot.
        for (index, rect) in layout.items.iter().enumerate() {
            let (id, dot_color) = &workspaces[index];
            let active = active_id.as_deref() == Some(id.as_str());
            let radius = (8.0 * scale).round() as usize;
            if active {
                painter.fill_rounded(*rect, radius, theme.sidebar_active);
            }
            if let Some(numbered) = numbers.as_deref()
                && let Some(number) = ui::workspace_number(numbered, id)
            {
                let text = number.to_string();
                let advance = font.advance(&text, font::TextStyle::BOLD);
                painter.text(
                    font,
                    (
                        rect.x + rect.w.saturating_sub(advance) / 2,
                        rect.y + rect.h.saturating_sub(cell.height) / 2,
                    ),
                    &text,
                    font::TextStyle::BOLD,
                    theme.text_primary,
                    rect.w,
                );
                continue;
            }
            let dot_radius = (rect.w / 6).max(3);
            painter.dot(
                (rect.x + rect.w / 2, rect.y + rect.h / 2),
                dot_radius,
                *dot_color,
            );
        }
        painter.fill(
            Rect::new(area.w.saturating_sub(1), 0, 1, area.h),
            theme.pane_border,
        );
    }

    // ---- mouse -------------------------------------------------------

    /// The pane and grid cell under a point, with its mouse-tracking settings.
    fn mouse_target(&mut self, point: (usize, usize)) -> Option<MouseTarget> {
        let nav = self.nav();
        let (panes, _) = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                nav.area,
                nav.cell.height,
                nav.tab_height,
                None,
                self.pane_options(),
            )
        };
        let pane = ui::pane_at(&panes, point.0, point.1)?;
        let surface_id = pane.surface.clone()?;
        if !pane.content.contains(point.0, point.1) {
            return None;
        }
        let view = self.host.screen_view(&surface_id).ok()?;
        Some(MouseTarget {
            surface_id,
            col: ((point.0.saturating_sub(pane.content.x)) / nav.cell.width.max(1)) as u16,
            row: ((point.1.saturating_sub(pane.content.y)) / nav.cell.height.max(1)) as u16,
            mode: view.mouse_mode,
            encoding: view.mouse_encoding,
        })
    }

    fn send_mouse(&self, target: &MouseTarget, report: mouse::Report) {
        if let Some(bytes) = mouse::encode(report, target.encoding)
            && let Err(error) = self.host.send_bytes(&target.surface_id, &bytes)
        {
            eprintln!("berth-gui: mouse: {error}");
        }
    }

    fn modifiers_bits(&self) -> mouse::Modifiers {
        mouse::Modifiers {
            shift: self.modifiers.shift_key(),
            alt: self.modifiers.alt_key(),
            ctrl: self.modifiers.control_key(),
        }
    }

    fn report_button(&mut self, button: MouseButton, released: bool) -> bool {
        let Some(button) = mouse_button(button) else {
            return false;
        };
        let point = (
            self.pointer.0.max(0.0) as usize,
            self.pointer.1.max(0.0) as usize,
        );
        let Some(target) = self.mouse_target(point) else {
            return false;
        };
        if !target.mode.is_on() || self.modifiers.shift_key() {
            return false;
        }
        if !mouse::should_report(target.mode, !released) {
            return false;
        }
        // A program that tracks the mouse consumes the press, so focus has to
        // move here or the pane never becomes the keyboard target.
        if needs_focus_before_report(
            released,
            self.active_surface().as_deref(),
            &target.surface_id,
        ) {
            self.activate(&target.surface_id);
        }
        self.send_mouse(
            &target,
            mouse::Report {
                col: target.col,
                row: target.row,
                button,
                release: released,
                motion: false,
                modifiers: self.modifiers_bits(),
            },
        );
        true
    }

    fn report_wheel(&mut self, up: bool) -> bool {
        let point = (
            self.pointer.0.max(0.0) as usize,
            self.pointer.1.max(0.0) as usize,
        );
        let Some(target) = self.mouse_target(point) else {
            return false;
        };
        if !target.mode.is_on() || self.modifiers.shift_key() {
            return false;
        }
        self.send_mouse(
            &target,
            mouse::Report {
                col: target.col,
                row: target.row,
                button: if up {
                    mouse::Button::WheelUp
                } else {
                    mouse::Button::WheelDown
                },
                release: false,
                motion: false,
                modifiers: self.modifiers_bits(),
            },
        );
        true
    }

    /// Report a horizontal wheel event (xterm buttons 6 and 7). Programs that
    /// do not track the mouse never see it; nothing scrolls sideways here.
    fn report_wheel_horizontal(&mut self, right: bool) -> bool {
        let point = (
            self.pointer.0.max(0.0) as usize,
            self.pointer.1.max(0.0) as usize,
        );
        let Some(target) = self.mouse_target(point) else {
            return false;
        };
        if !target.mode.is_on() {
            return false;
        }
        self.send_mouse(
            &target,
            mouse::Report {
                col: target.col,
                row: target.row,
                button: if right {
                    mouse::Button::WheelRight
                } else {
                    mouse::Button::WheelLeft
                },
                release: false,
                motion: false,
                modifiers: self.modifiers_bits(),
            },
        );
        true
    }

    /// The link under the pointer, if any, with the surface and cell it lives in.
    fn link_under_pointer(&mut self) -> Option<String> {
        if self.overlay.is_some() {
            return None;
        }
        let point = (
            self.pointer.0.max(0.0) as usize,
            self.pointer.1.max(0.0) as usize,
        );
        let target = self.mouse_target(point)?;
        if let Ok(view) = self.host.screen_view(&target.surface_id) {
            let index = usize::from(target.row) * usize::from(view.cols) + usize::from(target.col);
            if let Some(link) = view
                .cells
                .get(index)
                .and_then(|cell| cell.hyperlink.as_deref())
            {
                return Some(link.to_string());
            }
        }
        let row = self.host.line_text(&target.surface_id, target.row).ok()?;
        links::link_at(&row, target.col as usize).map(|(_, _, link)| link)
    }

    /// Open the tab/pane action menu for a right-click. Returns false when the
    /// press landed somewhere with no pane.
    fn open_context(&mut self, point: (usize, usize)) -> bool {
        let nav = self.nav();
        if nav.area.x > 0 && point.0 < nav.area.x {
            return false;
        }
        let panes = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                nav.area,
                nav.cell.height,
                nav.tab_height,
                None,
                self.pane_options(),
            )
            .0
        };
        let Some(pane) = ui::pane_at(&panes, point.0, point.1) else {
            return false;
        };
        let surface_id = pane
            .tabs
            .iter()
            .find(|tab| tab.rect.contains(point.0, point.1))
            .map(|tab| tab.id.clone())
            .or_else(|| pane.surface.clone());
        self.overlay = Some(Overlay::Context {
            surface_id,
            pane_id: Some(pane.pane_id.clone()),
            selected: 0,
        });
        true
    }

    fn open_link_under_pointer(&mut self) {
        let Some(link) = self.link_under_pointer() else {
            return;
        };
        if let Some((workspace_name, number)) = links::terminal_address(&link) {
            if let Some(surface_id) =
                self.terminal_address_target(workspace_name.as_deref(), number)
            {
                self.overlay = Some(Overlay::Peek { surface_id });
                self.request_redraw();
            }
            return;
        }
        if let Err(error) = links::open(&link) {
            eprintln!("berth-gui: open {link}: {error}");
        }
    }

    /// Resolve `t7` or `workspace/t7` to a surface: the one-based terminal
    /// index in that workspace's pane tree (the active workspace when absent).
    fn terminal_address_target(
        &self,
        workspace_name: Option<&str>,
        number: usize,
    ) -> Option<String> {
        let state = lock(&self.state);
        let workspace = match workspace_name {
            Some(name) => state
                .workspaces
                .iter()
                .find(|workspace| workspace.name.eq_ignore_ascii_case(name))?,
            None => ui::active_workspace(&state).and_then(|id| state.workspace(&id))?,
        };
        let mut surfaces = Vec::new();
        for pane_id in workspace.root.leaves() {
            if let Some(pane) = state.panes.get(pane_id) {
                surfaces.extend(pane.surfaces.iter().cloned());
            }
        }
        surfaces.get(number.saturating_sub(1)).cloned()
    }

    /// Pointer shape for the element under it.
    fn update_cursor_icon(&mut self) {
        let Some(window) = self.window.clone() else {
            return;
        };
        let point = (
            self.pointer.0.max(0.0) as usize,
            self.pointer.1.max(0.0) as usize,
        );
        let icon = self.cursor_icon_at(point);
        if icon != self.cursor_icon {
            self.cursor_icon = icon;
            window.set_cursor(icon);
        }
    }

    fn cursor_icon_at(&mut self, point: (usize, usize)) -> CursorIcon {
        if self.overlay.is_some() {
            return CursorIcon::Default;
        }
        let nav = self.nav();
        let (panes, dividers) = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                nav.area,
                nav.cell.height,
                nav.tab_height,
                None,
                self.pane_options(),
            )
        };
        if let Some(divider) = dividers
            .iter()
            .find(|divider| divider.grab.contains(point.0, point.1))
        {
            return match divider.orientation {
                Orientation::Horizontal => CursorIcon::ColResize,
                Orientation::Vertical => CursorIcon::RowResize,
            };
        }
        if self.sidebar_visible
            && !self.sidebar_collapsed
            && point.0 < nav.area.x
            && (point.0 as f64 - self.sidebar_pixels() as f64).abs() <= DIVIDER_EDGE as f64
        {
            return CursorIcon::ColResize;
        }
        let Some(pane) = ui::pane_at(&panes, point.0, point.1) else {
            return CursorIcon::Default;
        };
        if pane.tab_bar.contains(point.0, point.1) {
            return CursorIcon::Pointer;
        }
        if pane.gutter.w > 0 && pane.gutter.contains(point.0, point.1) {
            return CursorIcon::Pointer;
        }
        if pane.content.contains(point.0, point.1) {
            if self.reporting_to_pty(point) {
                return CursorIcon::Default;
            }
            if self.link_under_pointer().is_some() {
                return CursorIcon::Pointer;
            }
            return CursorIcon::Text;
        }
        CursorIcon::Default
    }

    fn reporting_to_pty(&mut self, point: (usize, usize)) -> bool {
        self.mouse_target(point)
            .map(|target| target.mode.is_on())
            .unwrap_or(false)
    }

    fn report_motion(&mut self) -> bool {
        let Some(held) = self.mouse_down else {
            return false;
        };
        let Some(button) = mouse_button(held) else {
            return false;
        };
        let point = (
            self.pointer.0.max(0.0) as usize,
            self.pointer.1.max(0.0) as usize,
        );
        let Some(target) = self.mouse_target(point) else {
            return false;
        };
        let mode = target.mode;
        if !matches!(mode, MouseMode::Drag | MouseMode::Motion) {
            return false;
        }
        self.send_mouse(
            &target,
            mouse::Report {
                col: target.col,
                row: target.row,
                button,
                release: false,
                motion: true,
                modifiers: self.modifiers_bits(),
            },
        );
        true
    }

    fn mouse_pressed(&mut self, button: MouseButton) {
        // A drag can end without `HoveredFileCancelled` (the platform does not
        // guarantee it), and a stuck hover would swallow every later drag.
        if matches!(self.drag, Drag::FileDrop) {
            self.drag = Drag::None;
        }
        let point = (
            self.pointer.0.max(0.0) as usize,
            self.pointer.1.max(0.0) as usize,
        );
        if self.overlay.is_some() {
            if button == MouseButton::Left {
                self.overlay_click(point);
            }
            self.request_redraw();
            return;
        }
        // The painted menu bar and its dropdown take the click before any pane
        // does; macOS and Windows have a native bar instead.
        if !native_menus() && button == MouseButton::Left && self.menu_click(point) {
            self.request_redraw();
            return;
        }
        let primary = self.modifiers.super_key()
            || (!cfg!(target_os = "macos") && self.modifiers.control_key());
        if button == MouseButton::Left && primary {
            self.open_link_under_pointer();
            return;
        }
        if button == MouseButton::Right && self.open_context(point) {
            self.request_redraw();
            return;
        }
        if self.report_button(button, false) {
            self.mouse_down = Some(button);
            return;
        }
        match button {
            MouseButton::Left => self.left_pressed(point),
            MouseButton::Middle => self.middle_pressed(point),
            _ => {}
        }
        self.request_redraw();
    }

    fn mouse_released(&mut self, button: MouseButton) {
        if self.report_button(button, true) {
            self.mouse_down = None;
            self.request_redraw();
            return;
        }
        self.mouse_down = None;
        if button != MouseButton::Left {
            self.request_redraw();
            return;
        }
        if let Drag::Tab {
            surface_id,
            pane_id,
            start_x,
        } = std::mem::replace(&mut self.drag, Drag::None)
        {
            let end_x = self.pointer.0.max(0.0) as usize;
            self.finish_tab_drag(&surface_id, &pane_id, start_x, end_x);
        }
        if let Some(surface_id) = self.active_surface()
            && let Some(selection) = self.selection.get_mut(&surface_id)
        {
            selection.dragging = false;
        }
        self.copy_on_select();
        self.request_redraw();
    }

    /// Touch input: one finger is the mouse pointer and a press; a second
    /// finger turns the gesture into a scroll, because a phone has no wheel.
    /// The desktop mouse path has no touch source, so this is shared by every
    /// platform that reports touches.
    fn touch(&mut self, touch: winit::event::Touch) {
        use winit::event::TouchPhase;
        self.pointer = (touch.location.x, touch.location.y);
        match touch.phase {
            TouchPhase::Started => {
                self.touch_ids.insert(touch.id);
                self.touch_last_y.insert(touch.id, touch.location.y);
                if self.touch_ids.len() == 1 {
                    self.touch_pointer = Some(touch.id);
                    self.mouse_pressed(MouseButton::Left);
                } else if self.touch_pointer.take().is_some() {
                    self.mouse_released(MouseButton::Left);
                }
                self.request_redraw();
            }
            TouchPhase::Moved => {
                let last = self.touch_last_y.insert(touch.id, touch.location.y);
                if self.touch_ids.len() >= 2 {
                    // Positive wheel y scrolls toward newer output; a finger
                    // moving up (y decreasing) reveals newer output.
                    if let Some(last) = last {
                        let dy = touch.location.y - last;
                        if dy != 0.0 {
                            self.wheel(MouseScrollDelta::PixelDelta(PhysicalPosition::new(
                                0.0, dy,
                            )));
                        }
                    }
                    return;
                }
                if self.touch_pointer == Some(touch.id) {
                    if self.mouse_down.is_some() && self.report_motion() {
                        return;
                    }
                    self.drag_to_pointer();
                    self.update_cursor_icon();
                    self.request_redraw();
                }
            }
            TouchPhase::Ended | TouchPhase::Cancelled => {
                self.touch_ids.remove(&touch.id);
                self.touch_last_y.remove(&touch.id);
                if self.touch_pointer == Some(touch.id) {
                    self.touch_pointer = None;
                    self.mouse_released(MouseButton::Left);
                }
                self.request_redraw();
            }
        }
    }

    fn middle_pressed(&mut self, point: (usize, usize)) {
        let nav = self.nav();
        let state = lock(&self.state);
        let rows = self.sidebar_rows(&state, Rect::new(0, 0, nav.area.x, nav.height));
        drop(state);
        if let Some(row) = rows.iter().find(|row| row.rect.contains(point.0, point.1))
            && let ui::RowKind::Workspace(workspace) = &row.kind
        {
            let params = serde_json::json!({"workspace_id": workspace.id});
            if let Err(error) = self.dispatch("workspace.close", params) {
                eprintln!("berth-gui: workspace.close: {error}");
            }
            return;
        }
        let (panes, _) = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                nav.area,
                nav.cell.height,
                nav.tab_height,
                None,
                self.pane_options(),
            )
        };
        for pane in &panes {
            if let Some(tab) = pane
                .tabs
                .iter()
                .find(|tab| tab.rect.contains(point.0, point.1))
            {
                self.close_surface(&tab.id);
                return;
            }
        }
    }

    fn left_pressed(&mut self, point: (usize, usize)) {
        let nav = self.nav();
        if nav.area.x > 0 && point.0 < nav.area.x {
            self.sidebar_pressed(point, nav);
            return;
        }
        let (panes, dividers) = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                nav.area,
                nav.cell.height,
                nav.tab_height,
                None,
                self.pane_options(),
            )
        };
        if let Some(divider) = dividers
            .iter()
            .find(|divider| divider.grab.contains(point.0, point.1))
        {
            self.drag = Drag::Divider(divider.clone());
            return;
        }
        for pane in &panes {
            if !pane.rect.contains(point.0, point.1) {
                continue;
            }
            if let Some(overflow) = pane.overflow
                && overflow.contains(point.0, point.1)
            {
                let selected = lock(&self.state)
                    .panes
                    .get(&pane.pane_id)
                    .map(|pane| pane.active)
                    .unwrap_or(0);
                self.overlay = Some(Overlay::TabMenu {
                    pane_id: pane.pane_id.clone(),
                    selected,
                });
                return;
            }
            if pane
                .new_tab
                .is_some_and(|rect| rect.contains(point.0, point.1))
            {
                self.new_tab_in(&pane.pane_id);
                return;
            }
            if let Some(tab) = pane
                .tabs
                .iter()
                .find(|tab| tab.close.contains(point.0, point.1))
            {
                self.close_surface(&tab.id);
                return;
            }
            if let Some(tab) = pane
                .tabs
                .iter()
                .find(|tab| tab.rect.contains(point.0, point.1))
            {
                if self.same_click(point, ClickTarget::Tab(tab.id.clone())) {
                    let value = lock(&self.state)
                        .surface(&tab.id)
                        .and_then(|surface| surface.user_title.clone())
                        .unwrap_or_default();
                    self.open_rename(RenameTarget::Tab(tab.id.clone()), value);
                    return;
                }
                self.record_click(point, ClickTarget::Tab(tab.id.clone()));
                self.activate(&tab.id);
                self.drag = Drag::Tab {
                    surface_id: tab.id.clone(),
                    pane_id: pane.pane_id.clone(),
                    start_x: point.0,
                };
                return;
            }
            if pane.tab_bar.contains(point.0, point.1) {
                if self.same_click(point, ClickTarget::TabStrip(pane.pane_id.clone())) {
                    self.new_tab_in(&pane.pane_id);
                } else {
                    self.record_click(point, ClickTarget::TabStrip(pane.pane_id.clone()));
                }
                return;
            }
            if pane.content.contains(point.0, point.1) {
                self.pane_pressed(pane, point, nav.cell);
                return;
            }
        }
    }

    fn pane_pressed(&mut self, pane: &PaneView, point: (usize, usize), cell: CellSize) {
        let Some(surface_id) = &pane.surface else {
            return;
        };
        if pane.gutter.w > 0 && pane.gutter.contains(point.0, point.1) {
            self.gutter_pressed(surface_id, pane, point, cell);
            return;
        }
        let column = (point.0.saturating_sub(pane.content.x)) / cell.width.max(1);
        let row = (point.1.saturating_sub(pane.content.y)) / cell.height.max(1);
        let target = Cell {
            row: row.min(u16::MAX as usize) as u16,
            col: column.min(u16::MAX as usize) as u16,
        };
        // A click in copy mode moves its cursor and extends a visual selection.
        // Starting a mouse selection instead would abandon the mode's cursor.
        if self.copy_mode.is_some() {
            self.copy_mode_click(surface_id, target);
            return;
        }
        let shift = self.modifiers.shift_key();
        let already_focused = pane.focused;
        if !already_focused {
            self.activate(surface_id);
        }
        if shift
            && already_focused
            && let Some(selection) = self.selection.get_mut(surface_id)
        {
            selection.extend(target);
            selection.dragging = true;
            self.last_selection = Some(surface_id.clone());
            return;
        }
        if self.same_click(point, ClickTarget::Pane(surface_id.clone())) {
            let Ok(line) = self.host.line_text(surface_id, target.row) else {
                return;
            };
            let selection = Selection::word_at(target, &line);
            self.selection.insert(surface_id.clone(), selection);
            self.last_selection = Some(surface_id.clone());
            return;
        }
        self.record_click(point, ClickTarget::Pane(surface_id.clone()));
        self.selection
            .insert(surface_id.clone(), Selection::new(target));
        self.last_selection = Some(surface_id.clone());
    }

    /// Click in the gutter: scroll that prompt to the top of the pane, so the
    /// command and its output read from the start. A click on a row with no
    /// prompt mark does nothing.
    fn gutter_pressed(
        &mut self,
        surface_id: &str,
        pane: &PaneView,
        point: (usize, usize),
        cell: CellSize,
    ) {
        if cell.height == 0 {
            return;
        }
        let Ok(view) = self.host.screen_view(surface_id) else {
            return;
        };
        let row = point.1.saturating_sub(pane.gutter.y) / cell.height;
        let first_line = view.scrollback_len.saturating_sub(view.scrollback);
        let line = first_line.saturating_add(row);
        let Some(mark) = view
            .prompt_marks
            .iter()
            .find(|mark| mark.line == line && mark.kind == prompt::PromptKind::Prompt)
        else {
            return;
        };
        let target = mark.line;
        let offset = view.scrollback_len.saturating_sub(target);
        if let Ok(applied) = self.host.set_scrollback(surface_id, offset) {
            self.scroll.insert(surface_id.to_string(), applied);
            self.show_prompt_timing(surface_id, Some(mark));
            self.request_redraw();
        }
    }

    fn sidebar_pressed(&mut self, point: (usize, usize), nav: Nav) {
        // Collapsed rail: the top tile expands, the next is the new-workspace
        // button, and the rest select a workspace.
        if self.sidebar_collapsed {
            let ids = {
                let state = lock(&self.state);
                let scope = self.current_core_window();
                let ids: Vec<String> = state
                    .workspaces
                    .iter()
                    .filter(|workspace| ui::in_window(workspace, scope.as_deref()))
                    .map(|workspace| workspace.id.clone())
                    .collect();
                ui::ordered_workspaces(&state, &ids)
            };
            let layout = ui::rail_layout(nav.sidebar, self.scale, ids.len());
            if layout.toggle.contains(point.0, point.1) {
                self.sidebar_collapsed = false;
                self.sized.clear();
                self.request_redraw();
                return;
            }
            if layout.plus.contains(point.0, point.1) {
                if let Err(error) = self.dispatch("workspace.create", serde_json::json!({})) {
                    eprintln!("berth-gui: workspace.create: {error}");
                }
                return;
            }
            if let Some(index) = layout.item_at(point.0, point.1)
                && let Some(id) = ids.get(index)
            {
                self.select_workspace(id);
                return;
            }
            return;
        }
        let header = self.sidebar_layout().header;
        let top_row = ui::sidebar_top_row(self.scale);
        // The collapse toggle lives in the top row, beside the search pill.
        if ui::sidebar_toggle_button(nav.sidebar, top_row).contains(point.0, point.1) {
            self.sidebar_collapsed = true;
            self.sized.clear();
            self.request_redraw();
            return;
        }
        // The search pill starts a filter when clicked.
        if ui::sidebar_search_pill(nav.sidebar, top_row)
            .is_some_and(|pill| pill.contains(point.0, point.1))
        {
            self.sidebar_filter_active = true;
            self.sidebar_filter.clear();
            self.request_redraw();
            return;
        }
        if ui::new_group_button(nav.sidebar, top_row, header).contains(point.0, point.1) {
            self.new_group();
            return;
        }
        if ui::new_workspace_button(nav.sidebar, top_row, header).contains(point.0, point.1) {
            if let Err(error) = self.dispatch("workspace.create", serde_json::json!({})) {
                eprintln!("berth-gui: workspace.create: {error}");
            }
            return;
        }
        // The cog shares the sidebar column footer; the same pure geometry the
        // painter uses decides the hit target.
        let footer = Rect::new(0, 0, nav.sidebar.w, nav.sidebar.h);
        if ui::settings_button(footer, top_row).contains(point.0, point.1) {
            self.overlay = Some(Overlay::Settings {
                selected: 0,
                recording: None,
            });
            self.request_redraw();
            return;
        }
        if (point.0 as f64 - self.sidebar_pixels() as f64).abs() <= DIVIDER_EDGE as f64 {
            self.drag = Drag::SidebarWidth {
                start_x: point.0 as f64,
                start_width: self.sidebar_width,
            };
            return;
        }
        let rows = {
            let state = lock(&self.state);
            self.sidebar_rows(&state, Rect::new(0, 0, nav.area.x, nav.height))
        };
        let Some(row) = rows.iter().find(|row| row.rect.contains(point.0, point.1)) else {
            if self.same_click(point, ClickTarget::SidebarEmpty) {
                self.new_workspace();
            } else {
                self.record_click(point, ClickTarget::SidebarEmpty);
            }
            return;
        };
        match &row.kind {
            ui::RowKind::Group {
                id,
                collapsed,
                color,
                ..
            } => {
                if self.modifiers.shift_key() {
                    let next = next_row_color(color.as_deref());
                    if let Err(error) = self.dispatch(
                        "group.update",
                        serde_json::json!({"group_id": id, "color": next}),
                    ) {
                        eprintln!("berth-gui: group colour: {error}");
                    }
                    return;
                }
                if self.same_click(point, ClickTarget::GroupRow(id.clone())) {
                    let name = lock(&self.state)
                        .groups
                        .iter()
                        .find(|group| &group.id == id)
                        .map(|group| group.name.clone())
                        .unwrap_or_default();
                    self.open_rename(RenameTarget::Group(id.clone()), name);
                    return;
                }
                self.record_click(point, ClickTarget::GroupRow(id.clone()));
                let params = serde_json::json!({
                    "group_id": id,
                    "collapsed": !*collapsed,
                });
                if let Err(error) = self.dispatch("group.update", params) {
                    eprintln!("berth-gui: group.update: {error}");
                }
            }
            ui::RowKind::Workspace(workspace) => {
                if self.modifiers.shift_key() {
                    let next = next_row_color(workspace.color.as_deref());
                    if let Err(error) = self.dispatch(
                        "workspace.update",
                        serde_json::json!({"workspace_id": workspace.id, "color": next}),
                    ) {
                        eprintln!("berth-gui: workspace colour: {error}");
                    }
                    return;
                }
                if self.same_click(point, ClickTarget::WorkspaceRow(workspace.id.clone())) {
                    let name = lock(&self.state)
                        .workspace(&workspace.id)
                        .map(|workspace| workspace.name.clone())
                        .unwrap_or_default();
                    self.open_rename(RenameTarget::Workspace(workspace.id.clone()), name);
                    return;
                }
                self.record_click(point, ClickTarget::WorkspaceRow(workspace.id.clone()));
                self.select_workspace(&workspace.id);
                self.drag = Drag::Workspace {
                    id: workspace.id.clone(),
                    last_target: None,
                };
            }
            ui::RowKind::Agent {
                workspace_id,
                surface_id,
                ..
            } => {
                self.select_workspace(workspace_id);
                self.activate(surface_id);
            }
        }
    }

    fn same_click(&self, point: (usize, usize), target: ClickTarget) -> bool {
        self.last_click.as_ref().is_some_and(|click| {
            click.target == target
                && click.at.elapsed() < Duration::from_millis(400)
                && click.point.0.abs_diff(point.0) < 4
                && click.point.1.abs_diff(point.1) < 4
        })
    }

    fn record_click(&mut self, point: (usize, usize), target: ClickTarget) {
        self.last_click = Some(Click {
            at: Instant::now(),
            point,
            target,
        });
    }

    /// Wheel scrolling for the sidebar, clamped so the last row can be reached.
    fn scroll_sidebar(&mut self, lines: i32) {
        let (width, height) = self
            .window
            .as_ref()
            .map(|window| {
                let size = window.inner_size();
                (size.width as usize, size.height as usize)
            })
            .unwrap_or((0, 0));
        let area = Rect::new(0, 0, self.sidebar_pixels(), height);
        let layout = self.sidebar_layout();
        let row_height = layout.row_height as usize;
        let capacity = area
            .h
            .saturating_sub(layout.header)
            .checked_div(row_height.max(1))
            .unwrap_or(1)
            .max(1);
        let total = {
            let state = lock(&self.state);
            match self.current_core_window() {
                Some(core_id) => ui::build_sidebar_for_window(
                    &state,
                    &core_id,
                    area,
                    layout,
                    &self.theme,
                    0,
                    self.sidebar_filter_arg(),
                ),
                None => ui::build_sidebar_filtered(
                    &state,
                    area,
                    layout,
                    &self.theme,
                    0,
                    self.sidebar_filter_arg(),
                ),
            }
            .total
        };
        let max = total.saturating_sub(capacity);
        let current = self.sidebar_scroll as i32;
        let _ = width;
        self.sidebar_scroll = (current + lines).clamp(0, max as i32) as usize;
        self.request_redraw();
    }

    /// Live workspace reorder while a sidebar row is dragged.
    fn drag_workspace(&mut self, point: (usize, usize)) {
        let (id, previous) = match &self.drag {
            Drag::Workspace { id, last_target } => (id.clone(), last_target.clone()),
            _ => return,
        };
        let nav = self.nav();
        if nav.area.x == 0 {
            return;
        }
        let rows = {
            let state = lock(&self.state);
            self.sidebar_rows(&state, Rect::new(0, 0, nav.area.x, nav.height))
        };
        let Some(target) = rows.iter().find_map(|row| match &row.kind {
            ui::RowKind::Workspace(workspace)
                if row.rect.contains(point.0, point.1) && workspace.id != id =>
            {
                Some(workspace.id.clone())
            }
            _ => None,
        }) else {
            return;
        };
        if previous.as_deref() == Some(target.as_str()) {
            return;
        }
        let index = {
            let state = lock(&self.state);
            state
                .workspaces
                .iter()
                .position(|workspace| workspace.id == target)
        };
        let Some(index) = index else {
            return;
        };
        if let Drag::Workspace { last_target, .. } = &mut self.drag {
            *last_target = Some(target);
        }
        let params = serde_json::json!({
            "workspace_id": id,
            "index": index,
        });
        if let Err(error) = self.dispatch("workspace.move", params) {
            eprintln!("berth-gui: workspace.move: {error}");
        }
        self.request_redraw();
    }

    fn drag_to_pointer(&mut self) {
        let point = (
            self.pointer.0.max(0.0) as usize,
            self.pointer.1.max(0.0) as usize,
        );
        match &self.drag {
            // A hovering file is a drop target, not a drag gesture: the cursor
            // moves but nothing follows the pointer.
            Drag::FileDrop => {}
            Drag::None => {
                if self.selection.values().any(|selection| selection.dragging) {
                    let nav = self.nav();
                    let Some(surface_id) = self.active_surface() else {
                        return;
                    };
                    let (panes, _) = {
                        let state = lock(&self.state);
                        ui::build_panes(
                            &state,
                            nav.area,
                            nav.cell.height,
                            nav.tab_height,
                            None,
                            self.pane_options(),
                        )
                    };
                    let Some(pane) = ui::pane_at(&panes, point.0, point.1) else {
                        return;
                    };
                    if pane.surface.as_deref() != Some(surface_id.as_str()) {
                        return;
                    }
                    let cell = Cell {
                        row: ((point.1.saturating_sub(pane.content.y)) / nav.cell.height.max(1))
                            as u16,
                        col: ((point.0.saturating_sub(pane.content.x)) / nav.cell.width.max(1))
                            as u16,
                    };
                    if let Some(selection) = self.selection.get_mut(&surface_id) {
                        selection.extend(cell);
                    }
                    self.last_selection = Some(surface_id.clone());
                    self.request_redraw();
                }
            }
            Drag::Tab { .. } => {}
            Drag::Divider(divider) => {
                let axis = match divider.orientation {
                    Orientation::Horizontal => point.0,
                    Orientation::Vertical => point.1,
                };
                let weight = layout::dragged_weight(divider, axis);
                let params = serde_json::json!({
                    "split_id": divider.split_id,
                    "index": divider.child,
                    "weight": weight,
                });
                let split_id = divider.split_id.clone();
                let child = divider.child;
                if let Err(error) = self.dispatch("split.resize", params) {
                    eprintln!("berth-gui: split.resize {split_id}/{child}: {error}");
                }
                self.request_redraw();
            }
            Drag::Workspace { .. } => self.drag_workspace(point),
            Drag::SidebarWidth {
                start_x,
                start_width,
            } => {
                let delta = (point.0 as f64 - start_x) / self.scale;
                self.sidebar_width = (start_width + delta)
                    .clamp(config::MIN_SIDEBAR_WIDTH, config::MAX_SIDEBAR_WIDTH);
                self.request_redraw();
            }
        }
    }

    /// Ask the system where the cursor is, so a file drop lands on the pane
    /// under the release point instead of the last reported pointer position.
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    fn pointer_at_cursor(&mut self) {
        let Some(window) = &self.window else {
            return;
        };
        #[cfg(windows)]
        let point = win32::cursor_in_window(window);
        #[cfg(target_os = "macos")]
        let point = macos::cursor_in_window(window);
        #[cfg(target_os = "linux")]
        let point = linux::cursor_in_window(window);
        if let Some(point) = point {
            self.pointer = point;
        }
    }

    /// Collect a dropped path. winit reports one event per file, so the batch
    /// is drained on the next tick: one command line, one focus change, one
    /// redraw, instead of a dispatch per file.
    fn queue_drop(&mut self, path: std::path::PathBuf) {
        self.dropped.push(path.to_string_lossy().into_owned());
        self.request_redraw();
    }

    /// Type the queued paths into the pane the drop landed on, quoted for the
    /// shell that will read them.
    fn flush_drops(&mut self) {
        if self.dropped.is_empty() {
            return;
        }
        let paths = std::mem::take(&mut self.dropped);
        // A drop is text input, so it obeys the same modal gates as a key: an
        // overlay or copy mode is waiting for a decision, and typing into the
        // shell behind it (or resetting scroll under copy mode's absolute
        // cursor) would be wrong.
        if self.overlay.is_some() || self.copy_mode.is_some() || self.sidebar_filter_active {
            return;
        }
        let point = (
            self.pointer.0.max(0.0) as usize,
            self.pointer.1.max(0.0) as usize,
        );
        let surface_id = self.pane_under(point).or_else(|| self.active_surface());
        let Some(surface_id) = surface_id else {
            return;
        };
        // The shell that will read the text decides the quoting; a WSL pane on
        // Windows wants POSIX quoting, so the program is asked, not the host.
        let program = lock(&self.state)
            .surface(&surface_id)
            .and_then(|surface| surface.argv.first().cloned())
            .unwrap_or_default();
        let syntax = drop::Syntax::for_program(&program, cfg!(windows));
        let text = drop::drop_text(&paths, syntax);
        if text.is_empty() {
            // Every path was untypable (a control character in the name).
            log::line(&format!("drop: refused {} unsafe path(s)", paths.len()));
            return;
        }
        // A full-screen program has no line editor: in vim normal mode a
        // quoted path is a sequence of commands, so typing it corrupts the
        // buffer. Refuse rather than guess.
        if self
            .host
            .screen_view(&surface_id)
            .map(|view| view.alternate_screen)
            .unwrap_or(false)
        {
            log::line(&format!(
                "drop: {surface_id} is running a full-screen program"
            ));
            return;
        }
        // A bracketed paste makes the line editor insert the bytes literally,
        // which is the only thing that survives a path containing a character
        // the editor would otherwise act on.
        let bracketed = self
            .host
            .screen_view(&surface_id)
            .map(|view| view.bracketed_paste)
            .unwrap_or(false);
        let payload = if bracketed {
            format!("\x1b[200~{text}\x1b[201~")
        } else {
            text
        };
        if let Err(error) = self.host.send_text(&surface_id, &payload) {
            eprintln!("berth-gui: drop: {error}");
            return;
        }
        if self.active_surface().as_deref() != Some(surface_id.as_str()) {
            self.activate(&surface_id);
        }
        self.reset_scroll(&surface_id);
        self.request_redraw();
    }

    /// The surface of the pane containing `point`, if any.
    fn pane_under(&mut self, point: (usize, usize)) -> Option<String> {
        let nav = self.nav();
        let panes = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                nav.area,
                nav.cell.height,
                nav.tab_height,
                None,
                self.pane_options(),
            )
            .0
        };
        ui::pane_at(&panes, point.0, point.1)?.surface.clone()
    }

    fn wheel(&mut self, delta: MouseScrollDelta) {
        let (x, y) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (f64::from(x), f64::from(y)),
            MouseScrollDelta::PixelDelta(position) => (position.x, position.y),
        };
        // A trackpad reports both axes. Horizontal gestures go to the program
        // as buttons 6/7; there is no horizontal scrollback to fall back on.
        if let Some(right) = mouse::horizontal_gesture(x, y) {
            self.report_wheel_horizontal(right);
            return;
        }
        if y == 0.0 {
            return;
        }
        if self.report_wheel(y > 0.0) {
            return;
        }
        let cell = self.cell();
        let lines = match delta {
            MouseScrollDelta::LineDelta(_, y) => (y * keys::SCROLL_STEP as f32).round() as i32,
            MouseScrollDelta::PixelDelta(position) => {
                let per = cell.height.max(1) as f64;
                let raw = position.y / per;
                if raw.abs() < 1.0 {
                    if raw == 0.0 {
                        0
                    } else if raw > 0.0 {
                        1
                    } else {
                        -1
                    }
                } else {
                    raw.round() as i32
                }
            }
        };
        if lines == 0 {
            return;
        }
        let point = (
            self.pointer.0.max(0.0) as usize,
            self.pointer.1.max(0.0) as usize,
        );
        let nav = self.nav();
        if nav.area.x > 0 && point.0 < nav.area.x {
            self.scroll_sidebar(lines);
            return;
        }
        let (panes, _) = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                nav.area,
                cell.height,
                nav.tab_height,
                None,
                self.pane_options(),
            )
        };
        let Some(pane) = ui::pane_at(&panes, point.0, point.1) else {
            return;
        };
        if pane.tab_bar.contains(point.0, point.1) {
            let count = lock(&self.state)
                .panes
                .get(&pane.pane_id)
                .map(|pane| pane.surfaces.len())
                .unwrap_or(0);
            let step = if lines > 0 { -1 } else { 1 };
            let offset = self.tab_scroll.entry(pane.pane_id.clone()).or_insert(0);
            *offset = ((*offset as i32 + step).max(0) as usize).min(count.saturating_sub(1));
            self.request_redraw();
            return;
        }
        let Some(surface_id) = pane.surface.clone() else {
            return;
        };
        let current = self.scroll.get(&surface_id).copied().unwrap_or(0) as i32;
        let target = (current + lines).max(0) as usize;
        match self.host.set_scrollback(&surface_id, target) {
            Ok(applied) => {
                let shift = applied as i32 - current;
                self.scroll.insert(surface_id.clone(), applied);
                if let Some(selection) = self.selection.get_mut(&surface_id) {
                    selection.shift(shift, cell.height as u16);
                }
                // Copy mode's cursor is an absolute line, so a wheel scroll
                // moves the view under it; the painted rows have to be
                // recomputed or the tint stays on the old text.
                if self
                    .copy_mode
                    .as_ref()
                    .is_some_and(|mode| mode.surface_id == surface_id)
                {
                    self.copy_mode_paint_selection(&surface_id);
                }
            }
            Err(error) => eprintln!("berth-gui: scroll {surface_id}: {error}"),
        }
        self.request_redraw();
    }

    // ---- actions -----------------------------------------------------

    fn activate(&mut self, surface_id: &str) {
        let params = serde_json::json!({
            "surface_id": surface_id,
            "focus": true,
        });
        if let Err(error) = self.dispatch("surface.activate", params) {
            eprintln!("berth-gui: activate {surface_id}: {error}");
        }
        // Looking at a finished agent turns its `done` into `idle`, the same
        // way herdr acknowledges a finished worker once it is on screen.
        let finished: Vec<String> = {
            let state = lock(&self.state);
            state
                .agents
                .values()
                .filter(|agent| {
                    agent.surface_id == surface_id && agent.state == berth_core::AgentState::Done
                })
                .map(|agent| agent.id.clone())
                .collect()
        };
        for agent_id in finished {
            let _ = self.dispatch(
                "agent.update",
                serde_json::json!({
                    "agent_id": agent_id,
                    "state": "idle",
                    "detail": "looked at",
                }),
            );
        }
    }

    fn close_surface(&mut self, surface_id: &str) {
        let params = serde_json::json!({"surface_id": surface_id});
        match self.dispatch("surface.close", params) {
            Ok(_) => {
                self.selection.remove(surface_id);
                self.scroll.remove(surface_id);
                self.sized.remove(surface_id);
                self.last_meta.remove(surface_id);
                self.flashes.remove(surface_id);
                self.exit_announced.remove(surface_id);
                self.frames.remove(surface_id);
                self.prompt_surfaces.remove(surface_id);
                self.session_log.close(surface_id);
                self.logged.remove(surface_id);
                // A copy-mode session on this surface would otherwise keep
                // capturing keys for a pane that no longer exists.
                if self
                    .copy_mode
                    .as_ref()
                    .is_some_and(|mode| mode.surface_id == surface_id)
                {
                    self.copy_mode = None;
                }
            }
            Err(error) => eprintln!("berth-gui: close {surface_id}: {error}"),
        }
    }

    fn new_tab(&mut self) {
        // One lock: `ui::active_surface` reads the state by reference, so this
        // holds the guard while it asks, instead of locking again inside.
        let pane_id = {
            let state = lock(&self.state);
            let Some(surface_id) = ui::active_surface(&state) else {
                return;
            };
            state
                .surface(&surface_id)
                .map(|surface| surface.pane_id.clone())
        };
        if let Some(pane_id) = pane_id {
            self.new_tab_in(&pane_id);
        }
    }

    /// Add a tab to one pane: the strip that was double-clicked, or the focused
    /// pane for `⌘T`.
    fn new_tab_in(&mut self, pane_id: &str) {
        let params = serde_json::json!({
            "pane_id": pane_id,
            "focus": true,
        });
        if let Err(error) = self.dispatch("surface.create", params) {
            eprintln!("berth-gui: new tab: {error}");
        }
    }

    fn split(&mut self, direction: &str) {
        let Some(surface_id) = self.active_surface() else {
            return;
        };
        let params = serde_json::json!({
            "surface_id": surface_id,
            "direction": direction,
            "focus": true,
        });
        if let Err(error) = self.dispatch("surface.split", params) {
            eprintln!("berth-gui: split {direction}: {error}");
        }
    }

    fn cycle_tab(&mut self, delta: i32) {
        let Some(surface_id) = self.active_surface() else {
            return;
        };
        let direction = cycle_direction(delta);
        let params = serde_json::json!({
            "surface_id": surface_id,
            "direction": direction,
        });
        if let Err(error) = self.dispatch("surface.cycle", params) {
            eprintln!("berth-gui: cycle tab: {error}");
        }
    }

    fn cycle_pane(&mut self, delta: i32) {
        let state = lock(&self.state);
        let Some(workspace_id) = ui::active_workspace(&state) else {
            return;
        };
        let Some(workspace) = state.workspace(&workspace_id) else {
            return;
        };
        let leaves: Vec<String> = workspace
            .root
            .leaves()
            .iter()
            .map(|id| id.to_string())
            .collect();
        let current = state
            .selected_surface
            .as_deref()
            .and_then(|surface_id| state.surface(surface_id))
            .map(|surface| surface.pane_id.clone());
        drop(state);
        if leaves.len() < 2 {
            return;
        }
        let index = current
            .and_then(|pane_id| leaves.iter().position(|leaf| *leaf == pane_id))
            .unwrap_or(0) as i32;
        let next = (index + delta).rem_euclid(leaves.len() as i32) as usize;
        let target_pane = leaves[next].clone();
        let surface = lock(&self.state)
            .panes
            .get(&target_pane)
            .and_then(|pane| pane.active_surface().map(str::to_owned));
        if let Some(surface_id) = surface {
            self.activate(&surface_id);
        }
    }

    /// Create a group and put the selected workspace in it.
    fn new_group(&mut self) {
        let name = format!("Group {}", lock(&self.state).groups.len() + 1);
        match self.dispatch("group.create", serde_json::json!({"name": name})) {
            Ok(result) => {
                let id = result["group"]["id"].as_str().map(str::to_string);
                if let (Some(id), Some(workspace)) = (
                    id,
                    self.active_surface().and_then(|surface| {
                        lock(&self.state)
                            .surface(&surface)
                            .map(|surface| surface.workspace_id.clone())
                    }),
                ) && let Err(error) = self.dispatch(
                    "workspace.update",
                    serde_json::json!({"workspace_id": workspace, "group_id": id}),
                ) {
                    eprintln!("berth-gui: workspace group: {error}");
                }
            }
            Err(error) => eprintln!("berth-gui: group.create: {error}"),
        }
    }

    fn new_workspace(&mut self) {
        if self.last_click.as_ref().is_some_and(|click| {
            click.target == ClickTarget::SidebarEmpty
                && click.at.elapsed() < Duration::from_millis(400)
        }) {
            self.last_click = None;
            if let Err(error) = self.dispatch("workspace.create", serde_json::json!({})) {
                eprintln!("berth-gui: workspace.create: {error}");
            }
        }
    }

    fn select_workspace(&mut self, workspace_id: &str) {
        let params = serde_json::json!({"workspace_id": workspace_id});
        if let Err(error) = self.dispatch("workspace.select", params) {
            eprintln!("berth-gui: workspace.select: {error}");
            return;
        }
        if let Some(surface_id) = self.active_surface() {
            let finished: Vec<String> = {
                let state = lock(&self.state);
                state
                    .agents
                    .values()
                    .filter(|agent| {
                        agent.surface_id == surface_id
                            && agent.state == berth_core::AgentState::Done
                    })
                    .map(|agent| agent.id.clone())
                    .collect()
            };
            for agent_id in finished {
                let _ = self.dispatch(
                    "agent.update",
                    serde_json::json!({
                        "agent_id": agent_id,
                        "state": "idle",
                        "detail": "looked at",
                    }),
                );
            }
        }
    }

    fn select_workspace_index(&mut self, index: usize) {
        let id = {
            let scope = self.current_core_window();
            let state = lock(&self.state);
            // The same list the sidebar numbers: this window's workspaces in
            // the core's order.
            ui::numbered_workspaces(&state, scope.as_deref())
                .get(index.saturating_sub(1))
                .cloned()
        };
        if let Some(id) = id {
            self.select_workspace(&id);
        }
    }

    fn jump_attention(&mut self) {
        let target = {
            let state = lock(&self.state);
            let mut candidates: Vec<_> = state
                .agents
                .values()
                .filter(|agent| {
                    agent.attention.is_unread() || agent.attention == berth_core::Attention::Info
                })
                .filter(|agent| {
                    state.selected_surface.as_deref() != Some(agent.surface_id.as_str())
                })
                .collect();
            candidates.sort_by_key(|agent| std::cmp::Reverse(agent.since_ms));
            candidates
                .first()
                .map(|agent| (agent.id.clone(), agent.surface_id.clone()))
        };
        let Some((agent_id, surface_id)) = target else {
            return;
        };
        self.select_workspace(&{
            let state = lock(&self.state);
            state
                .surface(&surface_id)
                .map(|surface| surface.workspace_id.clone())
                .unwrap_or_default()
        });
        self.activate(&surface_id);
        let params = serde_json::json!({"agent_id": agent_id});
        if let Err(error) = self.dispatch("agent.ack", params) {
            eprintln!("berth-gui: agent.ack: {error}");
        }
    }

    /// A banner was clicked: raise its window and select what raised it.
    fn activate_notification(&mut self, route: Route) {
        self.raise_window_for(route.workspace_id.as_deref());
        if let Some(workspace_id) = route.workspace_id.as_deref() {
            self.select_workspace(workspace_id);
        }
        if let Some(surface_id) = route.surface_id.as_deref() {
            self.activate(surface_id);
        }
        if !route.notification_id.is_empty() {
            let params = serde_json::json!({"notification_id": route.notification_id});
            if let Err(error) = self.dispatch("notification.ack", params) {
                eprintln!("berth-gui: notification.ack: {error}");
            }
        }
        if let Some(agent_id) = route.agent_id.as_deref() {
            let params = serde_json::json!({"agent_id": agent_id});
            if let Err(error) = self.dispatch("agent.ack", params) {
                eprintln!("berth-gui: agent.ack: {error}");
            }
        }
        self.request_redraw();
    }

    /// Bring forward the window that owns `workspace_id`. A banner is app-wide,
    /// so the click has to find its window before selecting anything.
    fn raise_window_for(&mut self, workspace_id: Option<&str>) {
        let core_id = workspace_id.and_then(|workspace_id| {
            let state = lock(&self.state);
            state
                .workspaces
                .iter()
                .find(|workspace| workspace.id == workspace_id)
                .and_then(|workspace| workspace.window_id.clone())
        });
        let native = core_id.and_then(|core_id| {
            self.core_of
                .iter()
                .find(|(_, core)| core.as_str() == core_id)
                .map(|(native, _)| *native)
        });
        if let Some(native) = native {
            self.switch_window(native);
        }
        if let Some(window) = &self.window {
            window.set_visible(true);
            window.focus_window();
        }
    }

    /// The surface with a selection to copy: the focused one when it has one,
    /// else the last surface that held a selection.
    fn selection_surface(&self) -> Option<String> {
        if let Some(id) = self.active_surface()
            && self.selection.contains_key(&id)
        {
            return Some(id);
        }
        self.last_selection
            .as_ref()
            .filter(|id| self.selection.contains_key(*id))
            .cloned()
    }

    fn copy_selection(&mut self) {
        let Some(surface_id) = self.selection_surface() else {
            return;
        };
        self.copy_surface_selection(&surface_id);
    }

    /// Copy `surface_id`'s selection and remember it. The context menu copies
    /// the pane it was opened on, which is not necessarily the focused one.
    fn copy_surface_selection(&mut self, surface_id: &str) {
        // Read the selection once: two reads could straddle output arriving on
        // the PTY thread and record different text from what was copied.
        let Some(text) = self.selection_text(surface_id) else {
            return;
        };
        if self.copy_text(&text) {
            self.paste_history.record(&text);
        }
    }

    /// Copy without recording. Copy-on-select runs on every drag, so letting it
    /// fill the history would push the user's real copies out of the ring.
    fn copy_surface_selection_quiet(&mut self, surface_id: &str) {
        let Some(text) = self.selection_text(surface_id) else {
            return;
        };
        self.copy_text(&text);
    }

    /// Put `text` on the clipboard. Returns whether it landed, so only a copy
    /// that actually happened is remembered.
    fn copy_text(&mut self, text: &str) -> bool {
        match self.clipboard.as_mut() {
            Some(clipboard) => match clipboard.set_text(text) {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("berth-gui: clipboard: {error}");
                    false
                }
            },
            None => false,
        }
    }

    /// The selected text of `surface_id`, trimmed, or `None` when there is no
    /// selection or it is only whitespace.
    fn selection_text(&self, surface_id: &str) -> Option<String> {
        let selection = self.selection.get(surface_id).copied()?;
        let (start, end) = selection.span();
        let text = self
            .host
            .contents_between(surface_id, start.row, start.col, end.row, end.col)
            .ok()?;
        let text = text
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n");
        (!text.is_empty()).then_some(text)
    }

    /// Copy the finished selection without a chord, like a terminal with
    /// copy-on-select. A single cell (a plain click) never replaces the
    /// clipboard.
    fn copy_on_select(&mut self) {
        if !self.config.copy_on_select {
            return;
        }
        let Some(surface_id) = self.selection_surface() else {
            return;
        };
        let Some(selection) = self.selection.get(&surface_id) else {
            return;
        };
        let (start, end) = selection.span();
        if start == end {
            return;
        }
        self.copy_surface_selection_quiet(&surface_id);
    }

    fn paste(&mut self) {
        if self.active_surface().is_none() {
            return;
        }
        let Some(clipboard) = self.clipboard.as_mut() else {
            eprintln!("berth-gui: paste: no clipboard available");
            return;
        };
        let text = match clipboard.get_text() {
            Ok(text) => text,
            Err(error) => {
                eprintln!("berth-gui: paste: {error}");
                return;
            }
        };
        if text.is_empty() {
            return;
        }
        if text.lines().count() > 1 {
            self.overlay = Some(Overlay::Confirm { text });
            return;
        }
        self.paste_history.record(&text);
        self.send_paste(&text);
    }

    /// Send pasted text to the active surface, wrapped when the program asked
    /// for bracketed paste.
    fn send_paste(&mut self, text: &str) {
        for surface_id in &self.input_targets() {
            let bracketed = self
                .host
                .screen_view(surface_id)
                .map(|view| view.bracketed_paste)
                .unwrap_or(false);
            let payload = if bracketed {
                format!("\x1b[200~{text}\x1b[201~")
            } else {
                text.to_string()
            };
            if let Err(error) = self.host.send_text(surface_id, &payload) {
                eprintln!("berth-gui: paste: {error}");
            }
            self.reset_scroll(surface_id);
        }
    }

    fn reset_scroll(&mut self, surface_id: &str) {
        let offset = self.scroll.remove(surface_id).unwrap_or(0);
        if offset > 0 {
            let _ = self.host.reset_scrollback(surface_id);
            if let Some(selection) = self.selection.get_mut(surface_id) {
                selection.shift(-(offset as i32), u16::MAX);
            }
        }
    }

    fn scroll_view(&mut self, lines: usize) {
        let Some(surface_id) = self.active_surface() else {
            return;
        };
        let current = self.scroll.get(&surface_id).copied().unwrap_or(0);
        let target = current.saturating_add(lines);
        match self.host.set_scrollback(&surface_id, target) {
            Ok(applied) => {
                let shift = applied as i32 - current as i32;
                self.scroll.insert(surface_id.clone(), applied);
                if let Some(selection) = self.selection.get_mut(&surface_id) {
                    selection.shift(shift, u16::MAX);
                }
            }
            Err(error) => eprintln!("berth-gui: scroll: {error}"),
        }
    }

    fn run_command(&mut self, command: Command) {
        match command {
            Command::SplitRight => self.split("right"),
            Command::SplitDown => self.split("down"),
            Command::NewTab => self.new_tab(),
            Command::CloseTab => {
                if let Some(surface_id) = self.active_surface() {
                    self.close_surface(&surface_id);
                }
            }
            Command::NextTab => self.cycle_tab(1),
            Command::PreviousTab => self.cycle_tab(-1),
            Command::NextPane => self.cycle_pane(1),
            Command::PreviousPane => self.cycle_pane(-1),
            Command::FocusLeft => self.focus_direction('l'),
            Command::FocusRight => self.focus_direction('r'),
            Command::FocusUp => self.focus_direction('u'),
            Command::FocusDown => self.focus_direction('d'),
            Command::NewWorkspace => {
                if let Err(error) = self.dispatch("workspace.create", serde_json::json!({})) {
                    eprintln!("berth-gui: workspace.create: {error}");
                }
            }
            Command::CloseWorkspace => {
                let workspace = {
                    let state = lock(&self.state);
                    ui::active_workspace(&state)
                };
                if let Some(workspace) = workspace
                    && let Err(error) = self.dispatch(
                        "workspace.close",
                        serde_json::json!({"workspace_id": workspace}),
                    )
                {
                    eprintln!("berth-gui: workspace.close: {error}");
                }
            }
            Command::NewWindow => self.new_window(),
            Command::CloseWindow => {
                if self.window_count() <= 1 {
                    self.quit = true;
                } else if let Some(core_id) = self.current_core_window()
                    && let Err(error) =
                        self.dispatch("window.close", serde_json::json!({"window_id": core_id}))
                {
                    eprintln!("berth-gui: window.close: {error}");
                }
            }
            Command::NextWindow => self.next_window(),
            Command::Minimize => {
                if let Some(window) = &self.window {
                    window.set_minimized(true);
                }
            }
            Command::ToggleFullscreen => {
                if let Some(window) = &self.window {
                    let next = if window.fullscreen().is_some() {
                        None
                    } else {
                        Some(winit::window::Fullscreen::Borderless(None))
                    };
                    window.set_fullscreen(next);
                }
            }
            Command::OpenDocs => {
                let _ = links::open("https://github.com/gabriel-rivero/berth2/tree/main/docs");
            }
            Command::OpenIssues => {
                let _ = links::open("https://github.com/gabriel-rivero/berth2/issues");
            }
            Command::TogglePaneZoom => self.toggle_pane_zoom(),
            Command::ToggleBroadcast => self.toggle_broadcast(),
            Command::DuplicateTab => self.surface_action("surface.duplicate"),
            Command::RestartTab => self.surface_action("surface.restart"),
            Command::SidebarFilter => {
                self.sidebar_filter_active = true;
                self.sidebar_filter.clear();
                self.request_redraw();
            }
            Command::ToggleSidebar => {
                // Never hide to 0px: collapse to the icon rail instead, and
                // expand back to the last width.
                self.sidebar_visible = true;
                self.sidebar_collapsed = !self.sidebar_collapsed;
                self.sized.clear();
            }
            Command::Workspace(index) => self.select_workspace_index(index),
            Command::JumpAttention => self.jump_attention(),
            // Menu key equivalents bypass the overlay branch in `key`, so a
            // modal panel must not paste into the terminal behind it.
            Command::Copy => {
                if self.overlay.is_none() && !self.sidebar_filter_active {
                    self.copy_selection();
                }
            }
            Command::Paste => {
                if self.overlay.is_none() && !self.sidebar_filter_active {
                    self.paste();
                }
            }
            Command::ScrollUp(lines) => self.scroll_view(lines),
            Command::ScrollDown(lines) => {
                let Some(surface_id) = self.active_surface() else {
                    return;
                };
                let current = self.scroll.get(&surface_id).copied().unwrap_or(0);
                let target = current.saturating_sub(lines);
                match self.host.set_scrollback(&surface_id, target) {
                    Ok(applied) => {
                        let shift = applied as i32 - current as i32;
                        self.scroll.insert(surface_id.clone(), applied);
                        if let Some(selection) = self.selection.get_mut(&surface_id) {
                            selection.shift(shift, u16::MAX);
                        }
                    }
                    Err(error) => eprintln!("berth-gui: scroll: {error}"),
                }
            }
            Command::ScrollTop => self.scroll_view(usize::MAX / 2),
            Command::ScrollBottom => {
                if let Some(surface_id) = self.active_surface() {
                    self.reset_scroll(&surface_id);
                }
            }
            Command::Palette => {
                // One read per open, not per repaint: a hand edit to
                // layouts.json shows up the next time the palette is opened.
                self.reload_layouts();
                let entries = self.palette_entries("");
                self.overlay = Some(Overlay::Palette {
                    query: String::new(),
                    selected: 0,
                    entries,
                })
            }
            Command::ShowAttention => self.overlay = Some(Overlay::Attention { selected: 0 }),
            Command::ShowInbox => self.overlay = Some(Overlay::Inbox { selected: 0 }),
            Command::Settings => {
                self.overlay = Some(Overlay::Settings {
                    selected: 0,
                    recording: None,
                });
            }
            Command::Search => self.open_search(),
            Command::JumpPrompt(direction) => self.jump_prompt(direction),
            Command::CopyMode => self.toggle_copy_mode(),
            Command::PasteHistory => self.open_paste_history(),
            Command::QuickTerminal => self.show_quick_terminal(),
            Command::ZoomIn => self.zoom_font(1.0),
            Command::ZoomOut => self.zoom_font(-1.0),
            Command::ZoomReset => self.reset_zoom(),
        }
        self.request_redraw();
    }

    // ---- window and pane actions ---------------------------------------

    fn new_window(&mut self) {
        if let Err(error) = self.dispatch("window.create", serde_json::json!({})) {
            eprintln!("berth-gui: window.create: {error}");
        }
        self.request_redraw();
    }

    fn next_window(&mut self) {
        let (windows, current) = {
            let state = lock(&self.state);
            (state.windows.clone(), state.selected_window.clone())
        };
        if windows.len() < 2 {
            return;
        }
        let index = windows
            .iter()
            .position(|w| Some(&w.id) == current.as_ref())
            .unwrap_or(0);
        let next = windows[(index + 1) % windows.len()].id.clone();
        let _ = self.dispatch("window.select", serde_json::json!({"window_id": next}));
    }

    fn toggle_pane_zoom(&mut self) {
        let Some(surface_id) = self.active_surface() else {
            return;
        };
        let pane_id = lock(&self.state)
            .surface(&surface_id)
            .map(|surface| surface.pane_id.clone());
        let Some(pane_id) = pane_id else {
            return;
        };
        if let Err(error) = self.dispatch("pane.zoom", serde_json::json!({"pane_id": pane_id})) {
            eprintln!("berth-gui: pane.zoom: {error}");
        }
        self.sized.clear();
        self.request_redraw();
    }

    fn toggle_broadcast(&mut self) {
        let Some(window_id) = self.current_core_window() else {
            return;
        };
        let current = self
            .current_core_window()
            .and_then(|id| lock(&self.state).window(&id).map(|w| w.broadcast))
            .unwrap_or(false);
        if let Err(error) = self.dispatch(
            "window.update",
            serde_json::json!({"window_id": window_id, "broadcast": !current}),
        ) {
            eprintln!("berth-gui: window.update: {error}");
        }
        self.request_redraw();
    }

    fn surface_action(&mut self, method: &str) {
        let Some(surface_id) = self.active_surface() else {
            return;
        };
        if let Err(error) = self.dispatch(method, serde_json::json!({"surface_id": surface_id})) {
            eprintln!("berth-gui: {method}: {error}");
        }
    }

    fn context_action(&mut self, index: usize, surface_id: Option<&str>, pane_id: Option<&str>) {
        match index {
            0 => {
                let Some(surface_id) = surface_id else {
                    return;
                };
                self.copy_surface_selection(surface_id);
            }
            1 => {
                // Paste belongs to the pane the menu was opened on, so focus
                // moves there first rather than to whichever pane was active.
                let Some(surface_id) = surface_id else {
                    return;
                };
                self.activate(surface_id);
                self.paste();
            }
            2 => {
                let params = pane_id
                    .map(|pane_id| serde_json::json!({"pane_id": pane_id}))
                    .unwrap_or_else(|| serde_json::json!({}));
                let _ = self.dispatch("surface.create", params);
            }
            3..=5 => {
                let Some(surface_id) = surface_id else {
                    return;
                };
                let method = match index {
                    3 => "surface.duplicate",
                    4 => "surface.restart",
                    _ => "surface.close",
                };
                let _ = self.dispatch(method, serde_json::json!({"surface_id": surface_id}));
            }
            6 | 7 => {
                let Some(surface_id) = surface_id else {
                    return;
                };
                let direction = if index == 6 { "right" } else { "down" };
                let _ = self.dispatch(
                    "surface.split",
                    serde_json::json!({"surface_id": surface_id, "direction": direction}),
                );
            }
            8 => self.toggle_pane_zoom(),
            9 => self.toggle_broadcast(),
            10 => {
                let Some(surface_id) = surface_id else {
                    return;
                };
                let (windows, current) = {
                    let state = lock(&self.state);
                    (state.windows.clone(), state.selected_window.clone())
                };
                if windows.len() < 2 {
                    return;
                }
                let index = windows
                    .iter()
                    .position(|window| Some(&window.id) == current.as_ref())
                    .unwrap_or(0);
                let target = windows[(index + 1) % windows.len()].id.clone();
                let _ = self.dispatch(
                    "surface.move",
                    serde_json::json!({"surface_id": surface_id, "window_id": target}),
                );
            }
            _ => {}
        }
        self.request_redraw();
    }

    /// Surfaces that receive typed input. Broadcast returns the active tab of
    /// every pane in the visible workspace.
    fn input_targets(&self) -> Vec<String> {
        let state = lock(&self.state);
        let broadcast = self
            .current_core_window()
            .and_then(|id| state.window(&id).map(|window| window.broadcast))
            .unwrap_or(false);
        if !broadcast {
            return ui::active_surface(&state).into_iter().collect();
        }
        let Some(workspace_id) = ui::active_workspace(&state) else {
            return Vec::new();
        };
        let Some(workspace) = state.workspace(&workspace_id) else {
            return Vec::new();
        };
        workspace
            .root
            .leaves()
            .iter()
            .filter_map(|pane_id| {
                state
                    .panes
                    .get(*pane_id)
                    .and_then(|pane| pane.active_surface())
                    .map(str::to_string)
            })
            .collect()
    }

    /// Arrow-key spatial focus over the visible pane rectangles.
    fn focus_direction(&mut self, direction: char) {
        let Some(current) = self.active_surface() else {
            return;
        };
        let nav = self.nav();
        let panes = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                nav.area,
                nav.cell.height,
                nav.tab_height,
                None,
                self.pane_options(),
            )
            .0
        };
        let Some(source) = panes
            .iter()
            .find(|pane| pane.surface.as_deref() == Some(current.as_str()))
        else {
            return;
        };
        let center = |rect: Rect| {
            (
                rect.x as f64 + rect.w as f64 / 2.0,
                rect.y as f64 + rect.h as f64 / 2.0,
            )
        };
        let (sx, sy) = center(source.rect);
        let mut best: Option<(f64, &PaneView)> = None;
        for pane in &panes {
            if pane.surface.as_deref() == Some(current.as_str()) {
                continue;
            }
            let (px, py) = center(pane.rect);
            let (dx, dy) = (px - sx, py - sy);
            let (forward, lateral) = match direction {
                'l' if dx < -1.0 => (-dx, dy.abs()),
                'r' if dx > 1.0 => (dx, dy.abs()),
                'u' if dy < -1.0 => (-dy, dx.abs()),
                'd' if dy > 1.0 => (dy, dx.abs()),
                _ => continue,
            };
            let score = forward + lateral * 0.5;
            if best.is_none_or(|(best_score, _)| score < best_score) {
                best = Some((score, pane));
            }
        }
        if let Some((_, pane)) = best
            && let Some(surface) = &pane.surface
        {
            self.activate(&surface.clone());
        }
    }

    /// Open native windows for new core windows and drop closed ones.
    fn sync_windows(&mut self, event_loop: &ActiveEventLoop) {
        let windows = lock(&self.state).windows.clone();
        let live: std::collections::HashSet<String> =
            windows.iter().map(|window| window.id.clone()).collect();
        let stale: Vec<WindowId> = self
            .core_of
            .iter()
            .filter(|(_, core)| !live.contains(*core))
            .map(|(native, _)| *native)
            .collect();
        for native in stale {
            self.core_of.remove(&native);
            if self.current_window_id() == Some(native) {
                self.window = None;
                self.context = None;
                self.surface = None;
                self.a11y = None;
                self.overlay = None;
                self.drag = Drag::None;
                if let Some(next) = self.stash.keys().next().copied() {
                    self.load_window(next);
                }
            } else {
                self.stash.remove(&native);
            }
        }
        let known: std::collections::HashSet<String> = self.core_of.values().cloned().collect();
        for core in &windows {
            if known.contains(&core.id) {
                continue;
            }
            let previous = self.current_window_id();
            if previous.is_some() {
                self.stash_active();
            }
            match self.open_window(event_loop, core) {
                Ok(()) => {
                    let opened = self.current_window_id();
                    if core.kind == berth_core::model::WindowKind::Quick {
                        // The dropdown is the window the user asked for: show it
                        // and keep it active. Stashing it like an ordinary new
                        // window would leave it invisible and hand the active
                        // slot back to the window underneath.
                        if let Some(window) = self.window.clone() {
                            self.place_quick(&window);
                            window.set_visible(true);
                            window.focus_window();
                        }
                        self.quick_pending = None;
                    } else {
                        self.stash_active();
                        if let Some(id) = previous.or(opened) {
                            self.load_window(id);
                        }
                    }
                }
                Err(error) => {
                    eprintln!("berth-gui: window: {error}");
                    if let Some(id) = previous {
                        self.load_window(id);
                    }
                }
            }
        }
        // A dropdown the hotkey just created only has a native window now.
        if let Some(core_id) = self.quick_pending.clone()
            && let Some(native) = self
                .core_of
                .iter()
                .find(|(_, core)| **core == core_id)
                .map(|(native, _)| *native)
        {
            self.quick_pending = None;
            self.reveal_window(native);
            self.request_redraw();
        }
    }

    // ---- panels ------------------------------------------------------

    /// One palette row: an action, a configured launch, or a saved layout.
    /// The palette is heterogeneous because the things a user wants to run
    /// from it are not all bound to a chord.
    fn palette_entries(&self, query: &str) -> Vec<PaletteEntry> {
        let mut entries: Vec<PaletteEntry> = config::Action::ALL
            .iter()
            .copied()
            .filter(|action| panel::fuzzy_match(query, action.label()))
            .map(PaletteEntry::Action)
            .collect();
        // Launches come after the actions, so the palette's first rows stay the
        // app commands people reach for. Each row is matched against the label
        // it shows, so typing what the palette prints finds it. The core ranks
        // them by what was opened last, which is the order `berth profiles`
        // prints too.
        let (profiles, commands) = {
            let state = lock(&self.state);
            let names = |launches: &[berth_core::launch::Launch]| {
                state
                    .recent_launches
                    .rank(launches)
                    .into_iter()
                    .map(|launch| launch.name.clone())
                    .collect::<Vec<_>>()
            };
            (
                names(&state.launches.profiles),
                names(&state.launches.commands),
            )
        };
        for name in profiles {
            for workspace in [false, true] {
                let entry = PaletteEntry::Launch {
                    name: name.clone(),
                    workspace,
                };
                if panel::fuzzy_match(query, &entry.label()) {
                    entries.push(entry);
                }
            }
        }
        for name in commands {
            let entry = PaletteEntry::Command(name);
            if panel::fuzzy_match(query, &entry.label()) {
                entries.push(entry);
            }
        }
        for name in self.saved_layouts() {
            let entry = PaletteEntry::Layout(name);
            if panel::fuzzy_match(query, &entry.label()) {
                entries.push(entry);
            }
        }
        // Saving the current tree is a palette action like any other; the
        // workspace name is the natural default, and an existing layout of
        // that name is replaced.
        if let Some(name) = self.current_workspace_name() {
            let entry = PaletteEntry::SaveLayout(name);
            if panel::fuzzy_match(query, &entry.label()) {
                entries.push(entry);
            }
        }
        // Then the things that live in this session: switching to a workspace,
        // a tab or a group is a command the palette should index, not only a
        // mouse target in the sidebar.
        for entry in self.session_entries() {
            if panel::fuzzy_match(query, &entry.label()) {
                entries.push(entry);
            }
        }
        // With no query, put what was picked last first: an empty palette is
        // the one people open to repeat the last thing they did.
        // Sorting only on an empty query means the list visibly reorders when
        // the last character is deleted; that is intended, since an empty
        // palette is the "do the last thing again" affordance.
        if query.is_empty() && !self.recent.is_empty() {
            // `sort_by_cached_key` computes each key once rather than once per
            // comparison, and `recent_key` allocates a String.
            entries.sort_by_cached_key(|entry| {
                self.recent
                    .iter()
                    .position(|key| key == &entry.recent_key())
                    .unwrap_or(usize::MAX)
            });
        }
        // A very large session should not make the palette unbounded.
        entries.truncate(MAX_PALETTE_ROWS);
        entries
    }

    /// Remember a palette pick so it sorts first next time.
    fn record_pick(&mut self, entry: &PaletteEntry) {
        // A destructive action is never promoted to row 0: the palette
        // preselects it, so a repeat would be one Enter away.
        if !entry.repeat_safe() {
            return;
        }
        let key = entry.recent_key();
        self.recent.retain(|existing| existing != &key);
        self.recent.insert(0, key);
        // A dozen is enough to make the top of the list useful without turning
        // it into a history.
        self.recent.truncate(12);
    }

    /// Palette rows for the current session, scoped to this window: the
    /// workspaces assigned to it, the tabs of the one it is showing, and the
    /// groups it uses. A row for another window's workspace would switch
    /// content the user cannot see from here.
    fn session_entries(&self) -> Vec<PaletteEntry> {
        let window_id = self.current_core_window();
        let state = lock(&self.state);
        let scope = window_id.as_deref();
        let mut entries = Vec::new();
        for workspace in &state.workspaces {
            if !ui::in_window(workspace, scope) {
                continue;
            }
            entries.push(PaletteEntry::Workspace {
                id: workspace.id.clone(),
                name: workspace.name.clone(),
            });
        }
        if let Some(workspace_id) = ui::active_workspace_in(&state, scope)
            && let Some(workspace) = state.workspace(&workspace_id)
        {
            // A workspace with three untitled shells would otherwise give three
            // identical `Tab shell` rows, so each names its pane.
            let leaves = workspace.root.leaves();
            for (pane_index, pane_id) in leaves.iter().enumerate() {
                let Some(pane) = state.panes.get(*pane_id) else {
                    continue;
                };
                for (index, surface_id) in pane.surfaces.iter().enumerate() {
                    let Some(surface) = state.surface(surface_id) else {
                        continue;
                    };
                    entries.push(PaletteEntry::Tab {
                        surface_id: surface_id.clone(),
                        label: ui::tab_title(surface, index),
                        pane: pane_index + 1,
                    });
                }
            }
        }
        // A group is only reachable from a window that has a workspace in it.
        for group in &state.groups {
            let used = state.workspaces.iter().any(|workspace| {
                ui::in_window(workspace, scope)
                    && workspace.group_id.as_deref() == Some(group.id.as_str())
            });
            if !used {
                continue;
            }
            entries.push(PaletteEntry::Group {
                id: group.id.clone(),
                name: group.name.clone(),
                collapsed: group.collapsed,
            });
        }
        entries
    }

    /// The visible workspace's name, or `None` when nothing is open.
    fn current_workspace_name(&self) -> Option<String> {
        let state = lock(&self.state);
        let id = ui::active_workspace(&state)?;
        state.workspace(&id).map(|workspace| workspace.name.clone())
    }

    /// Layout names the core knows about. The palette reloads the file when it
    /// opens, so the list is not a per-frame disk read.
    fn saved_layouts(&self) -> Vec<String> {
        lock(&self.state).layouts.keys().cloned().collect()
    }

    fn palette_rows_for(&self, entries: &[PaletteEntry]) -> Vec<panel::PanelRow> {
        entries
            .iter()
            .map(|entry| entry.row(&self.config.shortcuts))
            .collect()
    }

    /// Unacknowledged notifications, newest first, with the workspace they came
    /// from so the panel can jump there.
    /// Acknowledge every unacknowledged notification, leaving the list open so
    /// the user can see it empty.
    fn ack_all_notifications(&mut self) {
        let ids: Vec<String> = lock(&self.state)
            .notifications
            .iter()
            .filter(|notification| !notification.acked)
            .map(|notification| notification.id.clone())
            .collect();
        for id in ids {
            let params = serde_json::json!({"notification_id": id});
            if let Err(error) = self.dispatch("notification.ack", params) {
                log::line(&format!("notification.ack: {error}"));
            }
        }
        self.request_redraw();
    }

    fn attention_entries(&self) -> Vec<AttentionEntry> {
        let state = lock(&self.state);
        let mut rows: Vec<GroupedAttentionRow> = state
            .notifications
            .iter()
            .rev()
            .filter(|notification| !notification.acked)
            .filter(|notification| self.attention_filter.matches(notification.level))
            .map(|notification| {
                let workspace = notification
                    .workspace_id
                    .as_deref()
                    .and_then(|id| state.workspace(id))
                    .map(|workspace| workspace.name.clone());
                let mut detail = workspace.clone().unwrap_or_default();
                if !notification.body.is_empty() {
                    if !detail.is_empty() {
                        detail.push_str("  ");
                    }
                    detail.push_str(&notification.body);
                }
                let color = match notification.level {
                    berth_core::model::NotifLevel::Error => Some(self.theme.attention_error),
                    berth_core::model::NotifLevel::NeedsInput => Some(self.theme.attention_input),
                    berth_core::model::NotifLevel::Info => None,
                };
                (
                    notification.id.clone(),
                    notification.workspace_id.clone(),
                    notification.surface_id.clone(),
                    panel::PanelRow {
                        label: notification.title.clone(),
                        detail,
                        color,
                    },
                    workspace,
                )
            })
            .collect();
        if !self.attention_grouped {
            return rows
                .into_iter()
                .map(|(id, workspace, surface, row, _)| (id, workspace, surface, row))
                .collect();
        }
        let order: Vec<String> = state.workspaces.iter().map(|w| w.name.clone()).collect();
        rows.sort_by_key(|(_, _, _, _, workspace)| {
            workspace
                .as_ref()
                .and_then(|name| order.iter().position(|item| item == name))
                .unwrap_or(usize::MAX)
        });
        let mut out = Vec::new();
        let mut current: Option<Option<String>> = None;
        for (id, workspace_id, surface_id, row, workspace) in rows {
            if current.as_ref() != Some(&workspace) {
                let label = workspace.clone().unwrap_or_else(|| "No workspace".into());
                out.push((
                    String::new(),
                    None,
                    None,
                    panel::PanelRow {
                        label,
                        detail: "workspace".into(),
                        color: Some(self.theme.accent),
                    },
                ));
                current = Some(workspace);
            }
            out.push((id, workspace_id, surface_id, row));
        }
        out
    }

    /// Move the attention selection to the next notification row, skipping
    /// group headers.
    fn attention_step(&self, current: usize, delta: i32) -> usize {
        let entries = self.attention_entries();
        if entries.is_empty() {
            return 0;
        }
        let selectable: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, (id, _, _, _))| !id.is_empty())
            .map(|(index, _)| index)
            .collect();
        if selectable.is_empty() {
            return 0;
        }
        let next = match selectable.iter().position(|index| *index == current) {
            Some(pos) => (pos as i32 + delta).rem_euclid(selectable.len() as i32) as usize,
            None if delta >= 0 => 0,
            None => selectable.len() - 1,
        };
        selectable[next]
    }

    /// The first row that is a notification rather than a workspace header.
    fn attention_first_selectable(&self) -> usize {
        self.attention_entries()
            .iter()
            .position(|(id, _, _, _)| !id.is_empty())
            .unwrap_or(0)
    }

    /// The window's inbox, newest first. Entries outlive the agent they
    /// describe, so a row still names what happened after a clear or a
    /// relaunch.
    fn inbox_entries(&self) -> Vec<(String, String, panel::PanelRow)> {
        let state = lock(&self.state);
        let window = self.current_core_window();
        let now = berth_core::time::now_ms();
        state
            .inbox
            .iter()
            .rev()
            .filter(|event| {
                window.as_deref().is_none_or(|id| {
                    state
                        .workspace(&event.workspace_id)
                        .is_some_and(|workspace| ui::in_window(workspace, Some(id)))
                })
            })
            .take(INBOX_PANEL_ROWS)
            .map(|event| {
                use berth_core::agent::AgentState;
                use berth_core::model::{AgentEventKind, NotifLevel};

                let kind = match event.kind {
                    AgentEventKind::Created => "started",
                    AgentEventKind::State => "state",
                    AgentEventKind::Attention => "acknowledged",
                    AgentEventKind::Notification => "notification",
                    AgentEventKind::Usage => "usage",
                    AgentEventKind::Report => "report",
                    AgentEventKind::Removed => "cleared",
                };
                let mut detail = age_label(event.ts_ms, now);
                if let Some(level) = event.level {
                    detail.push_str(match level {
                        NotifLevel::Info => " · info",
                        NotifLevel::NeedsInput => " · needs input",
                        NotifLevel::Error => " · error",
                    });
                }
                if let (Some(from), Some(to)) = (event.from, event.to) {
                    detail.push_str(&format!(" · {} → {}", from.as_str(), to.as_str()));
                }
                if let Some(tokens_in) = event.tokens_in {
                    detail.push_str(&format!(" · {tokens_in} in"));
                }
                if let Some(tokens_out) = event.tokens_out {
                    detail.push_str(&format!(" / {tokens_out} out"));
                }
                if let Some(cost) = event.cost_usd {
                    detail.push_str(&format!(" · ${cost:.2}"));
                }
                if !event.detail.is_empty() {
                    detail.push_str(" · ");
                    detail.push_str(&event.detail);
                }
                let color = match (event.level, event.to) {
                    (Some(NotifLevel::Error), _)
                    | (_, Some(AgentState::Errored | AgentState::Blocked)) => {
                        Some(self.theme.attention_error)
                    }
                    (Some(NotifLevel::NeedsInput), _) | (_, Some(AgentState::WaitingInput)) => {
                        Some(self.theme.attention_input)
                    }
                    _ => None,
                };
                (
                    event.workspace_id.clone(),
                    event.surface_id.clone(),
                    panel::PanelRow {
                        label: format!("{} · {kind}", event.agent_name),
                        detail,
                        color,
                    },
                )
            })
            .collect()
    }

    fn overlay_len(&self) -> usize {
        self.overlay
            .as_ref()
            .map_or(0, |overlay| self.overlay_rows_len(overlay))
    }

    /// Row count for one panel. `overlay_key` takes the overlay out of `self`,
    /// so it must measure the value it holds, not `self.overlay`.
    fn overlay_rows_len(&self, overlay: &Overlay) -> usize {
        match overlay {
            Overlay::Palette { entries, .. } => entries.len(),
            Overlay::Attention { .. } => self.attention_entries().len(),
            Overlay::Inbox { .. } => self.inbox_entries().len(),
            Overlay::Settings { recording, .. } => settings::rows(
                &self.config,
                *recording,
                self.hooks_notice.as_deref(),
                self.skills_notice.as_deref(),
            )
            .len(),
            Overlay::Confirm { text } => confirm_lines(text).len(),
            Overlay::Rename { .. } => 0,
            Overlay::Search { hits, .. } => hits.len(),
            Overlay::ClipboardRead { .. } => 2,
            Overlay::PasteHistory { .. } => self.paste_history.len(),
            Overlay::TabMenu { pane_id, .. } => lock(&self.state)
                .panes
                .get(pane_id)
                .map(|pane| pane.surfaces.len())
                .unwrap_or(0),
            Overlay::Context { .. } => Self::context_labels().len(),
            Overlay::Licenses { .. } => license_lines().len(),
            Overlay::Peek { surface_id } => self
                .host
                .read_text(surface_id, ReadScope::Screen, 1 << 20)
                .map(|read| read.text.lines().count().max(1))
                .unwrap_or(1),
        }
    }

    fn context_labels() -> [&'static str; 11] {
        [
            "Copy",
            "Paste",
            "New Tab",
            "Duplicate Tab",
            "Restart Tab",
            "Close Tab",
            "Split Right",
            "Split Down",
            "Zoom Pane",
            "Broadcast Input",
            "Move Tab to Next Window",
        ]
    }

    fn overlay_key(&mut self, event: &KeyEvent) {
        let Some(mut overlay) = self.overlay.take() else {
            return;
        };
        let current = overlay.selected();
        let mut next_selected: Option<usize> = None;
        let mut close = false;
        let mut activate = false;
        let mut rename_commit: Option<(RenameTarget, String)> = None;
        let mut clipboard_deny: Option<(String, String)> = None;
        let mut jump_to: Option<search::Hit> = None;
        let mut marks: Option<HashMap<String, Vec<search::Span>>> = None;
        match &mut overlay {
            Overlay::Palette { query, entries, .. } => match &event.logical_key {
                Key::Named(NamedKey::Escape) => close = true,
                Key::Named(NamedKey::Enter) => activate = true,
                Key::Named(NamedKey::ArrowDown) => {
                    next_selected = Some(panel::move_selection(current, 1, entries.len()));
                }
                Key::Named(NamedKey::ArrowUp) => {
                    next_selected = Some(panel::move_selection(current, -1, entries.len()));
                }
                Key::Named(NamedKey::Backspace) => {
                    query.pop();
                    *entries = self.palette_entries(query);
                    next_selected = Some(0);
                }
                Key::Character(text)
                    if !self.modifiers.control_key()
                        && !self.modifiers.super_key()
                        && !self.modifiers.alt_key() =>
                {
                    query.push_str(text);
                    *entries = self.palette_entries(query);
                    next_selected = Some(0);
                }
                _ => {}
            },
            Overlay::Attention { .. } => match &event.logical_key {
                Key::Named(NamedKey::Escape) => close = true,
                Key::Named(NamedKey::Enter) => activate = true,
                Key::Character(text)
                    if text.eq_ignore_ascii_case("a") && self.modifiers.control_key() =>
                {
                    self.ack_all_notifications();
                }
                Key::Character(text)
                    if text.eq_ignore_ascii_case("f")
                        && !self.modifiers.control_key()
                        && !self.modifiers.super_key()
                        && !self.modifiers.alt_key() =>
                {
                    self.attention_filter = self.attention_filter.next();
                    next_selected = Some(self.attention_first_selectable());
                }
                Key::Character(text)
                    if text.eq_ignore_ascii_case("g")
                        && !self.modifiers.control_key()
                        && !self.modifiers.super_key()
                        && !self.modifiers.alt_key() =>
                {
                    self.attention_grouped = !self.attention_grouped;
                    next_selected = Some(self.attention_first_selectable());
                }
                Key::Named(NamedKey::ArrowDown) => {
                    next_selected = Some(self.attention_step(current, 1));
                }
                Key::Named(NamedKey::ArrowUp) => {
                    next_selected = Some(self.attention_step(current, -1));
                }
                _ => {}
            },
            Overlay::Inbox { .. } => match &event.logical_key {
                Key::Named(NamedKey::Escape) => close = true,
                Key::Named(NamedKey::Enter) => activate = true,
                Key::Named(NamedKey::ArrowDown) => {
                    next_selected = Some(panel::move_selection(
                        current,
                        1,
                        self.inbox_entries().len(),
                    ));
                }
                Key::Named(NamedKey::ArrowUp) => {
                    next_selected = Some(panel::move_selection(
                        current,
                        -1,
                        self.inbox_entries().len(),
                    ));
                }
                _ => {}
            },
            Overlay::Peek { .. } => match &event.logical_key {
                Key::Named(NamedKey::Escape) => close = true,
                Key::Named(NamedKey::Enter) => activate = true,
                _ => {}
            },
            Overlay::Licenses { .. } => {
                let len = license_lines().len();
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => close = true,
                    Key::Named(NamedKey::ArrowDown) => {
                        next_selected = Some(panel::move_selection(current, 1, len));
                    }
                    Key::Named(NamedKey::ArrowUp) => {
                        next_selected = Some(panel::move_selection(current, -1, len));
                    }
                    _ => {}
                }
            }
            Overlay::Settings {
                selected,
                recording,
            } => {
                self.settings_key(event, &mut close, &mut activate, selected, recording);
            }
            Overlay::TabMenu { pane_id, selected } => {
                let len = lock(&self.state)
                    .panes
                    .get(pane_id)
                    .map(|pane| pane.surfaces.len())
                    .unwrap_or(0);
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => close = true,
                    Key::Named(NamedKey::Enter) => activate = true,
                    Key::Named(NamedKey::ArrowDown) => {
                        next_selected = Some(panel::move_selection(*selected, 1, len));
                    }
                    Key::Named(NamedKey::ArrowUp) => {
                        next_selected = Some(panel::move_selection(*selected, -1, len));
                    }
                    _ => {}
                }
            }
            Overlay::Context { selected, .. } => {
                let len = Self::context_labels().len();
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => close = true,
                    Key::Named(NamedKey::Enter) => activate = true,
                    Key::Named(NamedKey::ArrowDown) => {
                        next_selected = Some(panel::move_selection(*selected, 1, len));
                    }
                    Key::Named(NamedKey::ArrowUp) => {
                        next_selected = Some(panel::move_selection(*selected, -1, len));
                    }
                    _ => {}
                }
            }
            Overlay::Search {
                panes,
                query,
                options,
                compiled,
                hits,
                selected,
            } => {
                let mut changed = false;
                let mut jump = false;
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => {
                        self.search_marks = SearchMarks::default();
                        close = true;
                    }
                    Key::Named(NamedKey::Enter) => {
                        if !hits.is_empty() {
                            let delta = if self.modifiers.shift_key() { -1 } else { 1 };
                            let next =
                                (*selected as i32 + delta).rem_euclid(hits.len() as i32) as usize;
                            *selected = next;
                            jump = true;
                        }
                    }
                    Key::Named(NamedKey::ArrowDown) => {
                        if !hits.is_empty() {
                            *selected = (*selected + 1) % hits.len();
                            jump = true;
                        }
                    }
                    Key::Named(NamedKey::ArrowUp) => {
                        if !hits.is_empty() {
                            *selected = (*selected + hits.len() - 1) % hits.len();
                            jump = true;
                        }
                    }
                    Key::Named(NamedKey::Backspace) => {
                        query.pop();
                        changed = true;
                    }
                    // Cmd/Ctrl+R and Cmd/Ctrl+W toggle the two modes, so the
                    // panel needs no second row of controls.
                    Key::Character(text)
                        if (self.modifiers.super_key() || self.modifiers.control_key())
                            && !self.modifiers.shift_key() =>
                    {
                        match text.to_lowercase().as_str() {
                            "r" => {
                                options.regex = !options.regex;
                                changed = true;
                            }
                            "w" => {
                                options.whole_word = !options.whole_word;
                                changed = true;
                            }
                            _ => {}
                        }
                    }
                    Key::Character(text)
                        if !self.modifiers.control_key()
                            && !self.modifiers.super_key()
                            && !self.modifiers.alt_key() =>
                    {
                        query.push_str(text);
                        changed = true;
                    }
                    _ => {}
                }
                if changed {
                    let (fresh, fresh_hits) = Self::search_run(panes, query, *options);
                    *compiled = fresh;
                    *hits = fresh_hits;
                    *selected = 0;
                    jump = true;
                }
                if jump && let Some(hit) = hits.get(*selected) {
                    let hit = hit.clone();
                    // Group the hits per pane now, so dismissing the panel
                    // leaves them tinted without a second pass over the buffers.
                    marks = Some(Self::marks_from(hits));
                    jump_to = Some(hit);
                }
            }
            Overlay::Rename { target, value } => match &event.logical_key {
                Key::Named(NamedKey::Escape) => close = true,
                Key::Named(NamedKey::Enter) => {
                    rename_commit = Some((target.clone(), value.clone()));
                    close = true;
                }
                Key::Named(NamedKey::Backspace) => {
                    value.pop();
                }
                Key::Character(text)
                    if !self.modifiers.control_key()
                        && !self.modifiers.super_key()
                        && !self.modifiers.alt_key() =>
                {
                    value.push_str(text);
                }
                _ => {}
            },
            Overlay::Confirm { .. } => match &event.logical_key {
                Key::Named(NamedKey::Escape) => close = true,
                Key::Named(NamedKey::Enter) => activate = true,
                _ => close = true,
            },
            Overlay::ClipboardRead {
                surface_id,
                selection,
                ..
            } => match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    clipboard_deny = Some((surface_id.clone(), selection.clone()));
                    close = true;
                }
                Key::Named(NamedKey::Enter) => activate = true,
                Key::Named(NamedKey::ArrowUp) => next_selected = Some(0),
                Key::Named(NamedKey::ArrowDown) => next_selected = Some(1),
                _ => {}
            },
            Overlay::PasteHistory { .. } => {
                let len = self.paste_history.len();
                match &event.logical_key {
                    Key::Named(NamedKey::Escape) => close = true,
                    Key::Named(NamedKey::Enter) => activate = true,
                    Key::Named(NamedKey::ArrowDown) => {
                        next_selected = Some(panel::move_selection(current, 1, len));
                    }
                    Key::Named(NamedKey::ArrowUp) => {
                        next_selected = Some(panel::move_selection(current, -1, len));
                    }
                    _ => {}
                }
            }
        }
        if let Some((target, value)) = rename_commit {
            self.commit_rename(&target, &value);
        }
        if let Some((surface_id, selection)) = clipboard_deny {
            self.send_clipboard_response(&surface_id, &selection, None);
        }
        if let Some(hit) = jump_to {
            self.jump_to_match(&hit);
        }
        if let Some(by_surface) = marks {
            self.search_marks.by_surface = by_surface;
        }
        if let Some(index) = next_selected {
            overlay.select(index);
        }
        let clamped = panel::clamp_selection(overlay.selected(), self.overlay_rows_len(&overlay));
        overlay.select(clamped);
        if close {
            return;
        }
        self.overlay = Some(overlay);
        if activate {
            self.overlay_activate();
        } else {
            self.request_redraw();
        }
    }

    /// Settings keys: arrows adjust, Enter toggles or records a chord. Recording
    /// swallows the next key so a chord that is already a shortcut still works.
    fn settings_key(
        &mut self,
        event: &KeyEvent,
        close: &mut bool,
        activate: &mut bool,
        selected: &mut usize,
        recording: &mut Option<config::Action>,
    ) {
        let rows = settings::rows(
            &self.config,
            *recording,
            self.hooks_notice.as_deref(),
            self.skills_notice.as_deref(),
        );
        let len = rows.len();
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                if recording.is_some() {
                    *recording = None;
                } else {
                    *close = true;
                }
            }
            Key::Named(NamedKey::ArrowUp) => {
                *selected = panel::move_selection(*selected, -1, len);
            }
            Key::Named(NamedKey::ArrowDown) => {
                *selected = panel::move_selection(*selected, 1, len);
            }
            Key::Named(NamedKey::ArrowLeft) | Key::Named(NamedKey::ArrowRight) => {
                if recording.is_some() {
                    return;
                }
                let delta = if matches!(event.logical_key, Key::Named(NamedKey::ArrowLeft)) {
                    -1
                } else {
                    1
                };
                if let Some(row) = rows.get(*selected) {
                    let change = settings::adjust(&mut self.config, row.field, delta);
                    self.apply_setting(change);
                }
            }
            Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space) => {
                if let Some(row) = rows.get(*selected) {
                    match row.field {
                        settings::Field::Shortcut(action) => *recording = Some(action),
                        settings::Field::WallpaperChoose => self.pick_wallpaper(),
                        settings::Field::ReinstallHooks => self.reinstall_hooks(),
                        settings::Field::ReinstallSkills => self.reinstall_skills(),
                        settings::Field::Licenses => *activate = true,
                        field => {
                            let change = settings::toggle(&mut self.config, field);
                            self.apply_setting(change);
                        }
                    }
                }
            }
            Key::Named(NamedKey::Backspace) => {
                if let Some(row) = rows.get(*selected)
                    && let settings::Field::Shortcut(action) = row.field
                {
                    let change = settings::set_shortcut(&mut self.config, action, "");
                    self.apply_setting(change);
                    *recording = None;
                }
            }
            _ => {
                if let Some(action) = *recording
                    && let Some(chord) = keys::chord_for(&event.logical_key, self.modifiers)
                {
                    let change = settings::set_shortcut(&mut self.config, action, &chord);
                    self.apply_setting(change);
                    *recording = None;
                }
            }
        }
        let _ = activate;
    }

    /// Run the CLI shipped beside the window to refresh the agent hooks.
    fn reinstall_hooks(&mut self) {
        let (notice, program) = self.run_berth(&["hooks", "install", "all"]);
        log::line(&format!("hooks: {notice} ({})", program.display()));
        self.hooks_notice = Some(notice);
    }

    /// Teach every harness how to drive Berth, beside the lifecycle hooks.
    fn reinstall_skills(&mut self) {
        let (notice, program) = self.run_berth(&["skills", "install", "all"]);
        log::line(&format!("skills: {notice} ({})", program.display()));
        self.skills_notice = Some(notice);
    }

    /// The CLI lives beside the window; `berth` on PATH is the fallback.
    fn run_berth(&self, args: &[&str]) -> (String, PathBuf) {
        let sibling = std::env::current_exe()
            .ok()
            .and_then(|exe| {
                exe.parent()
                    .map(|dir| dir.join(if cfg!(windows) { "berth.exe" } else { "berth" }))
            })
            .filter(|path| path.is_file());
        let program = sibling.unwrap_or_else(|| "berth".into());
        let notice = match std::process::Command::new(&program).args(args).output() {
            Ok(output) if output.status.success() => "installed".to_string(),
            Ok(output) => format!("failed: {}", String::from_utf8_lossy(&output.stderr).trim()),
            Err(error) => format!("failed: {error}"),
        };
        (notice, program)
    }

    /// Zoom chords step the point size and keep the choice, like the settings
    /// row does.
    /// Zoom is a session offset from the configured size, so the reset chord
    /// and a relaunch both return to `fontSize` without writing the file.
    fn font_points(&self) -> f32 {
        self.config.font_size + self.font_zoom
    }

    fn zoom_font(&mut self, delta: f32) {
        let total =
            (self.font_points() + delta).clamp(config::MIN_FONT_SIZE, config::MAX_FONT_SIZE);
        let zoom = total - self.config.font_size;
        if (zoom - self.font_zoom).abs() < f32::EPSILON {
            return;
        }
        self.font_zoom = zoom;
        self.invalidate_fonts();
        self.request_redraw();
    }

    fn reset_zoom(&mut self) {
        if self.font_zoom == 0.0 {
            return;
        }
        self.font_zoom = 0.0;
        self.invalidate_fonts();
        self.request_redraw();
    }

    /// Drop the cached renderers so the next frame rebuilds them at the new
    /// metrics, and let each pane resize against the new cell.
    fn invalidate_fonts(&mut self) {
        self.font = None;
        self.chrome_font = None;
        // Drop pre-warmed renderers too, so a font or scale change is not
        // overwritten by the job spawned at startup.
        self.font_job = None;
        self.chrome_job = None;
        self.sized.clear();
    }

    fn apply_setting(&mut self, change: settings::Change) {
        if change == settings::Change::None {
            return;
        }
        if change == settings::Change::Font {
            self.font_zoom = 0.0;
            self.invalidate_fonts();
        }
        if change == settings::Change::UiFont {
            // Only the chrome font changed; the terminal grid and its zoom
            // stay put.
            self.chrome_font = None;
            self.chrome_job = None;
        }
        if change == settings::Change::Theme {
            self.theme = self.config.theme_with(self.system_light);
        }
        if change == settings::Change::Opacity
            && let Some(window) = &self.window
        {
            crate::window::set_opacity(window, self.config.opacity);
        }
        if change == settings::Change::Wallpaper {
            // The source changed, so the decoded pixels are stale. A failure
            // here (missing file, unsupported format) leaves the terminal plain
            // rather than leaving a picture that is no longer configured.
            self.wallpaper = self
                .config
                .wallpaper
                .source()
                .and_then(|source| wallpaper::Wallpaper::load(&source))
                .map(Arc::new);
            if self.wallpaper.is_none() && self.config.wallpaper.active() {
                log::line("wallpaper: could not read the configured image");
            }
        }
        if change == settings::Change::Shell {
            // Panes already running keep their program; the next one uses it.
            // An empty argv still means the platform default, which on Windows
            // resolves to PowerShell 7 when it is installed.
            self.host
                .set_default_shell(shells::effective(&self.config.shell));
        }
        // A rebind changes the chord drawn beside each native menu row.
        #[cfg(windows)]
        if change == settings::Change::View
            && let Some(window) = &self.window
        {
            win32::menu::install(window, &self.proxy, &self.config.shortcuts, &self.sessions);
        }
        if change == settings::Change::View {
            // The core decides whether to banner, and it reads its muted set
            // from here; re-apply after any view change so the Agent banners
            // row takes effect without a relaunch.
            let params = serde_json::json!({"providers": self.config.mute_providers});
            if let Err(error) = self.dispatch("agent.mute", params) {
                log::line(&format!("agent.mute: {error}"));
            }
        }
        if let Err(error) = settings::save(&self.config) {
            log::line(&format!("settings save failed: {error}"));
            eprintln!("berth-gui: settings: {error}");
        }
        self.request_redraw();
    }

    /// Browse for a wallpaper with the system's own picker and adopt it.
    ///
    /// The dialog is modal, so it must not run while a frame is half-drawn; it
    /// is opened from the settings overlay, which is a panel over a complete
    /// frame, and both callers put the overlay back afterwards. A cancel
    /// changes nothing.
    fn pick_wallpaper(&mut self) {
        // The dialog below spins a nested event loop on macOS, so this same
        // handler can be re-entered before it returns. The flag is cleared as
        // soon as the dialog closes, before anything can return early, so a
        // cancel cannot latch it on and wedge the row.
        if self.picking_wallpaper {
            return;
        }
        self.picking_wallpaper = true;
        let start = crate::picker::start_directory(&self.config.wallpaper.path);
        let chosen = crate::picker::pick(start.as_deref());
        self.picking_wallpaper = false;
        let Some(chosen) = chosen else {
            return;
        };
        // Replaces the desktop source and raises a zero strength to the visible
        // default, so picking a file always changes what is drawn.
        self.config.wallpaper.adopt(&chosen);
        self.apply_setting(settings::Change::Wallpaper);
    }

    /// Open the search panel over every pane of the visible workspace, so a
    /// hit in a neighbouring pane is one list entry away. The buffers are
    /// captured once; output that arrives while the panel is open is not
    /// indexed, because a list that shifts under the selection is worse than
    /// one that lags.
    fn open_search(&mut self) {
        let panes = self.search_buffers();
        if panes.is_empty() {
            return;
        }
        self.search_marks = SearchMarks::default();
        self.overlay = Some(Overlay::Search {
            panes,
            query: String::new(),
            options: search::Options::default(),
            compiled: search::Query::new("", search::Options::default()),
            hits: Vec::new(),
            selected: 0,
        });
        self.request_redraw();
    }

    /// One buffer per pane in the visible workspace, in pane order, each with
    /// the title shown beside its hits.
    fn search_buffers(&self) -> Vec<search::PaneBuffer> {
        let surfaces = {
            let state = lock(&self.state);
            let Some(workspace_id) = ui::active_workspace(&state) else {
                return Vec::new();
            };
            let Some(workspace) = state.workspace(&workspace_id) else {
                return Vec::new();
            };
            workspace
                .root
                .leaves()
                .iter()
                .flat_map(|pane_id| {
                    let Some(pane) = state.panes.get(*pane_id) else {
                        return Vec::new();
                    };
                    pane.surfaces
                        .iter()
                        .enumerate()
                        .filter_map(|(index, surface_id)| {
                            let surface = state.surface(surface_id)?;
                            Some((surface_id.clone(), ui::tab_title(surface, index)))
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        };
        surfaces
            .into_iter()
            .filter_map(|(surface_id, title)| {
                let lines = self.host.scrollback_lines(&surface_id).ok()?;
                Some(search::PaneBuffer {
                    surface_id,
                    title,
                    lines,
                })
            })
            .collect()
    }

    /// Group hits by surface so the painter can ask for one pane's rows.
    fn marks_from(hits: &[search::Hit]) -> HashMap<String, Vec<search::Span>> {
        let mut by_surface: HashMap<String, Vec<search::Span>> = HashMap::new();
        for hit in hits {
            by_surface
                .entry(hit.surface_id.clone())
                .or_default()
                .push(hit.span());
        }
        by_surface
    }

    /// Compile `text` and re-run the search over every buffer.
    fn search_run(
        panes: &[search::PaneBuffer],
        query: &str,
        options: search::Options,
    ) -> (search::Query, Vec<search::Hit>) {
        let compiled = search::Query::new(query, options);
        let hits = search::search(panes, &compiled);
        (compiled, hits)
    }

    /// Walk to the previous (`-1`) or next (`1`) prompt the shell marked. The
    /// current view's top line names the position, so the first press moves
    /// relative to what is on screen rather than to the newest prompt.
    fn jump_prompt(&mut self, direction: i32) {
        let Some(surface_id) = self.active_surface() else {
            return;
        };
        let Ok(view) = self.host.screen_view(&surface_id) else {
            return;
        };
        let Ok(lines) = self.host.prompt_lines(&surface_id) else {
            return;
        };
        if lines.is_empty() {
            return;
        }
        let top = view.scrollback_len.saturating_sub(view.scrollback);
        let target = if direction < 0 {
            lines
                .iter()
                .rev()
                .find(|line| **line < top)
                .or_else(|| lines.first())
                .copied()
        } else {
            // The last prompt at or below the top, then the one after it. At
            // the live screen the newest prompt is the target.
            lines
                .iter()
                .find(|line| **line > top)
                .or_else(|| lines.last())
                .copied()
        };
        let Some(target) = target else {
            return;
        };
        let offset = view.scrollback_len.saturating_sub(target);
        if let Ok(applied) = self.host.set_scrollback(&surface_id, offset) {
            self.scroll.insert(surface_id.clone(), applied);
        }
        // The jump target is usually off screen, so it is not in the view's
        // visible marks: ask the host for the mark on that line.
        let mark = self.host.prompt_mark_at(&surface_id, target).ok().flatten();
        self.show_prompt_timing(&surface_id, mark.as_ref());
        self.request_redraw();
    }

    /// The hits to paint in one pane, and the one the panel was on if it was
    /// this pane. The slice is copied because the painter holds it while the
    /// window is mutably borrowed.
    fn search_marks_for(&self, surface_id: &str) -> (Vec<search::Span>, Option<search::Span>) {
        let hits = self
            .search_marks
            .by_surface
            .get(surface_id)
            .cloned()
            .unwrap_or_default();
        let current = self
            .search_marks
            .current
            .as_ref()
            .filter(|hit| hit.surface_id == surface_id)
            .map(|hit| (hit.line, hit.col, hit.len));
        (hits, current)
    }

    /// Show the dropdown quick terminal, creating it on first use. The working
    /// window is left as it was: the dropdown is a separate native window that
    /// is only ordered in and given focus, so opening it never restructures the
    /// window the user was in.
    fn show_quick_terminal(&mut self) {
        // Go through the protocol so the workspace is spawned through the real
        // host, exactly as any other window's is.
        let had_quick = lock(&self.state)
            .window_kind(berth_core::model::WindowKind::Quick)
            .is_some();
        let core_id = match self.dispatch("window.quick", serde_json::json!({})) {
            Ok(result) => result["window"]["id"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            Err(error) => {
                eprintln!("berth-gui: window.quick: {error}");
                return;
            }
        };
        if core_id.is_empty() {
            return;
        }

        // The hotkey toggles: a dropdown already showing goes away, so the
        // same chord closes it as opens it.
        if had_quick
            && let Some(native) = self
                .core_of
                .iter()
                .find(|(_, core)| **core == core_id)
                .map(|(native, _)| *native)
        {
            if self.quick_is_showing(native) {
                self.hide_quick_window(native);
            } else {
                self.reveal_window(native);
            }
            self.request_redraw();
            return;
        }
        // A window that does not exist yet only gets a native window on the
        // next sync pass, which places and reveals it once.
        self.quick_pending = Some(core_id);
        self.request_redraw();
    }

    /// Whether the dropdown is the visible window: it is the active window, or
    /// it is stashed (hidden from this process's perspective) and visible.
    fn quick_is_showing(&self, native: WindowId) -> bool {
        let window = if self.current_window_id() == Some(native) {
            self.window.as_ref()
        } else {
            self.stash.get(&native).map(|stash| &stash.window)
        };
        // winit reports `Option<bool>`; a window the platform has not answered
        // for is treated as showing, which is the state right after reveal.
        window.is_some_and(|window| window.is_visible().unwrap_or(true))
    }

    /// Hide the dropdown without closing it, so the shell inside keeps running
    /// and the next press shows the same session.
    fn hide_quick_window(&mut self, native: WindowId) {
        let window = if self.current_window_id() == Some(native) {
            self.window.as_ref()
        } else {
            self.stash.get(&native).map(|stash| &stash.window)
        };
        if let Some(window) = window {
            window.set_visible(false);
        }
        // Hiding the dropdown while it is the active native window would leave
        // the app pointing at a hidden window; hand the active slot back to the
        // core's selected window. `switch_window` does not raise or focus it,
        // so this never steals focus from another application.
        if self.current_window_id() == Some(native) {
            let selected = lock(&self.state).selected_window.clone();
            let other = selected.and_then(|core_id| {
                self.core_of
                    .iter()
                    .find(|(id, core)| **core == core_id && **id != native)
                    .map(|(id, _)| *id)
            });
            if let Some(other) = other {
                self.switch_window(other);
            }
        }
    }

    /// Bring the dropdown up: make it the active native window, place it, show
    /// it and give it focus. The window the user was working in is stashed but
    /// stays on screen, so closing the dropdown returns to exactly that state.
    fn reveal_window(&mut self, native: WindowId) {
        if self.current_window_id() != Some(native) {
            self.switch_window(native);
        }
        let Some(window) = &self.window else {
            return;
        };
        self.place_quick(window);
        window.set_visible(true);
        window.focus_window();
    }

    /// Size and position the dropdown on the display it is on, in logical
    /// points so the window is the same fraction of the screen at any scale.
    fn place_quick(&self, window: &Window) {
        let Some(monitor) = window.current_monitor() else {
            return;
        };
        let scale = monitor.scale_factor();
        let area = monitor.position();
        let size = monitor.size();
        // The dropdown stays inside a platform work area when one is known:
        // Windows reports the usable desktop minus the taskbar and app bars.
        let work = {
            #[cfg(windows)]
            {
                win32::work_area(window)
            }
            #[cfg(not(windows))]
            {
                None
            }
        };
        let (position, extent) = match work {
            Some((x, y, width, height)) => ((x, y), (width, height)),
            None => ((area.x, area.y), (size.width, size.height)),
        };
        // macOS reports an already-scaled size; the other platforms report
        // physical pixels. `logical_monitor` is the one place that knows.
        let area = quick::logical_monitor(position, extent, scale, cfg!(target_os = "macos"));
        #[cfg(target_os = "macos")]
        let area =
            macos::work_insets(window).map_or(area, |insets| quick::inset_area(area, insets));
        let (x, y, width, height) = self
            .config
            .quick
            .placement
            .rect(area, self.config.quick.height);
        window.set_outer_position(LogicalPosition::new(x, y));
        let _ = window.request_inner_size(LogicalSize::new(width, height));
    }

    /// Collapse or expand a group, the same toggle the sidebar row does.
    fn toggle_group(&mut self, group_id: &str) {
        // A group can be deleted between the frame that painted the row and the
        // Enter that activates it; dispatching then would log a spurious error.
        let Some(collapsed) = lock(&self.state)
            .groups
            .iter()
            .find(|group| group.id == group_id)
            .map(|group| !group.collapsed)
        else {
            return;
        };
        let params = serde_json::json!({"group_id": group_id, "collapsed": collapsed});
        if let Err(error) = self.dispatch("group.update", params) {
            eprintln!("berth-gui: group.update: {error}");
        }
    }

    /// Start a configured launch in the focused pane, or as a new workspace.
    /// The core resolves the profile, so this only names it.
    fn open_launch(&mut self, name: &str, workspace: bool) {
        let mut params = serde_json::json!({"name": name});
        if workspace {
            params["kind"] = serde_json::json!("workspace");
        }
        match self.dispatch("launch.open", params) {
            Ok(_) => self.request_redraw(),
            Err(error) => eprintln!("berth-gui: launch.open {name}: {error}"),
        }
    }

    /// Save the visible workspace's tree under a name, or open a saved layout.
    fn save_layout(&mut self, name: &str) {
        let workspace_id = lock(&self.state).selected_workspace.clone();
        let mut params = serde_json::json!({"name": name});
        if let Some(workspace_id) = workspace_id {
            params["workspace_id"] = serde_json::json!(workspace_id);
        }
        match self.dispatch("layout.save", params) {
            Ok(_) => {
                // Persist immediately: a layout that only lives in memory is
                // gone at the next quit, which is what this file exists to fix.
                let layouts = lock(&self.state).layouts.clone();
                if let Err(error) = berth_headless::save_layouts(&layouts) {
                    eprintln!("berth-gui: layouts: {error}");
                }
                self.request_redraw();
            }
            Err(error) => eprintln!("berth-gui: layout.save: {error}"),
        }
    }

    /// Re-read the layouts file before using it, so a hand edit applies without
    /// a relaunch. A missing file leaves the in-memory set alone: a save that
    /// failed must not be mistaken for a user who deleted everything.
    fn reload_layouts(&self) {
        if !berth_headless::layouts_path().exists() {
            return;
        }
        let (layouts, problem) = berth_headless::load_layouts();
        if let Some(problem) = problem {
            eprintln!("berth-gui: layouts: {problem}");
            return;
        }
        lock(&self.state).layouts = layouts;
    }

    fn open_layout(&mut self, name: &str) {
        self.reload_layouts();
        match self.dispatch("layout.open", serde_json::json!({"name": name})) {
            Ok(_) => self.request_redraw(),
            Err(error) => eprintln!("berth-gui: layout.open: {error}"),
        }
    }

    /// Open the paste-history picker, newest entry first. The clipboard itself
    /// is not recorded: the history is what the user copied or pasted in this
    /// session, and seeding it with whatever an external app copied would make
    /// the top row untrustworthy.
    fn open_paste_history(&mut self) {
        if self.active_surface().is_none() {
            return;
        }
        // The chord overlaps the fixed paste binding on macOS, so an empty
        // history must still paste rather than swallow the key.
        if self.paste_history.is_empty() {
            self.paste();
            return;
        }
        self.overlay = Some(Overlay::PasteHistory { selected: 0 });
        self.request_redraw();
    }

    /// Paste one history entry. A multi-line entry still asks for the paste
    /// confirmation a multi-line clipboard paste asks for, through the same path.
    fn paste_history_entry(&mut self, selected: usize) {
        let Some(entry) = self.paste_history.get(selected) else {
            return;
        };
        let text = entry.text.clone();
        if text.lines().count() > 1 {
            self.overlay = Some(Overlay::Confirm { text });
            self.request_redraw();
            return;
        }
        self.paste_history.record(&text);
        self.send_paste(&text);
        self.request_redraw();
    }

    /// Open copy mode on the focused pane, or close it if it is already open.
    /// The cursor starts on the newest line, which is where the shell left it,
    /// and the buffer is captured so a yank can span more than one screen.
    fn toggle_copy_mode(&mut self) {
        if let Some(mode) = self.copy_mode.take() {
            self.selection.remove(&mode.surface_id);
            self.last_selection = None;
            self.request_redraw();
            return;
        }
        let Some(surface_id) = self.active_surface() else {
            return;
        };
        let lines = match self.host.scrollback_lines(&surface_id) {
            Ok(lines) if !lines.is_empty() => lines,
            _ => return,
        };
        let mut session = copymode::CopyMode::new(surface_id, lines);
        session.cursor = (session.last_line(), 0);
        self.copy_mode = Some(session);
        self.request_redraw();
    }

    /// A click in copy mode: put the cursor on the clicked cell, and extend a
    /// visual selection when one is open.
    fn copy_mode_click(&mut self, surface_id: &str, target: Cell) {
        let Ok(view) = self.host.screen_view(surface_id) else {
            return;
        };
        let top = view.scrollback_len.saturating_sub(view.scrollback);
        let line = top.saturating_add(usize::from(target.row));
        let Some(mode) = self.copy_mode.as_mut() else {
            return;
        };
        mode.cursor = (line, target.col);
        mode.clamp_column();
        self.copy_mode_paint_selection(surface_id);
        self.request_redraw();
    }

    /// One key inside copy mode. Every key is consumed: a character the mode
    /// does not use is swallowed rather than typed into the shell.
    fn copy_mode_key(&mut self, event: &KeyEvent) {
        let Some(mode) = self.copy_mode.as_ref() else {
            return;
        };
        let surface_id = mode.surface_id.clone();
        let key = match &event.logical_key {
            Key::Character(text) => text.to_string(),
            Key::Named(name) => match name {
                NamedKey::Escape => "escape",
                NamedKey::Enter => "enter",
                NamedKey::ArrowLeft => "left",
                NamedKey::ArrowRight => "right",
                NamedKey::ArrowUp => "up",
                NamedKey::ArrowDown => "down",
                NamedKey::Home => "home",
                NamedKey::End => "end",
                NamedKey::PageUp => "pageup",
                NamedKey::PageDown => "pagedown",
                NamedKey::Space => "space",
                _ => "ignore",
            }
            .to_string(),
            _ => "ignore".to_string(),
        };
        // Space exits, so the mode can be left without a mouse; so does the
        // chord that opened it, which arrives here as `Ctrl+Shift+Space`.
        if key == "space" {
            self.copy_mode_leave(&surface_id);
            return;
        }
        let action = copymode::action_for(
            &key,
            self.modifiers.shift_key(),
            self.modifiers.control_key(),
        );
        self.copy_mode_apply(action, &surface_id);
    }

    /// Close copy mode, dropping the selection it painted.
    fn copy_mode_leave(&mut self, surface_id: &str) {
        self.copy_mode = None;
        self.selection.remove(surface_id);
        self.last_selection = None;
        self.request_redraw();
    }

    fn copy_mode_apply(&mut self, action: copymode::CopyAction, surface_id: &str) {
        use copymode::CopyAction;
        let Some(mode) = self.copy_mode.as_mut() else {
            return;
        };
        match action {
            CopyAction::Digit(digit) => {
                mode.push_digit(digit);
                self.request_redraw();
                return;
            }
            CopyAction::Exit => {
                self.copy_mode_leave(surface_id);
                return;
            }
            CopyAction::Visual => mode.toggle_visual(),
            CopyAction::Yank => {
                if mode.is_visual() {
                    self.copy_mode_yank(surface_id);
                } else {
                    self.copy_mode_leave(surface_id);
                }
                return;
            }
            _ => {}
        }
        let count = mode.take_count();
        mode.count = None;
        let rows = {
            let Ok(view) = self.host.screen_view(surface_id) else {
                return;
            };
            usize::from(view.rows)
        };
        let Some(mode) = self.copy_mode.as_mut() else {
            return;
        };
        let last = mode.last_line();
        match action {
            CopyAction::MoveLeft => {
                mode.cursor.1 = mode.cursor.1.saturating_sub(count as u16);
            }
            CopyAction::MoveRight => {
                let end = mode.cursor_line_end();
                // A repetition may run into the next line, as vim's `l` does
                // across a line end when the caller asked for a count.
                let mut target = usize::from(mode.cursor.1).saturating_add(count);
                let mut line = mode.cursor.0;
                while target > usize::from(end) && line < last {
                    target = target.saturating_sub(usize::from(end) + 1);
                    line += 1;
                }
                mode.cursor = (line, target.min(usize::from(end)) as u16);
            }
            CopyAction::MoveUp => mode.move_lines(-(count as i64), last),
            CopyAction::MoveDown => mode.move_lines(count as i64, last),
            CopyAction::LineStart => mode.cursor.1 = 0,
            CopyAction::LineEnd => mode.cursor.1 = mode.cursor_line_end(),
            CopyAction::WordForward | CopyAction::WordBack | CopyAction::WordEnd => {
                mode.move_word(action, count)
            }
            CopyAction::Top => {
                mode.cursor = (0, 0);
            }
            CopyAction::Bottom => {
                mode.cursor = (last, 0);
            }
            CopyAction::PageUp(half) | CopyAction::PageDown(half) => {
                let step = if half { (rows / 2).max(1) } else { rows.max(1) };
                let delta = step.saturating_mul(count) as i64;
                let delta = if matches!(action, CopyAction::PageUp(_)) {
                    -delta
                } else {
                    delta
                };
                mode.move_lines(delta, last);
            }
            _ => {}
        }
        self.copy_mode_follow(surface_id);
        self.copy_mode_paint_selection(surface_id);
        self.request_redraw();
    }

    /// Scroll the view so the copy-mode cursor is on screen.
    fn copy_mode_follow(&mut self, surface_id: &str) {
        let Some(mode) = self.copy_mode.as_ref() else {
            return;
        };
        let line = mode.cursor.0;
        let Ok(view) = self.host.screen_view(surface_id) else {
            return;
        };
        let top = view.scrollback_len.saturating_sub(view.scrollback);
        let rows = usize::from(view.rows);
        if let Some(top) = copymode::scroll_to_show(line, top, rows, view.scrollback_len) {
            let offset = view.scrollback_len.saturating_sub(top);
            if let Ok(applied) = self.host.set_scrollback(surface_id, offset) {
                self.scroll.insert(surface_id.to_string(), applied);
            }
        }
    }

    /// Publish the visual selection to the painter. Copy mode owns the
    /// selection while it is open, so the mouse path cannot fight it.
    fn copy_mode_paint_selection(&mut self, surface_id: &str) {
        let Some(mode) = self.copy_mode.as_ref() else {
            return;
        };
        let Some((start, end)) = mode.selection() else {
            self.selection.remove(surface_id);
            return;
        };
        let Ok(view) = self.host.screen_view(surface_id) else {
            return;
        };
        let top = view.scrollback_len.saturating_sub(view.scrollback);
        // Both ends are absolute lines; the painter wants visible rows.
        let row = |line: usize| line.saturating_sub(top).min(usize::from(u16::MAX)) as u16;
        let selection = Selection {
            anchor: Cell {
                row: row(start.0),
                col: start.1,
            },
            head: Cell {
                row: row(end.0),
                col: end.1,
            },
            dragging: false,
        };
        self.selection.insert(surface_id.to_string(), selection);
        self.last_selection = Some(surface_id.to_string());
    }

    /// Copy a visual selection from the captured buffer, which spans more than
    /// one screen. The text is trimmed the way the mouse copy trims it.
    fn copy_mode_yank(&mut self, surface_id: &str) {
        let Some(mode) = self.copy_mode.as_ref() else {
            return;
        };
        let Some((start, end)) = mode.selection() else {
            self.copy_mode_leave(surface_id);
            return;
        };
        let text = copymode::yank_text(&mode.lines, start, end);
        if !text.is_empty() && self.copy_text(&text) {
            self.paste_history.record(&text);
        }
        self.copy_mode_leave(surface_id);
    }

    fn jump_to_match(&mut self, hit: &search::Hit) {
        let focused = self.active_surface();
        if focused.as_deref() != Some(hit.surface_id.as_str()) {
            self.activate(&hit.surface_id);
        }
        let surface_id = hit.surface_id.as_str();
        let Ok(view) = self.host.screen_view(surface_id) else {
            return;
        };
        let target = view.scrollback_len.saturating_sub(hit.line);
        if let Ok(applied) = self.host.set_scrollback(surface_id, target) {
            self.scroll.insert(hit.surface_id.clone(), applied);
        }
        self.search_marks.current = Some(SearchHighlight {
            surface_id: hit.surface_id.clone(),
            line: hit.line,
            col: hit.col,
            len: hit.len,
        });
        self.request_redraw();
    }

    fn open_rename(&mut self, target: RenameTarget, value: String) {
        self.overlay = Some(Overlay::Rename { target, value });
        self.request_redraw();
    }

    fn commit_rename(&mut self, target: &RenameTarget, value: &str) {
        let name = value.trim().to_string();
        let result = match target {
            RenameTarget::Tab(surface_id) => self.dispatch(
                "surface.rename",
                serde_json::json!({"surface_id": surface_id, "title": name}),
            ),
            RenameTarget::Workspace(workspace_id) => self.dispatch(
                "workspace.update",
                serde_json::json!({"workspace_id": workspace_id, "name": name}),
            ),
            RenameTarget::Group(group_id) => self.dispatch(
                "group.update",
                serde_json::json!({"group_id": group_id, "name": name}),
            ),
        };
        if let Err(error) = result {
            eprintln!("berth-gui: rename: {error}");
        }
    }

    /// Finish a tab drag: move the tab to the slot under the pointer.
    fn finish_tab_drag(&mut self, surface_id: &str, pane_id: &str, start_x: usize, end_x: usize) {
        let nav = self.nav();
        let point = (
            self.pointer.0.max(0.0) as usize,
            self.pointer.1.max(0.0) as usize,
        );
        let (panes, _) = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                nav.area,
                nav.cell.height,
                nav.tab_height,
                None,
                self.pane_options(),
            )
        };
        // Dropping over another pane moves the tab there.
        if let Some(target) = ui::pane_at(&panes, point.0, point.1) {
            if target.pane_id != pane_id {
                let _ = self.dispatch(
                    "surface.move",
                    serde_json::json!({"surface_id": surface_id, "pane_id": target.pane_id}),
                );
            } else if start_x.abs_diff(end_x) >= 6 {
                let index = ui::tab_index_at(&target.tabs, end_x);
                let _ = self.dispatch(
                    "surface.move",
                    serde_json::json!({"surface_id": surface_id, "index": index}),
                );
            }
            return;
        }
        if start_x.abs_diff(end_x) < 6 {
            return;
        }
        // Outside every pane: another window, a torn-off window, or the source
        // strip when the pointer landed on chrome.
        let Some((global_x, global_y)) = self.global_pointer() else {
            return;
        };
        if let Some(core_window) = self.core_window_at(global_x, global_y) {
            let _ = self.dispatch(
                "surface.move",
                serde_json::json!({"surface_id": surface_id, "window_id": core_window}),
            );
            return;
        }
        if !self.inside_current_window(global_x, global_y) {
            if let Ok(created) = self.dispatch("window.create", serde_json::json!({"name": "tab"}))
                && let Some(id) = created["window"]["id"].as_str()
            {
                let _ = self.dispatch(
                    "surface.move",
                    serde_json::json!({"surface_id": surface_id, "window_id": id}),
                );
            }
            return;
        }
        if let Some(pane) = panes.iter().find(|pane| pane.pane_id == pane_id) {
            let index = ui::tab_index_at(&pane.tabs, end_x);
            let _ = self.dispatch(
                "surface.move",
                serde_json::json!({"surface_id": surface_id, "index": index}),
            );
        }
    }

    fn global_pointer(&self) -> Option<(f64, f64)> {
        let window = self.window.as_ref()?;
        let origin = window.outer_position().ok()?;
        Some((
            origin.x as f64 + self.pointer.0,
            origin.y as f64 + self.pointer.1,
        ))
    }

    fn window_bounds(&self, window: &Window) -> Option<(f64, f64, f64, f64)> {
        let origin = window.outer_position().ok()?;
        let size = window.inner_size();
        Some((
            origin.x as f64,
            origin.y as f64,
            size.width as f64,
            size.height as f64,
        ))
    }

    /// The core window whose native window is under a global point.
    fn core_window_at(&self, x: f64, y: f64) -> Option<String> {
        for (native, stash) in &self.stash {
            let Some((left, top, width, height)) = self.window_bounds(&stash.window) else {
                continue;
            };
            if x >= left && y >= top && x < left + width && y < top + height {
                return self.core_of.get(native).cloned();
            }
        }
        None
    }

    fn inside_current_window(&self, x: f64, y: f64) -> bool {
        let Some(window) = self.window.as_ref() else {
            return false;
        };
        let Some((left, top, width, height)) = self.window_bounds(window) else {
            return false;
        };
        x >= left && y >= top && x < left + width && y < top + height
    }

    /// Title, optional query, rows, selection and footer hint for the panel.
    fn panel_data(&self) -> Option<PanelContent> {
        match self.overlay.as_ref()? {
            Overlay::Palette {
                query,
                selected,
                entries,
            } => Some(PanelContent {
                title: "Command Palette".to_string(),
                query: Some(query.clone()),
                rows: self.palette_rows_for(entries),
                selected: *selected,
                hint: "↑↓ move · enter run · esc close".to_string(),
            }),
            Overlay::Attention { selected } => Some(PanelContent {
                title: if self.attention_grouped {
                    format!("Attention · {} · by workspace", self.attention_filter.label())
                } else {
                    format!("Attention · {}", self.attention_filter.label())
                },
                query: None,
                rows: self
                    .attention_entries()
                    .into_iter()
                    .map(|(_, _, _, row)| row)
                    .collect(),
                selected: *selected,
                hint: "↑↓ move · enter jump and acknowledge · ctrl+a acknowledge all · f filter · g group · esc close"
                    .to_string(),
            }),
            Overlay::Inbox { selected } => Some(PanelContent {
                title: "Inbox".to_string(),
                query: None,
                rows: self
                    .inbox_entries()
                    .into_iter()
                    .map(|(_, _, row)| row)
                    .collect(),
                selected: *selected,
                hint: "↑↓ move · enter jump · esc close".to_string(),
            }),
            Overlay::Search {
                panes,
                query,
                options,
                compiled,
                hits,
                selected,
            } => {
                // The title carries the count and the mode chips, so the panel
                // says what it is matching without a second row of controls.
                let mut title = if hits.is_empty() {
                    "Search".to_string()
                } else {
                    format!("Search {}/{}", selected + 1, hits.len())
                };
                let mut chips = Vec::new();
                if options.regex {
                    chips.push("regex");
                }
                if options.whole_word {
                    chips.push("whole word");
                }
                // A query that compiled but found nothing reads differently
                // from one that could not compile at all.
                if let Some(error) = &compiled.error {
                    chips.push(error.as_str());
                } else if !compiled.is_active() && !query.is_empty() {
                    chips.push("empty pattern");
                }
                if !chips.is_empty() {
                    title.push_str("  ·  ");
                    title.push_str(&chips.join(" · "));
                }
                Some(PanelContent {
                    title,
                    query: Some(query.clone()),
                    rows: hits
                        .iter()
                        .map(|hit| {
                            let label = panes
                                .iter()
                                .find(|pane| pane.surface_id == hit.surface_id)
                                .and_then(|pane| pane.lines.get(hit.line))
                                .map(|line| line.trim().to_string())
                                .unwrap_or_default();
                            let title = panes
                                .iter()
                                .find(|pane| pane.surface_id == hit.surface_id)
                                .map(|pane| pane.title.as_str())
                                .unwrap_or_default();
                            panel::PanelRow {
                                label,
                                detail: format!("{title} · line {}", hit.line + 1),
                                color: None,
                            }
                        })
                        .collect(),
                    selected: *selected,
                    hint: "enter next · shift+enter prev · ^r regex · ^w word · esc close"
                        .to_string(),
                })
            }
            Overlay::PasteHistory { selected } => Some(PanelContent {
                title: format!(
                    "Paste History {}/{}",
                    selected + 1,
                    self.paste_history.len()
                ),
                query: None,
                rows: self
                    .paste_history
                    .entries()
                    .iter()
                    .map(|entry| panel::PanelRow {
                        label: entry.preview().to_string(),
                        detail: match entry.line_count() {
                            1 => "1 line".to_string(),
                            lines => format!("{lines} lines"),
                        },
                        color: None,
                    })
                    .collect(),
                selected: *selected,
                hint: "↑↓ move · enter paste · esc close".to_string(),
            }),
            Overlay::Rename { value, .. } => Some(PanelContent {
                title: "Rename".to_string(),
                query: Some(value.clone()),
                rows: Vec::new(),
                selected: 0,
                hint: "enter save · esc cancel".to_string(),
            }),
            Overlay::Confirm { text } => Some(PanelContent {
                title: format!("Paste {} lines?", confirm_lines(text).len()),
                query: None,
                rows: confirm_lines(text)
                    .into_iter()
                    .map(|line| panel::PanelRow {
                        label: line,
                        detail: String::new(),
                        color: None,
                    })
                    .collect(),
                selected: 0,
                hint: "enter paste · esc cancel".to_string(),
            }),
            Overlay::ClipboardRead {
                surface_id,
                selected,
                ..
            } => {
                let label = lock(&self.state)
                    .surface(surface_id)
                    .map(|surface| surface.title.clone())
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| surface_id.clone());
                Some(PanelContent {
                    title: "Clipboard read".to_string(),
                    query: None,
                    rows: vec![
                        panel::PanelRow {
                            label: "Allow".to_string(),
                            detail: format!("send the clipboard to {label}"),
                            color: None,
                        },
                        panel::PanelRow {
                            label: "Deny".to_string(),
                            detail: "send an empty reply".to_string(),
                            color: None,
                        },
                    ],
                    selected: *selected,
                    hint: "↑↓ choose · enter confirm · esc deny".to_string(),
                })
            }
            Overlay::TabMenu { pane_id, selected } => {
                let rows = {
                    let state = lock(&self.state);
                    state
                        .panes
                        .get(pane_id)
                        .map(|pane| {
                            pane.surfaces
                                .iter()
                                .enumerate()
                                .map(|(index, surface_id)| {
                                    let label = state
                                        .surface(surface_id)
                                        .map(|surface| ui::tab_title(surface, index))
                                        .unwrap_or_else(|| surface_id.clone());
                                    panel::PanelRow {
                                        label,
                                        detail: if index == pane.active {
                                            "active".to_string()
                                        } else {
                                            String::new()
                                        },
                                        color: None,
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default()
                };
                Some(PanelContent {
                    title: "Tabs".to_string(),
                    query: None,
                    rows,
                    selected: *selected,
                    hint: "↑↓ move · enter switch · esc close".to_string(),
                })
            }
            Overlay::Context { selected, .. } => Some(PanelContent {
                title: "Actions".to_string(),
                query: None,
                rows: Self::context_labels()
                    .iter()
                    .map(|label| panel::PanelRow {
                        label: (*label).to_string(),
                        detail: String::new(),
                        color: None,
                    })
                    .collect(),
                selected: *selected,
                hint: "↑↓ move · enter run · esc close".to_string(),
            }),
            Overlay::Peek { surface_id } => {
                let title = lock(&self.state)
                    .surface(surface_id)
                    .map(|surface| {
                        surface
                            .user_title
                            .clone()
                            .filter(|title| !title.is_empty())
                            .unwrap_or_else(|| surface.title.clone())
                    })
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| surface_id.clone());
                let text = self
                    .host
                    .read_text(surface_id, ReadScope::Screen, 1 << 20)
                    .map(|read| read.text)
                    .unwrap_or_default();
                Some(PanelContent {
                    title: format!("Peek · {title}"),
                    query: None,
                    rows: text
                        .lines()
                        .map(|line| panel::PanelRow {
                            label: line.to_string(),
                            detail: String::new(),
                            color: None,
                        })
                        .collect(),
                    selected: 0,
                    hint: "enter open · esc close".to_string(),
                })
            }
            Overlay::Settings {
                selected,
                recording,
            } => Some(PanelContent {
                title: "Settings".to_string(),
                query: None,
                rows: settings::rows(
                    &self.config,
                    *recording,
                    self.hooks_notice.as_deref(),
                    self.skills_notice.as_deref(),
                )
                .into_iter()
                .map(|row| panel::PanelRow {
                    label: row.label,
                    detail: row.value,
                    color: None,
                })
                .collect(),
                selected: *selected,
                hint: "↑↓ move · ←→ adjust · enter toggle or record · esc close".to_string(),
            }),
            Overlay::Licenses { selected } => Some(PanelContent {
                title: "Licenses".to_string(),
                query: None,
                rows: license_lines()
                    .into_iter()
                    .map(|line| panel::PanelRow {
                        label: line,
                        detail: String::new(),
                        color: None,
                    })
                    .collect(),
                selected: *selected,
                hint: "↑↓ scroll · esc close".to_string(),
            }),
        }
    }

    fn overlay_geometry(&mut self) -> panel::PanelGeometry {
        let (width, height) = self
            .window
            .as_ref()
            .map(|window| {
                let size = window.inner_size();
                (size.width as usize, size.height as usize)
            })
            .unwrap_or((0, 0));
        let has_query = matches!(
            self.overlay,
            Some(Overlay::Palette { .. } | Overlay::Rename { .. } | Overlay::Search { .. })
        );
        panel::geometry(Rect::new(0, 0, width, height), self.scale, has_query)
    }

    fn overlay_click(&mut self, point: (usize, usize)) {
        let geometry = self.overlay_geometry();
        if !geometry.panel.contains(point.0, point.1) {
            self.overlay = None;
            self.request_redraw();
            return;
        }
        let cell = self.chrome_font().cell();
        let len = self.overlay_len();
        let row_height = cell.height + 8;
        let visible = panel::visible_rows(geometry.rows, row_height);
        let selected = self.overlay.as_ref().map(Overlay::selected).unwrap_or(0);
        let first = panel::first_visible(selected, len, visible);
        let rects = panel::row_rects(geometry.rows, len, row_height);
        let Some(index) = rects
            .iter()
            .position(|rect| rect.contains(point.0, point.1))
        else {
            return;
        };
        let index = first + index;
        if let Some(overlay) = self.overlay.as_mut() {
            overlay.select(index);
        }
        self.overlay_activate();
    }

    fn overlay_activate(&mut self) {
        match self.overlay.take() {
            Some(Overlay::Palette {
                selected, entries, ..
            }) => {
                if let Some(entry) = entries.get(selected) {
                    self.record_pick(entry);
                }
                match entries.get(selected) {
                    Some(PaletteEntry::Action(action)) => {
                        self.run_command(Command::for_action(*action));
                    }
                    Some(PaletteEntry::Launch { name, workspace }) => {
                        self.open_launch(name, *workspace);
                    }
                    Some(PaletteEntry::Command(name)) => self.open_launch(name, false),
                    Some(PaletteEntry::Layout(name)) => self.open_layout(name),
                    Some(PaletteEntry::SaveLayout(name)) => self.save_layout(name),
                    Some(PaletteEntry::Workspace { id, .. }) => self.select_workspace(id),
                    Some(PaletteEntry::Tab { surface_id, .. }) => self.activate(surface_id),
                    Some(PaletteEntry::Group { id, .. }) => self.toggle_group(id),
                    None => {}
                }
            }
            Some(Overlay::Peek { surface_id }) => {
                self.activate(&surface_id);
            }
            Some(Overlay::Attention { selected }) => {
                let entries = self.attention_entries();
                if let Some((id, workspace_id, surface_id, _)) = entries.get(selected)
                    && !id.is_empty()
                {
                    let params = serde_json::json!({"notification_id": id});
                    if let Err(error) = self.dispatch("notification.ack", params) {
                        eprintln!("berth-gui: notification.ack: {error}");
                    }
                    if let Some(workspace_id) = workspace_id {
                        self.select_workspace(workspace_id);
                    }
                    if let Some(surface_id) = surface_id {
                        self.activate(surface_id);
                    }
                }
            }
            Some(Overlay::Inbox { selected }) => {
                let entries = self.inbox_entries();
                if let Some((workspace_id, surface_id, _)) = entries.get(selected) {
                    self.select_workspace(workspace_id);
                    self.activate(surface_id);
                }
            }
            Some(Overlay::PasteHistory { selected }) => self.paste_history_entry(selected),
            Some(Overlay::Rename { .. }) | Some(Overlay::Search { .. }) => {}
            Some(Overlay::Licenses { selected }) => {
                self.overlay = Some(Overlay::Licenses { selected });
            }
            Some(Overlay::Confirm { text }) => {
                self.paste_history.record(&text);
                self.send_paste(&text);
            }
            Some(Overlay::ClipboardRead {
                surface_id,
                selection,
                selected,
            }) => {
                let text = if selected == 0 {
                    self.clipboard
                        .as_mut()
                        .and_then(|clipboard| clipboard.get_text().ok())
                } else {
                    None
                };
                self.send_clipboard_response(&surface_id, &selection, text.as_deref());
            }
            Some(Overlay::TabMenu { pane_id, selected }) => {
                let surface_id = lock(&self.state)
                    .panes
                    .get(&pane_id)
                    .and_then(|pane| pane.surfaces.get(selected).cloned());
                if let Some(surface_id) = surface_id {
                    self.activate(&surface_id);
                }
            }
            Some(Overlay::Context {
                surface_id,
                pane_id,
                selected,
            }) => self.context_action(selected, surface_id.as_deref(), pane_id.as_deref()),
            Some(Overlay::Settings {
                selected,
                recording,
            }) => {
                let rows = settings::rows(
                    &self.config,
                    recording,
                    self.hooks_notice.as_deref(),
                    self.skills_notice.as_deref(),
                );
                let mut next = Overlay::Settings {
                    selected,
                    recording,
                };
                if let Some(row) = rows.get(selected) {
                    match row.field {
                        settings::Field::Shortcut(action) => {
                            if let Overlay::Settings { recording, .. } = &mut next {
                                *recording = Some(action);
                            }
                        }
                        settings::Field::ReinstallHooks => self.reinstall_hooks(),
                        settings::Field::ReinstallSkills => self.reinstall_skills(),
                        settings::Field::WallpaperChoose => self.pick_wallpaper(),
                        settings::Field::Licenses => {
                            next = Overlay::Licenses { selected: 0 };
                        }
                        field => {
                            let change = settings::toggle(&mut self.config, field);
                            self.apply_setting(change);
                        }
                    }
                }
                self.overlay = Some(next);
            }
            None => {}
        }
        self.request_redraw();
    }

    /// Answer an OSC 52 read. `None` is a denial and sends an empty payload.
    fn send_clipboard_response(&mut self, surface_id: &str, selection: &str, text: Option<&str>) {
        let bytes = clipboard::response(selection, text);
        if let Err(error) = self.host.send_bytes(surface_id, &bytes) {
            log::line(&format!("clipboard reply {surface_id}: {error}"));
        }
    }

    /// Open the confirmation for a queued OSC 52 read when no other panel is up.
    fn open_pending_clipboard(&mut self) {
        if self.overlay.is_some() {
            return;
        }
        let Some((surface_id, selection)) = self.pending_clipboard.pop_front() else {
            return;
        };
        self.overlay = Some(Overlay::ClipboardRead {
            surface_id,
            selection,
            // Start on Deny so an Enter already in flight cannot approve it.
            selected: 1,
        });
        self.request_redraw();
    }

    /// Publish the focused pane's text to the platform accessibility API when it
    /// changed. Called once a second, not per frame.
    fn refresh_a11y(&mut self) {
        let Some(surface_id) = self.active_surface() else {
            return;
        };
        let Ok(read) = self.host.read_text(&surface_id, ReadScope::Screen, 1 << 20) else {
            return;
        };
        let scope = self.current_core_window();
        // Sidebar and tabs are part of the same tree, so a rename, a state
        // change or a tab switch has to republish even when the grid did not.
        let (title, sidebar, tabs, signature) = {
            let state = lock(&self.state);
            let active_ws = ui::active_workspace_in(&state, scope.as_deref());
            let title = active_ws
                .as_deref()
                .and_then(|id| state.workspace(id))
                .map(|workspace| format!("Berth — {}", workspace.name))
                .unwrap_or_else(|| "Berth".to_string());
            let sidebar: Vec<a11y::SidebarRow> = state
                .workspaces
                .iter()
                .filter(|workspace| ui::in_window(workspace, scope.as_deref()))
                .map(|workspace| a11y::SidebarRow {
                    name: workspace.name.clone(),
                    selected: active_ws.as_deref() == Some(workspace.id.as_str()),
                    state_label: ui::workspace_agent(&state, &workspace.id).map(|agent| {
                        crate::theme::Theme::agent_state_label(agent.state.as_str()).to_string()
                    }),
                })
                .collect();
            let mut tabs = Vec::new();
            if let Some(workspace) = active_ws.as_deref().and_then(|id| state.workspace(id)) {
                for pane_id in workspace.root.leaves() {
                    let Some(pane) = state.panes.get(pane_id) else {
                        continue;
                    };
                    if !pane.surfaces.iter().any(|id| id == &surface_id) {
                        continue;
                    }
                    for (index, id) in pane.surfaces.iter().enumerate() {
                        if let Some(surface) = state.surface(id) {
                            tabs.push(a11y::TabRow {
                                title: ui::tab_title(surface, index),
                                active: id == &surface_id,
                            });
                        }
                    }
                }
            }
            let mut signature = title.clone();
            for row in &sidebar {
                signature.push_str(&row.name);
                signature.push_str(row.state_label.as_deref().unwrap_or(""));
                signature.push(if row.selected { '1' } else { '0' });
            }
            for tab in &tabs {
                signature.push_str(&tab.title);
                signature.push(if tab.active { '1' } else { '0' });
            }
            (title, sidebar, tabs, signature)
        };
        let panel = self.panel_data().map(|content| a11y::PanelView {
            title: content.title,
            query: content.query,
            rows: content
                .rows
                .iter()
                .map(|row| {
                    if row.detail.is_empty() {
                        row.label.clone()
                    } else {
                        format!("{} — {}", row.label, row.detail)
                    }
                })
                .collect(),
            selected: content.selected,
        });
        let mut signature = signature;
        if let Some(panel) = &panel {
            signature.push('P');
            signature.push_str(&panel.title);
            signature.push_str(panel.query.as_deref().unwrap_or(""));
            signature.push_str(&panel.selected.to_string());
            for row in &panel.rows {
                signature.push_str(row);
            }
        }
        if read.text == self.a11y_text && signature == self.a11y_signature {
            return;
        }
        self.a11y_text = read.text.clone();
        self.a11y_signature = signature;
        let update = a11y::tree(&title, &read.text, &sidebar, &tabs, panel.as_ref());
        if let Some(adapter) = self.a11y.as_mut() {
            adapter.update_if_active(|| update);
        }
    }

    fn a11y_action(&mut self, request: accesskit::ActionRequest) {
        match request.action {
            accesskit::Action::Focus | accesskit::Action::Click => {
                if let Some(surface_id) = self.active_surface() {
                    self.activate(&surface_id);
                }
            }
            accesskit::Action::ReplaceSelectedText => {
                if let Some(accesskit::ActionData::Value(text)) = request.data
                    && let Some(surface_id) = self.active_surface()
                {
                    if let Err(error) = self.host.send_text(&surface_id, &text) {
                        eprintln!("berth-gui: a11y text: {error}");
                    }
                    self.reset_scroll(&surface_id);
                }
            }
            _ => {}
        }
    }

    /// Hand each pane's visible text to the core so the next launch can replay
    /// it. Only when `scrollbackRestore` is on: the text is a copy of program
    /// output, and most sessions do not want one on disk.
    fn capture_screens(&mut self) {
        if !self.config.scrollback_restore {
            return;
        }
        let surfaces: Vec<String> = lock(&self.state)
            .surfaces
            .iter()
            .filter(|(_, surface)| surface.pid.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        for surface_id in surfaces {
            let Ok(view) = self.host.screen_view(&surface_id) else {
                continue;
            };
            // A full-screen program's screen is stale the moment it starts, so
            // replaying it would flash over the real one. The same check the
            // engine does for reflow.
            if !berth_core::scrollback::should_replay(view.alternate_screen) {
                continue;
            }
            // `read_text` honours per-row wrap and is the same text the CLI
            // reads, so a restored wide line can be re-wrapped by the engine
            // instead of coming back as two independent short lines.
            let Ok(readback) = self.host.read_text(&surface_id, ReadScope::Screen, 1 << 20) else {
                continue;
            };
            let params = serde_json::json!({"surface_id": surface_id, "text": readback.text});
            if let Err(error) = self.dispatch("surface.remember_screen", params) {
                log::line(&format!("remember_screen {surface_id}: {error}"));
            }
        }
    }

    /// Save the session and drop the journal, so a clean exit never looks like
    /// a crash.
    fn save_and_close(&mut self) {
        self.session_log.close_all();
        self.capture_screens();
        self.persist_window_state();
        if let Err(error) = save_session(&self.state) {
            eprintln!("berth-gui: session.save: {error}");
            log::line(&format!("session save failed on exit: {error}"));
        }
        if let Err(error) = berth_headless::clear_journal() {
            log::line(&format!("journal clear failed: {error}"));
        }
        // Leave no ghost icon in the tray after the process is gone.
        #[cfg(windows)]
        {
            if let Some(window) = &self.window
                && let Some(hwnd) = win32::hwnd(window)
            {
                win32::taskbar::clear(hwnd);
            }
            win32::notify::shutdown();
        }
    }

    /// Input-method events. Commits are sent as text; composition is drawn at
    /// the cursor until then.
    fn ime(&mut self, ime: Ime) {
        match ime {
            Ime::Enabled | Ime::Disabled => self.preedit = None,
            Ime::Preedit(text, _) => {
                self.preedit = if text.is_empty() { None } else { Some(text) };
            }
            Ime::Commit(text) => {
                self.preedit = None;
                for surface_id in &self.input_targets() {
                    if let Err(error) = self.host.send_text(surface_id, &text) {
                        eprintln!("berth-gui: ime: {error}");
                    }
                    self.reset_scroll(surface_id);
                }
            }
        }
        self.request_redraw();
    }

    /// Move the IME candidate window to the focused cursor cell.
    fn update_ime_cursor(&mut self, width: usize, height: usize) {
        let Some(window) = self.window.clone() else {
            return;
        };
        let cell = self.cell();
        let area = self.content_area(width, height);
        let panes = {
            let state = lock(&self.state);
            ui::build_panes(
                &state,
                area,
                cell.height,
                self.tab_height(),
                None,
                self.pane_options(),
            )
            .0
        };
        let Some(pane) = panes.iter().find(|pane| pane.focused) else {
            return;
        };
        let Some(surface_id) = &pane.surface else {
            return;
        };
        let Ok(view) = self.host.screen_view(surface_id) else {
            return;
        };
        let (row, col) = view.cursor;
        let x = (pane.content.x + usize::from(col) * cell.width) as i32;
        let y = (pane.content.y + usize::from(row) * cell.height) as i32;
        let key = (surface_id.clone(), row, col, x, y);
        if self.ime_cursor.as_ref() == Some(&key) {
            return;
        }
        self.ime_cursor = Some(key);
        let position = PhysicalPosition::new(x, y);
        window.set_ime_cursor_area(
            position,
            PhysicalSize::new(cell.width as u32, cell.height as u32),
        );
    }

    // ---- keyboard ----------------------------------------------------

    fn key(&mut self, event: KeyEvent) {
        if self.sidebar_filter_active {
            match &event.logical_key {
                Key::Named(NamedKey::Escape) => {
                    self.sidebar_filter_active = false;
                    self.sidebar_filter.clear();
                }
                Key::Named(NamedKey::Enter) => self.sidebar_filter_active = false,
                Key::Named(NamedKey::Backspace) => {
                    self.sidebar_filter.pop();
                }
                Key::Character(text)
                    if !self.modifiers.control_key()
                        && !self.modifiers.super_key()
                        && !self.modifiers.alt_key() =>
                {
                    self.sidebar_filter.push_str(text);
                }
                _ => {}
            }
            self.request_redraw();
            return;
        }
        if self.overlay.is_some() {
            self.overlay_key(&event);
            return;
        }
        if !native_menus() && self.menu_open.is_some() && self.menu_key(&event) {
            self.request_redraw();
            return;
        }
        // Copy mode is a modal capture in front of the chord table: its keys are
        // vi characters that resolve to no command, so they must be taken here
        // or they would reach the shell. The chord that opens it still closes
        // it, and Escape closes it from inside.
        if self.copy_mode.is_some() {
            self.copy_mode_key(&event);
            return;
        }
        if let Some(command) = keys::resolve(
            &event.logical_key,
            self.modifiers,
            event.repeat,
            &self.config.shortcuts,
        ) {
            self.run_command(command);
            return;
        }
        let targets = self.input_targets();
        if targets.is_empty() {
            return;
        }
        for surface_id in &targets {
            self.reset_scroll(surface_id);
        }
        // Cmd/Super belongs to the platform shell; the window only claims the
        // line motions macOS terminals provide.
        if self.modifiers.super_key() {
            if !self.modifiers.control_key()
                && !self.modifiers.alt_key()
                && !self.modifiers.shift_key()
                && let Some(name) = super_arrow_key(&event.logical_key)
            {
                for surface_id in &targets {
                    let _ = self.host.send_key(surface_id, name, &[]);
                }
            }
            return;
        }

        let action = if event.repeat {
            KeyAction::Repeat
        } else {
            KeyAction::Press
        };
        for surface_id in &targets {
            self.send_key_event(surface_id, &event, action);
        }
    }

    /// A release reaches the PTY only when the program asked for event types.
    fn key_release(&mut self, event: KeyEvent) {
        if self.sidebar_filter_active || self.overlay.is_some() || self.modifiers.super_key() {
            return;
        }
        for surface_id in &self.input_targets() {
            self.send_key_event(surface_id, &event, KeyAction::Release);
        }
    }

    /// Encode one key event for the surface's keyboard protocol.
    fn send_key_event(&mut self, surface_id: &str, event: &KeyEvent, action: KeyAction) {
        let key = key_name(&event.logical_key).unwrap_or_default();
        if key.is_empty() && event.text.is_none() {
            return;
        }
        let mods = self.modifier_names();
        let base_layout = match event.physical_key {
            PhysicalKey::Code(code) => base_layout_char(code),
            _ => None,
        };
        let input = KeyInput {
            key,
            modifiers: &mods,
            action,
            text: event.text.as_deref(),
            has_text_report: true,
            base_layout,
        };
        if let Err(error) = self.host.send_key_event(surface_id, &input) {
            log::line(&format!("key input {surface_id}: {error}"));
        }
        // A printable key press is the user typing: a pending send must wait.
        if action == KeyAction::Press && event.text.is_some() {
            self.note_input(surface_id);
        }
    }

    fn modifier_names(&self) -> Vec<String> {
        let mut mods = Vec::new();
        if self.modifiers.control_key() {
            mods.push("ctrl".into());
        }
        if self.modifiers.alt_key() {
            mods.push("alt".into());
        }
        if self.modifiers.shift_key() {
            mods.push("shift".into());
        }
        mods
    }
}

/// The pane under the pointer and its mouse-tracking settings.
struct MouseTarget {
    surface_id: String,
    col: u16,
    row: u16,
    mode: MouseMode,
    encoding: MouseEncoding,
}

/// Everything one panel needs to paint.
struct PanelContent {
    title: String,
    query: Option<String>,
    rows: Vec<panel::PanelRow>,
    selected: usize,
    hint: String,
}

/// Geometry for one input event.
struct Nav {
    cell: CellSize,
    height: usize,
    area: Rect,
    sidebar: Rect,
    tab_height: usize,
}

fn write_png(
    path: &std::path::Path,
    buffer: &[u32],
    width: usize,
    height: usize,
) -> std::io::Result<()> {
    let mut rgba = Vec::with_capacity(width * height * 4);
    for pixel in buffer.iter().take(width * height) {
        rgba.push(((pixel >> 16) & 0xff) as u8);
        rgba.push(((pixel >> 8) & 0xff) as u8);
        rgba.push((pixel & 0xff) as u8);
        rgba.push(0xff);
    }
    let file = std::fs::File::create(path)?;
    let writer = std::io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&rgba)?;
    Ok(())
}

/// A command duration for the status line: sub-second commands read in
/// milliseconds, then seconds, then minutes and seconds so a long build does
/// not read as `413s`.
fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms}ms");
    }
    let seconds = ms / 1000;
    if seconds < 60 {
        let tenths = (ms % 1000) / 100;
        return if tenths == 0 {
            format!("{seconds}s")
        } else {
            format!("{seconds}.{tenths}s")
        };
    }
    format!("{}m{:02}s", seconds / 60, seconds % 60)
}

/// Saved window bounds in logical pixels, but only when the window would be
/// visible on at least one attached monitor. `None` means the rectangle is off
/// every display, so the caller should fall back to a default placement.
fn clamp_bounds_to_monitors(
    event_loop: &ActiveEventLoop,
    bounds: &berth_core::model::WindowBounds,
) -> Option<(f64, f64, f64, f64)> {
    let monitors: Vec<(i32, i32, i32, i32)> = event_loop
        .available_monitors()
        .map(|monitor| {
            let position = monitor.position();
            let size = monitor.size();
            (
                position.x,
                position.y,
                size.width as i32,
                size.height as i32,
            )
        })
        .collect();
    visible_bounds(bounds, &monitors)
}

/// The pure decision behind [`clamp_bounds_to_monitors`]: the window rectangle
/// when it overlaps at least one `(x, y, width, height)` monitor, else `None`.
///
/// Windows reports a minimized window's outer position as `-32000,-32000`; a
/// session saved while minimized would otherwise restore the window there and
/// it would never appear. The overlap test also covers a saved display that is
/// no longer attached.
fn visible_bounds(
    bounds: &berth_core::model::WindowBounds,
    monitors: &[(i32, i32, i32, i32)],
) -> Option<(f64, f64, f64, f64)> {
    // The sentinel is far off any real monitor, but treat it explicitly so the
    // intent is obvious rather than relying on the overlap test alone.
    const MINIMIZED_SENTINEL: i32 = -30000;
    if bounds.x <= MINIMIZED_SENTINEL && bounds.y <= MINIMIZED_SENTINEL {
        return None;
    }
    let as_rect = Some((
        bounds.x as f64,
        bounds.y as f64,
        bounds.width as f64,
        bounds.height as f64,
    ));
    if monitors.is_empty() {
        // No monitor information (some headless or Wayland setups): trust the
        // saved bounds rather than refusing to place the window.
        return as_rect;
    }
    // Require at least a sliver of the window to overlap a monitor, so a window
    // dragged mostly off-screen stays put but one stranded past every display
    // is recovered.
    let (x, y, w, h) = (
        bounds.x,
        bounds.y,
        bounds.width as i32,
        bounds.height as i32,
    );
    let reachable = monitors
        .iter()
        .any(|&(mx, my, mw, mh)| x < mx + mw && mx < x + w && y < my + mh && my < y + h);
    reachable.then_some(as_rect).flatten()
}

/// Set the window icon from the packaged PNG. Windows and X11 draw it in the
/// title bar and taskbar; Wayland and macOS ignore it, where the `.app` or the
/// `.desktop` file supplies the icon instead.
fn set_window_icon(window: &Window) {
    static ICON: std::sync::OnceLock<Option<winit::window::Icon>> = std::sync::OnceLock::new();
    let icon = ICON.get_or_init(|| {
        let bytes = include_bytes!("../../../../packaging/berth-icon.png");
        let image = image::load_from_memory(bytes).ok()?;
        use image::GenericImageView;
        let (width, height) = image.dimensions();
        winit::window::Icon::from_rgba(image.into_rgba8().into_raw(), width, height).ok()
    });
    window.set_window_icon(icon.clone());
}

/// The lines a paste preview shows, capped so the panel stays readable.
fn confirm_lines(text: &str) -> Vec<String> {
    const PREVIEW_LINES: usize = 12;
    let mut lines: Vec<String> = text
        .lines()
        .take(PREVIEW_LINES)
        .map(|line| {
            let mut line = line.to_string();
            if line.chars().count() > 96 {
                line = line.chars().take(95).collect::<String>() + "…";
            }
            line
        })
        .collect();
    if text.lines().count() > PREVIEW_LINES {
        lines.push("…".to_string());
    }
    lines
}

/// A press in a pane the program will consume still has to move focus.
fn needs_focus_before_report(released: bool, active: Option<&str>, target: &str) -> bool {
    !released && active != Some(target)
}

/// The named key a Super+arrow maps to, like Terminal and iTerm2: beginning and
/// end of the prompt line.
fn super_arrow_key(key: &Key) -> Option<&'static str> {
    match key {
        Key::Named(NamedKey::ArrowLeft) => Some("home"),
        Key::Named(NamedKey::ArrowRight) => Some("end"),
        _ => None,
    }
}

/// The palette Shift-click cycles a sidebar row through.
const ROW_COLORS: [&str; 5] = ["#e8b06a", "#8bd5a6", "#7fb4ff", "#e06c75", "#c792ea"];

fn next_row_color(current: Option<&str>) -> &'static str {
    let index = current
        .and_then(|color| {
            ROW_COLORS
                .iter()
                .position(|candidate| candidate.eq_ignore_ascii_case(color))
        })
        .map(|index| (index + 1) % ROW_COLORS.len())
        .unwrap_or(0);
    ROW_COLORS[index]
}

fn mouse_button(button: MouseButton) -> Option<mouse::Button> {
    Some(match button {
        MouseButton::Left => mouse::Button::Left,
        MouseButton::Middle => mouse::Button::Middle,
        MouseButton::Right => mouse::Button::Right,
        _ => return None,
    })
}

fn named_key(named: NamedKey) -> Option<&'static str> {
    Some(match named {
        NamedKey::Enter => "enter",
        NamedKey::Tab => "tab",
        NamedKey::Escape => "escape",
        NamedKey::Backspace => "backspace",
        NamedKey::Delete => "delete",
        NamedKey::Insert => "insert",
        NamedKey::ArrowUp => "up",
        NamedKey::ArrowDown => "down",
        NamedKey::ArrowLeft => "left",
        NamedKey::ArrowRight => "right",
        NamedKey::Home => "home",
        NamedKey::End => "end",
        NamedKey::PageUp => "pageup",
        NamedKey::PageDown => "pagedown",
        NamedKey::Space => "space",
        NamedKey::F1 => "f1",
        NamedKey::F2 => "f2",
        NamedKey::F3 => "f3",
        NamedKey::F4 => "f4",
        NamedKey::F5 => "f5",
        NamedKey::F6 => "f6",
        NamedKey::F7 => "f7",
        NamedKey::F8 => "f8",
        NamedKey::F9 => "f9",
        NamedKey::F10 => "f10",
        NamedKey::F11 => "f11",
        NamedKey::F12 => "f12",
        _ => return None,
    })
}

/// The key name the encoder takes: a layout character, or a named key.
fn key_name(key: &Key) -> Option<&str> {
    match key {
        Key::Named(named) => named_key(*named),
        Key::Character(characters) => Some(characters.as_str()),
        _ => None,
    }
}

/// The base PC-101 layout character for a physical key, reported as the kitty
/// protocol's alternate key. Layouts that are not PC-101 report nothing.
fn base_layout_char(code: KeyCode) -> Option<char> {
    Some(match code {
        KeyCode::KeyA => 'a',
        KeyCode::KeyB => 'b',
        KeyCode::KeyC => 'c',
        KeyCode::KeyD => 'd',
        KeyCode::KeyE => 'e',
        KeyCode::KeyF => 'f',
        KeyCode::KeyG => 'g',
        KeyCode::KeyH => 'h',
        KeyCode::KeyI => 'i',
        KeyCode::KeyJ => 'j',
        KeyCode::KeyK => 'k',
        KeyCode::KeyL => 'l',
        KeyCode::KeyM => 'm',
        KeyCode::KeyN => 'n',
        KeyCode::KeyO => 'o',
        KeyCode::KeyP => 'p',
        KeyCode::KeyQ => 'q',
        KeyCode::KeyR => 'r',
        KeyCode::KeyS => 's',
        KeyCode::KeyT => 't',
        KeyCode::KeyU => 'u',
        KeyCode::KeyV => 'v',
        KeyCode::KeyW => 'w',
        KeyCode::KeyX => 'x',
        KeyCode::KeyY => 'y',
        KeyCode::KeyZ => 'z',
        KeyCode::Digit0 => '0',
        KeyCode::Digit1 => '1',
        KeyCode::Digit2 => '2',
        KeyCode::Digit3 => '3',
        KeyCode::Digit4 => '4',
        KeyCode::Digit5 => '5',
        KeyCode::Digit6 => '6',
        KeyCode::Digit7 => '7',
        KeyCode::Digit8 => '8',
        KeyCode::Digit9 => '9',
        KeyCode::Minus => '-',
        KeyCode::Equal => '=',
        KeyCode::BracketLeft => '[',
        KeyCode::BracketRight => ']',
        KeyCode::Backslash => '\\',
        KeyCode::Semicolon => ';',
        KeyCode::Quote => '\'',
        KeyCode::Backquote => '`',
        KeyCode::Comma => ',',
        KeyCode::Period => '.',
        KeyCode::Slash => '/',
        KeyCode::Space => ' ',
        _ => return None,
    })
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The protocol names the tab step by direction rather than a signed delta.
fn cycle_direction(delta: i32) -> &'static str {
    if delta < 0 { "prev" } else { "next" }
}

#[cfg(test)]
mod blink_timer_tests {
    use super::blinks_needing_timer;

    #[test]
    fn given_blinking_text_in_a_background_pane_then_the_timer_stays_armed() {
        assert!(blinks_needing_timer(true, false, true));
    }

    #[test]
    fn given_nothing_blinking_then_the_timer_sleeps() {
        assert!(!blinks_needing_timer(true, false, false));
    }

    #[test]
    fn given_an_unfocused_window_then_no_blink_timer_runs() {
        assert!(!blinks_needing_timer(false, true, true));
    }
}

#[cfg(test)]
mod key_name_tests {
    use super::{base_layout_char, key_name};
    use winit::keyboard::{Key, KeyCode, NamedKey};

    #[test]
    fn given_a_physical_key_then_its_base_layout_character_is_reported() {
        assert_eq!(base_layout_char(KeyCode::KeyA), Some('a'));
        assert_eq!(base_layout_char(KeyCode::Digit1), Some('1'));
        assert_eq!(base_layout_char(KeyCode::BracketLeft), Some('['));
        assert_eq!(base_layout_char(KeyCode::F1), None);
    }

    #[test]
    fn given_a_key_then_the_encoder_name_is_returned() {
        assert_eq!(key_name(&Key::Named(NamedKey::Enter)), Some("enter"));
        assert_eq!(key_name(&Key::Character("é".into())), Some("é"));
        assert_eq!(key_name(&Key::Named(NamedKey::Shift)), None);
    }
}

#[cfg(test)]
mod duration_tests {
    use super::format_duration;

    #[test]
    fn given_a_command_duration_then_it_reads_in_the_largest_useful_unit() {
        assert_eq!(format_duration(0), "0ms");
        assert_eq!(format_duration(999), "999ms");
        assert_eq!(format_duration(1000), "1s");
        assert_eq!(format_duration(1500), "1.5s");
        assert_eq!(format_duration(59_900), "59.9s");
        assert_eq!(format_duration(60_000), "1m00s");
        assert_eq!(format_duration(413_000), "6m53s");
    }
}

#[cfg(test)]
mod cycle_tests {
    use super::cycle_direction;

    #[test]
    fn given_a_step_when_cycling_tabs_then_it_becomes_a_protocol_direction() {
        assert_eq!(cycle_direction(1), "next");
        assert_eq!(cycle_direction(-1), "prev");
    }
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    fn action(name: config::Action) -> PaletteEntry {
        PaletteEntry::Action(name)
    }

    #[test]
    fn given_two_workspaces_then_their_keys_differ_even_with_the_same_name() {
        // Recent ranking is keyed by id, so two workspaces called `1` are still
        // distinct rows: a name-keyed sort would merge them.
        let first = PaletteEntry::Workspace {
            id: "wsp_a".into(),
            name: "1".into(),
        };
        let second = PaletteEntry::Workspace {
            id: "wsp_b".into(),
            name: "1".into(),
        };
        assert_eq!(first.label(), second.label());
        assert_ne!(first.recent_key(), second.recent_key());
    }

    #[test]
    fn given_a_label_then_the_row_detail_says_what_kind_it_is() {
        let shortcuts = config::Shortcuts::build(&std::collections::HashMap::new());
        let row = PaletteEntry::Tab {
            surface_id: "srf_a".into(),
            label: "build".into(),
            pane: 2,
        }
        .row(&shortcuts);
        assert_eq!(row.label, "Tab build");
        // The pane number keeps two `Tab shell` rows distinguishable.
        assert_eq!(row.detail, "pane 2");
    }

    #[test]
    fn given_a_destructive_action_then_it_is_not_repeat_safe() {
        // Recency puts the last pick on the preselected row, so Close Tab must
        // never be promoted there.
        assert!(!action(config::Action::CloseTab).repeat_safe());
        assert!(!action(config::Action::DuplicateTab).repeat_safe());
        assert!(!action(config::Action::RestartTab).repeat_safe());
        assert!(!action(config::Action::QuickTerminal).repeat_safe());
        assert!(action(config::Action::Search).repeat_safe());
        assert!(action(config::Action::NextTab).repeat_safe());
        // Navigation and launches repeat cleanly.
        assert!(
            PaletteEntry::Workspace {
                id: "wsp_a".into(),
                name: "1".into(),
            }
            .repeat_safe()
        );
    }

    #[test]
    fn given_a_launch_then_the_workspace_form_has_its_own_key() {
        let tab = PaletteEntry::Launch {
            name: "wsl".into(),
            workspace: false,
        };
        let workspace = PaletteEntry::Launch {
            name: "wsl".into(),
            workspace: true,
        };
        assert_ne!(tab.recent_key(), workspace.recent_key());
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;

    fn buffer(surface_id: &str, title: &str, lines: &[&str]) -> search::PaneBuffer {
        search::PaneBuffer {
            surface_id: surface_id.to_string(),
            title: title.to_string(),
            lines: lines.iter().map(|line| line.to_string()).collect(),
        }
    }

    #[test]
    fn given_hits_in_two_panes_then_the_marks_are_grouped_by_surface() {
        let hits = vec![
            search::Hit {
                surface_id: "srf_a".into(),
                line: 2,
                col: 0,
                len: 3,
            },
            search::Hit {
                surface_id: "srf_b".into(),
                line: 7,
                col: 4,
                len: 3,
            },
            search::Hit {
                surface_id: "srf_a".into(),
                line: 9,
                col: 1,
                len: 3,
            },
        ];
        let marks = Gui::marks_from(&hits);
        assert_eq!(marks["srf_a"], vec![(2, 0, 3), (9, 1, 3)]);
        assert_eq!(marks["srf_b"], vec![(7, 4, 3)]);
    }

    #[test]
    fn given_a_query_over_two_panes_then_each_pane_buffer_is_searched() {
        let panes = vec![
            buffer("srf_a", "build", &["ok", "error"]),
            buffer("srf_b", "tests", &["error here", "fine"]),
        ];
        let (compiled, hits) = Gui::search_run(&panes, "error", search::Options::default());
        assert!(compiled.is_active());
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].surface_id, "srf_a");
        assert_eq!(hits[1].surface_id, "srf_b");
    }

    #[test]
    fn given_the_regex_toggle_then_the_query_is_read_as_a_pattern() {
        let panes = vec![buffer("srf_a", "build", &["err1 err22"])];
        let options = search::Options {
            regex: true,
            whole_word: false,
        };
        let (_, hits) = Gui::search_run(&panes, r"err\d+", options);
        assert_eq!(hits.len(), 2);
    }
}

#[cfg(test)]
mod press_tests {
    use super::{needs_focus_before_report, super_arrow_key};
    use winit::keyboard::{Key, NamedKey};

    #[test]
    fn given_a_press_in_another_pane_when_it_tracks_the_mouse_then_focus_moves_first() {
        assert!(needs_focus_before_report(
            false,
            Some("srf-right"),
            "srf-left"
        ));
    }

    #[test]
    fn given_a_press_in_the_focused_pane_then_focus_is_left_alone() {
        assert!(!needs_focus_before_report(
            false,
            Some("srf-left"),
            "srf-left"
        ));
    }

    #[test]
    fn given_a_row_colour_then_shift_click_cycles_through_the_palette() {
        assert_eq!(super::next_row_color(None), "#e8b06a");
        assert_eq!(super::next_row_color(Some("#e8b06a")), "#8bd5a6");
        assert_eq!(super::next_row_color(Some("#c792ea")), "#e8b06a");
    }

    #[test]
    fn given_super_with_the_horizontal_arrows_then_it_is_a_line_motion() {
        assert_eq!(
            super_arrow_key(&Key::Named(NamedKey::ArrowLeft)),
            Some("home")
        );
        assert_eq!(
            super_arrow_key(&Key::Named(NamedKey::ArrowRight)),
            Some("end")
        );
        assert_eq!(super_arrow_key(&Key::Named(NamedKey::ArrowUp)), None);
        assert_eq!(super_arrow_key(&Key::Character("a".into())), None);
    }

    #[test]
    fn given_a_release_then_focus_is_not_moved_again() {
        assert!(!needs_focus_before_report(
            true,
            Some("srf-right"),
            "srf-left"
        ));
    }
}

#[cfg(test)]
mod loop_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn given_two_changes_in_a_row_when_the_loop_has_not_woken_then_one_wake_is_sent() {
        let sent = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&sent);
        let wake = Wake::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        wake.wake();
        wake.wake();
        wake.wake();
        assert_eq!(sent.load(Ordering::SeqCst), 1);
        wake.clear();
        wake.wake();
        assert_eq!(sent.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn given_a_moment_in_a_blink_phase_when_asking_for_the_next_edge_then_it_is_the_next_multiple()
    {
        let started = Instant::now();
        let step = BLINK_INTERVAL.as_millis() as u64;
        let now = started + Duration::from_millis(step / 2);
        assert_eq!(
            next_blink_edge(started, now),
            started + Duration::from_millis(step)
        );
        let now = started + Duration::from_millis(step + step / 3);
        assert_eq!(
            next_blink_edge(started, now),
            started + Duration::from_millis(step * 2)
        );
    }

    #[test]
    fn given_any_moment_when_asking_for_the_next_blink_edge_then_it_is_in_the_future() {
        let started = Instant::now();
        for offset_ms in [0u64, 1, 529, 530, 531, 60_000] {
            let now = started + Duration::from_millis(offset_ms);
            assert!(next_blink_edge(started, now) > now, "offset {offset_ms}");
        }
    }
}

#[cfg(test)]
mod bounds_tests {
    use super::*;
    use berth_core::model::WindowBounds;

    fn bounds(x: i32, y: i32, width: u32, height: u32) -> WindowBounds {
        WindowBounds {
            x,
            y,
            width,
            height,
            maximized: false,
            scale: 1.0,
        }
    }

    #[test]
    fn given_bounds_on_a_monitor_then_they_are_kept() {
        let monitors = [(0, 0, 1920, 1080)];
        assert_eq!(
            visible_bounds(&bounds(100, 100, 800, 600), &monitors),
            Some((100.0, 100.0, 800.0, 600.0))
        );
    }

    #[test]
    fn given_the_minimized_sentinel_then_the_bounds_are_refused() {
        // Windows reports a minimized window at -32000,-32000; restoring there
        // is the "window never appears" bug.
        let monitors = [(0, 0, 1920, 1080)];
        assert_eq!(
            visible_bounds(&bounds(-32000, -32000, 640, 300), &monitors),
            None
        );
    }

    #[test]
    fn given_bounds_past_every_monitor_then_they_are_refused() {
        // A display that was unplugged leaves the bounds on empty space.
        let monitors = [(0, 0, 1920, 1080)];
        assert_eq!(
            visible_bounds(&bounds(3000, 200, 640, 300), &monitors),
            None
        );
    }

    #[test]
    fn given_bounds_on_a_secondary_monitor_then_they_are_kept() {
        // A monitor to the left of the primary has a negative origin that is
        // not the minimized sentinel: it must still be honoured.
        let monitors = [(0, 0, 1920, 1080), (-2560, 0, 2560, 1440)];
        assert_eq!(
            visible_bounds(&bounds(-2000, 100, 640, 300), &monitors),
            Some((-2000.0, 100.0, 640.0, 300.0))
        );
    }

    #[test]
    fn given_no_monitor_information_then_the_bounds_are_trusted() {
        assert_eq!(
            visible_bounds(&bounds(100, 100, 800, 600), &[]),
            Some((100.0, 100.0, 800.0, 600.0))
        );
    }

    #[test]
    fn given_an_entry_time_then_the_age_reads_in_the_shortest_unit() {
        assert_eq!(age_label(1_000, 5_000), "just now");
        assert_eq!(age_label(1_000, 25_000), "24s ago");
        assert_eq!(age_label(1_000, 121_000), "2m ago");
        assert_eq!(age_label(1_000, 7_201_000), "2h ago");
        assert_eq!(age_label(1_000, 172_801_000), "2d ago");
    }

    #[test]
    fn given_the_licenses_panel_then_it_contains_the_project_and_notices() {
        let lines = license_lines();
        assert!(lines.iter().any(|line| line == "MIT License"));
        assert!(
            lines
                .iter()
                .any(|line| line == "Third-party notices (THIRD-PARTY-NOTICES.md)")
        );
        assert!(lines.len() > 50);
    }
}
