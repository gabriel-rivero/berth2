//! Attach client and screen serialization for `berthd`.
//!
//! A shell renders a surface this process does not own by attaching to the
//! daemon: the snapshot replays the visible screen as SGR text, and every
//! later chunk is fed through the same `SurfaceState` the PTY reader uses.
//!
//! Key exports: [`SurfaceClient`], [`RemoteSurface`], [`repaint`],
//! [`screen_digest`].

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use berth_core::{PidInfo, ReadScope, Readback, SpawnRequest, Spawned};
use serde_json::{Value, json};

use crate::cursor::CursorShape;
use crate::engine::Backend;
use crate::prompt::{PromptKind, PromptMark};
use crate::{CursorStyle, MouseEncoding, MouseMode, ScreenMeta, ScreenView, SurfaceState};

/// How long one request waits for its response.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// The divider drawn between a recovered screen and the fresh shell below it.
pub const RECOVERY_DIVIDER: &str =
    "──────── berth: previous screen lost when the daemon stopped ────────";

/// Wrap a lost screen as restore text: the last screen, a divider, and a
/// fresh line so the new shell's prompt draws below it. Capped like any other
/// restored screen. Consumed once by the spawn that replays it.
pub fn recovery_screen(text: &str) -> String {
    let captured = berth_core::scrollback::capture(text, berth_core::scrollback::MAX_BYTES);
    if captured.is_empty() {
        return String::new();
    }
    format!("{captured}{RECOVERY_DIVIDER}\r\n")
}

/// The visible text of a cached surface, unless it is a full-screen view.
fn state_visible_text(state: &SurfaceState) -> Option<String> {
    let view = state.screen_view();
    if !berth_core::scrollback::should_replay(view.alternate_screen) {
        return None;
    }
    let mut lines = Vec::new();
    for row in 0..view.rows {
        lines.push(state.line_text(row).trim_end().to_string());
    }
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    let raw = lines.join("\n");
    (!raw.trim().is_empty()).then_some(raw)
}

#[derive(Clone)]
struct SpawnSpec {
    cwd: Option<String>,
    env: Vec<(String, String)>,
    cols: u16,
    rows: u16,
}

impl SpawnSpec {
    /// A fresh shell must not inherit the dead agent's id, or a hook in the
    /// new shell would update the errored agent instead of its new process.
    fn env_json_without_agent(&self) -> Value {
        Value::Array(
            self.env
                .iter()
                .filter(|(key, _)| key != "BERTH_AGENT_ID")
                .map(|(k, v)| json!([k, v]))
                .collect(),
        )
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Encode bytes for a JSON frame.
pub fn base64_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        out.push(ALPHABET[(first >> 2) as usize] as char);
        out.push(ALPHABET[(((first & 0x03) << 4) | (second >> 4)) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(((second & 0x0f) << 2) | (third >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(third & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// The visible screen as SGR text plus the cursor and input modes.
///
/// One row per terminal line, positioned with an absolute cursor move so a
/// wrapped last cell cannot scroll the screen. The client parses this through
/// the same scanner as live output, so styles, wide cells and hyperlinks come
/// back unchanged.
pub fn repaint(view: &ScreenView) -> String {
    let mut out = String::new();
    if view.alternate_screen {
        out.push_str("\x1b[?1049h");
    }
    let cols = usize::from(view.cols);
    if cols > 0 {
        for (row, cells) in view.cells.chunks(cols).enumerate() {
            out.push_str(&format!("\x1b[0m\x1b[{};1H", row + 1));
            let mut style = StyleKey::default();
            let mut hyperlink: Option<String> = None;
            for cell in cells {
                if cell.wide_continuation {
                    continue;
                }
                let next = StyleKey::of(cell);
                if next != style {
                    out.push_str(&sgr(cell));
                    style = next;
                }
                let link = cell.hyperlink.as_ref().map(|url| url.to_string());
                if link != hyperlink {
                    match &link {
                        Some(url) => out.push_str(&format!("\x1b]8;;{url}\x1b\\")),
                        None => out.push_str("\x1b]8;;\x1b\\"),
                    }
                    hyperlink = link;
                }
                let text = if cell.contents.is_empty() {
                    " "
                } else {
                    cell.contents.as_str()
                };
                out.push_str(text);
            }
            if hyperlink.is_some() {
                out.push_str("\x1b]8;;\x1b\\");
            }
        }
    }
    out.push_str("\x1b[0m");
    out.push_str(&format!(
        "\x1b[{};{}H",
        u32::from(view.cursor.0) + 1,
        u32::from(view.cursor.1) + 1
    ));
    if view.cursor_hidden {
        out.push_str("\x1b[?25l");
    } else {
        out.push_str("\x1b[?25h");
    }
    out.push_str(decscusr(view.cursor_style));
    out.push_str(mouse_sequences(view.mouse_mode, view.mouse_encoding));
    if view.bracketed_paste {
        out.push_str("\x1b[?2004h");
    } else {
        out.push_str("\x1b[?2004l");
    }
    if view.is_focus_reporting_enabled {
        out.push_str("\x1b[?1004h");
    } else {
        out.push_str("\x1b[?1004l");
    }
    out
}

/// A canonical dump of the visible view, for asserting that an attached
/// surface renders identically to the one it attached to. Scrollback
/// accounting and images are excluded: attach guarantees the visible screen,
/// marks and modes, and pages history separately.
pub fn screen_digest(view: &ScreenView) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(view.cells.len() * 24);
    write!(
        out,
        "{}x{};cur={:?};hidden={};paste={};mouse={:?};enc={:?};alt={};sync={};kitty={:?};cursor={:?};focus={};marks={:?};cells=",
        view.cols,
        view.rows,
        view.cursor,
        view.cursor_hidden,
        view.bracketed_paste,
        view.mouse_mode,
        view.mouse_encoding,
        view.alternate_screen,
        view.is_synchronized_output_enabled,
        view.kitty_keyboard_flags,
        view.cursor_style,
        view.is_focus_reporting_enabled,
        view.prompt_marks,
    )
    .expect("write to string");
    for cell in &view.cells {
        let contents = if cell.contents.is_empty() {
            " "
        } else {
            cell.contents.as_str()
        };
        write!(
            out,
            "{}|{:?}|{:?}|{}|{}|{}|{}|{}|{}|{:?}|{:?}|{:?}|{}|{};",
            contents,
            cell.fg,
            cell.bg,
            cell.bold,
            cell.dim,
            cell.italic,
            cell.underline,
            cell.inverse,
            cell.strikethrough,
            cell.underline_style,
            cell.underline_color,
            cell.hyperlink,
            cell.blink,
            cell.wide_continuation,
        )
        .expect("write to string");
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct StyleKey {
    fg: Option<[u8; 3]>,
    bg: Option<[u8; 3]>,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    inverse: bool,
    strikethrough: bool,
    underline_style: crate::style::UnderlineStyle,
    underline_color: Option<[u8; 3]>,
    blink: bool,
}

impl StyleKey {
    fn of(cell: &crate::CellView) -> Self {
        Self {
            fg: cell.fg,
            bg: cell.bg,
            bold: cell.bold,
            dim: cell.dim,
            italic: cell.italic,
            underline: cell.underline,
            inverse: cell.inverse,
            strikethrough: cell.strikethrough,
            underline_style: cell.underline_style,
            underline_color: cell.underline_color,
            blink: cell.blink,
        }
    }
}

fn sgr(cell: &crate::CellView) -> String {
    use crate::style::UnderlineStyle;
    let mut out = String::from("\x1b[0");
    if cell.bold {
        out.push_str(";1");
    }
    if cell.dim {
        out.push_str(";2");
    }
    if cell.italic {
        out.push_str(";3");
    }
    match cell.underline_style {
        UnderlineStyle::None => {
            if cell.underline {
                out.push_str(";4");
            }
        }
        UnderlineStyle::Single => out.push_str(";4"),
        UnderlineStyle::Double => out.push_str(";4:2"),
        UnderlineStyle::Curly => out.push_str(";4:3"),
        UnderlineStyle::Dotted => out.push_str(";4:4"),
        UnderlineStyle::Dashed => out.push_str(";4:5"),
    }
    if cell.inverse {
        out.push_str(";7");
    }
    if cell.strikethrough {
        out.push_str(";9");
    }
    if cell.blink {
        out.push_str(";5");
    }
    if let Some([r, g, b]) = cell.fg {
        out.push_str(&format!(";38;2;{r};{g};{b}"));
    }
    if let Some([r, g, b]) = cell.bg {
        out.push_str(&format!(";48;2;{r};{g};{b}"));
    }
    if let Some([r, g, b]) = cell.underline_color {
        out.push_str(&format!(";58;2;{r};{g};{b}"));
    }
    out.push('m');
    out
}

fn decscusr(style: CursorStyle) -> &'static str {
    match (style.shape, style.blinks) {
        (CursorShape::Block, true) => "\x1b[1 q",
        (CursorShape::Block, false) => "\x1b[2 q",
        (CursorShape::Underline, true) => "\x1b[3 q",
        (CursorShape::Underline, false) => "\x1b[4 q",
        (CursorShape::Bar, true) => "\x1b[5 q",
        (CursorShape::Bar, false) => "\x1b[6 q",
    }
}

fn mouse_sequences(mode: MouseMode, encoding: MouseEncoding) -> &'static str {
    match (mode, encoding) {
        (MouseMode::Off, _) => "\x1b[?1000l\x1b[?1001l\x1b[?1002l\x1b[?1003l",
        (MouseMode::Click, MouseEncoding::X10) => "\x1b[?1000h",
        (MouseMode::Click, MouseEncoding::Utf8) => "\x1b[?1000h\x1b[?1005h",
        (MouseMode::Click, MouseEncoding::Sgr) => "\x1b[?1000h\x1b[?1006h",
        (MouseMode::PressRelease, MouseEncoding::X10) => "\x1b[?1001h",
        (MouseMode::PressRelease, MouseEncoding::Utf8) => "\x1b[?1001h\x1b[?1005h",
        (MouseMode::PressRelease, MouseEncoding::Sgr) => "\x1b[?1001h\x1b[?1006h",
        (MouseMode::Drag, MouseEncoding::X10) => "\x1b[?1002h",
        (MouseMode::Drag, MouseEncoding::Utf8) => "\x1b[?1002h\x1b[?1005h",
        (MouseMode::Drag, MouseEncoding::Sgr) => "\x1b[?1002h\x1b[?1006h",
        (MouseMode::Motion, MouseEncoding::X10) => "\x1b[?1003h",
        (MouseMode::Motion, MouseEncoding::Utf8) => "\x1b[?1003h\x1b[?1005h",
        (MouseMode::Motion, MouseEncoding::Sgr) => "\x1b[?1003h\x1b[?1006h",
    }
}

/// A snapshot's non-cell state, as JSON.
pub fn meta_json(meta: &ScreenMeta) -> Value {
    json!({
        "title": meta.title,
        "cwd": meta.cwd,
        "bells": meta.bells,
        "progress": meta.progress,
        "cell_pixels": meta.cell_pixels,
        "sync": meta.is_synchronized_output_enabled,
        "kitty": meta.kitty_keyboard_flags.bits(),
        "cursor_style": [cursor_shape_name(meta.cursor_style.shape), meta.cursor_style.blinks],
        "focus": meta.is_focus_reporting_enabled,
    })
}

pub fn meta_from_json(value: &Value) -> ScreenMeta {
    let cursor = value.get("cursor_style").and_then(Value::as_array);
    ScreenMeta {
        title: value
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_string),
        cwd: value.get("cwd").and_then(Value::as_str).map(str::to_string),
        bells: value
            .get("bells")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            .min(u64::from(u32::MAX)) as u32,
        progress: match value.get("progress") {
            Some(Value::Null) => Some(None),
            Some(Value::Number(number)) => number.as_f64().map(|value| Some(value as f32)),
            _ => None,
        },
        cell_pixels: value
            .get("cell_pixels")
            .and_then(Value::as_array)
            .and_then(|pair| {
                Some((
                    u16::try_from(pair.first()?.as_u64()?).ok()?,
                    u16::try_from(pair.get(1)?.as_u64()?).ok()?,
                ))
            }),
        is_synchronized_output_enabled: value.get("sync").and_then(Value::as_bool).unwrap_or(false),
        kitty_keyboard_flags: crate::kitty::KittyFlags::from_bits(
            value.get("kitty").and_then(Value::as_u64).unwrap_or(0) as u16,
        ),
        cursor_style: CursorStyle {
            shape: match cursor.and_then(|pair| pair.first()).and_then(Value::as_str) {
                Some("underline") => CursorShape::Underline,
                Some("bar") => CursorShape::Bar,
                _ => CursorShape::Block,
            },
            blinks: cursor
                .and_then(|pair| pair.get(1))
                .and_then(Value::as_bool)
                .unwrap_or(true),
        },
        is_focus_reporting_enabled: value.get("focus").and_then(Value::as_bool).unwrap_or(false),
        ..ScreenMeta::default()
    }
}

fn cursor_shape_name(shape: CursorShape) -> &'static str {
    match shape {
        CursorShape::Block => "block",
        CursorShape::Underline => "underline",
        CursorShape::Bar => "bar",
    }
}

pub fn marks_json(marks: &[PromptMark]) -> Value {
    Value::Array(
        marks
            .iter()
            .map(|mark| {
                json!({
                    "line": mark.line,
                    "kind": match mark.kind {
                        PromptKind::Prompt => "prompt",
                        PromptKind::CommandStart => "command",
                    },
                    "status": mark.status,
                    "duration_ms": mark.duration_ms,
                })
            })
            .collect(),
    )
}

pub fn marks_from_json(value: &Value) -> Vec<PromptMark> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(PromptMark {
                        line: usize::try_from(item.get("line")?.as_u64()?).ok()?,
                        kind: match item.get("kind").and_then(Value::as_str) {
                            Some("command") => PromptKind::CommandStart,
                            _ => PromptKind::Prompt,
                        },
                        status: item
                            .get("status")
                            .and_then(Value::as_i64)
                            .map(|status| status as i32),
                        duration_ms: item.get("duration_ms").and_then(Value::as_u64),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Backend name in a snapshot, so the client parses with the same engine.
pub fn backend_name(backend: Backend) -> &'static str {
    match backend {
        Backend::Builtin => "builtin",
        Backend::Alacritty => "alacritty",
        Backend::Wezterm => "wezterm",
        Backend::Ghostty => "ghostty",
    }
}

pub fn backend_from_name(name: Option<&str>) -> Backend {
    match name {
        Some("alacritty") => Backend::Alacritty,
        Some("wezterm") => Backend::Wezterm,
        Some("ghostty") => Backend::Ghostty,
        _ => Backend::Builtin,
    }
}

struct PendingAttach {
    reply: mpsc::Sender<Result<Arc<SurfaceState>, String>>,
}

/// A client of the daemon's surface protocol. One connection, one reader
/// thread, requests matched by id.
pub struct SurfaceClient {
    stream: Mutex<berth_transport::LocalStream>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, mpsc::Sender<Result<Value, String>>>>,
    attaches: Mutex<HashMap<u64, PendingAttach>>,
    surfaces: Mutex<HashMap<String, Arc<SurfaceState>>>,
    /// The live stream every attached surface has, so a reattach can drop it.
    subs: Mutex<HashMap<String, u64>>,
    token: Option<String>,
    /// Surfaces the daemon already had when this client connected. A restore
    /// must adopt them instead of closing and respawning.
    adopted: Mutex<HashSet<String>>,
    /// The program a spawn with no argv runs, from the shell's config.
    default_shell: Mutex<Vec<String>>,
    /// Automation endpoint handed to children so `berth` and hooks work.
    socket_path: Mutex<Option<String>>,
    /// The parser backend the daemon reported, after the first attach.
    backend: Mutex<Backend>,
    /// Told after output or an exit, so the window repaints.
    waker: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// The daemon's socket path, for reconnecting after a crash.
    path: std::path::PathBuf,
    /// The daemon's reported version from the connect handshake.
    daemon_version: Mutex<String>,
    /// Whether the last screen of a surface may be kept across a crash.
    scrollback_restore: AtomicBool,
    /// Starts a replacement daemon after a crash; `None` disables recovery.
    relaunch: Mutex<Option<Arc<dyn Fn() -> bool + Send + Sync>>>,
    /// The last spawn of each surface, so a crash can respawn a fresh shell
    /// at the same id and shape.
    spawn_specs: Mutex<HashMap<String, SpawnSpec>>,
    /// Surfaces recovered after a daemon crash, until the window drains them.
    recovered: Mutex<Vec<String>>,
    /// A clean shutdown must not look like a crash and start a new daemon.
    intentional_shutdown: AtomicBool,
    recovering: AtomicBool,
    connected: AtomicBool,
}

impl SurfaceClient {
    pub fn connect(path: &std::path::Path, token: Option<String>) -> std::io::Result<Arc<Self>> {
        let stream = berth_transport::connect(path)?;
        let reader = berth_transport::try_clone(&stream)?;
        let client = Arc::new(Self {
            stream: Mutex::new(stream),
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            attaches: Mutex::new(HashMap::new()),
            surfaces: Mutex::new(HashMap::new()),
            subs: Mutex::new(HashMap::new()),
            token,
            adopted: Mutex::new(HashSet::new()),
            default_shell: Mutex::new(Vec::new()),
            socket_path: Mutex::new(None),
            backend: Mutex::new(Backend::Builtin),
            waker: Mutex::new(None),
            path: path.to_path_buf(),
            daemon_version: Mutex::new(String::new()),
            scrollback_restore: AtomicBool::new(false),
            relaunch: Mutex::new(None),
            spawn_specs: Mutex::new(HashMap::new()),
            recovered: Mutex::new(Vec::new()),
            intentional_shutdown: AtomicBool::new(false),
            recovering: AtomicBool::new(false),
            connected: AtomicBool::new(true),
        });
        start_reader(&client, reader)?;
        client.handshake().map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("daemon handshake: {error}"),
            )
        })?;
        Ok(client)
    }

    fn handshake(&self) -> Result<(), String> {
        let hello = self.request(
            "hello",
            json!({
                "client_name": "berth-headless",
                "client_version": env!("CARGO_PKG_VERSION"),
                "protocol": crate::daemon::DAEMON_PROTOCOL,
            }),
        )?;
        if hello.get("app").and_then(Value::as_str) != Some("berthd") {
            return Err("not a berthd daemon".into());
        }
        let protocol = hello.get("protocol").and_then(Value::as_u64).unwrap_or(0);
        if protocol != crate::daemon::DAEMON_PROTOCOL {
            return Err(format!(
                "protocol {protocol} differs from {}; restart the daemon",
                crate::daemon::DAEMON_PROTOCOL
            ));
        }
        if let Some(version) = hello.get("version").and_then(Value::as_str) {
            *lock(&self.daemon_version) = version.to_string();
        }
        Ok(())
    }

    /// Enable or disable keeping a lost screen across a daemon crash. Off by
    /// default, matching the `scrollbackRestore` config key.
    pub fn set_scrollback_restore(&self, enabled: bool) {
        self.scrollback_restore.store(enabled, Ordering::SeqCst);
    }

    /// Ask a daemon at `path` to shut down cleanly. Used when the handshake
    /// says its protocol is too old to serve this window.
    pub fn request_shutdown_at(
        path: &std::path::Path,
        token: &Option<String>,
    ) -> Result<(), String> {
        let mut stream = berth_transport::connect(path).map_err(|e| e.to_string())?;
        let mut request = json!({"id": 1, "method": "shutdown", "params": {}});
        if let Some(token) = token {
            request["token"] = json!(token);
        }
        let line = format!("{request}\n");
        stream
            .write_all(line.as_bytes())
            .and_then(|_| stream.flush())
            .map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if berth_transport::connect(path).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Ok(())
    }

    /// Install the hook that starts a replacement daemon after a crash.
    pub fn set_relauncher(&self, relaunch: Arc<dyn Fn() -> bool + Send + Sync>) {
        *lock(&self.relaunch) = Some(relaunch);
    }

    pub fn daemon_version(&self) -> String {
        lock(&self.daemon_version).clone()
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// Surfaces that were respawned as fresh shells after a daemon crash.
    pub fn take_recovered(&self) -> Vec<String> {
        std::mem::take(&mut *lock(&self.recovered))
    }

    /// Install the repaint hook the window passes to a local host.
    pub fn set_waker(&self, waker: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.waker) = Some(waker);
    }

    fn wake(&self) {
        if let Some(waker) = lock(&self.waker).clone() {
            waker();
        }
    }

    /// The program a spawn with an empty argv runs.
    pub fn set_default_shell(&self, argv: Vec<String>) {
        *lock(&self.default_shell) = argv;
    }

    /// The automation endpoint children inherit, so `berth` and hooks work.
    pub fn set_transport(&self, socket_path: Option<String>) {
        *lock(&self.socket_path) = socket_path;
    }

    /// Everything the daemon already runs belongs to a previous window. A
    /// restore adopts these ids instead of closing their PTYs.
    pub fn adopt_existing(&self) {
        let Ok(listed) = self.request("list", json!({})) else {
            return;
        };
        let mut adopted = lock(&self.adopted);
        for surface in listed
            .get("surfaces")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = surface.get("surface_id").and_then(Value::as_str) {
                adopted.insert(id.to_string());
            }
        }
    }

    /// Live surfaces the daemon had at connect, for diagnostics and cleanup.
    pub fn adopted(&self) -> Vec<String> {
        lock(&self.adopted).iter().cloned().collect()
    }

    /// The restore is over: a later close must really close the surface.
    pub fn release_adoptions(&self) {
        lock(&self.adopted).clear();
    }

    fn surface_or(&self, surface_id: &str) -> Result<Arc<SurfaceState>, String> {
        self.surface(surface_id)
            .ok_or_else(|| format!("no surface {surface_id}"))
    }

    pub fn view(&self, surface_id: &str) -> Result<ScreenView, String> {
        Ok(self.surface_or(surface_id)?.screen_view())
    }

    pub fn meta(&self, surface_id: &str) -> Result<ScreenMeta, String> {
        Ok(self.surface_or(surface_id)?.screen_meta())
    }

    pub fn take_meta_requests(&self, surface_id: &str) -> Result<ScreenMeta, String> {
        Ok(self.surface_or(surface_id)?.take_screen_meta_requests())
    }

    pub fn take_output(&self, surface_id: &str) -> Result<String, String> {
        Ok(self.surface_or(surface_id)?.take_output())
    }

    pub fn is_alive(&self, surface_id: &str) -> bool {
        self.surface(surface_id)
            .map(|state| state.is_alive())
            .unwrap_or(false)
    }

    pub fn set_scrollback(&self, surface_id: &str, rows: usize) -> Result<usize, String> {
        Ok(self.surface_or(surface_id)?.set_scrollback(rows))
    }

    pub fn reset_scrollback(&self, surface_id: &str) -> Result<(), String> {
        self.surface_or(surface_id)?.reset_scrollback();
        Ok(())
    }

    pub fn has_prompt_marks(&self, surface_id: &str) -> bool {
        self.surface(surface_id)
            .map(|state| state.has_prompt_marks())
            .unwrap_or(false)
    }

    pub fn prompt_lines(&self, surface_id: &str) -> Result<Vec<usize>, String> {
        Ok(self.surface_or(surface_id)?.prompt_lines())
    }

    pub fn prompt_mark_at(
        &self,
        surface_id: &str,
        line: usize,
    ) -> Result<Option<PromptMark>, String> {
        Ok(self.surface_or(surface_id)?.prompt_mark_at(line))
    }

    pub fn line_text(&self, surface_id: &str, row: u16) -> Result<String, String> {
        Ok(self.surface_or(surface_id)?.line_text(row))
    }

    pub fn contents_between(
        &self,
        surface_id: &str,
        start_row: u16,
        start_col: u16,
        end_row: u16,
        end_col: u16,
    ) -> Result<String, String> {
        Ok(self
            .surface_or(surface_id)?
            .contents_between(start_row, start_col, end_row, end_col))
    }

    pub fn is_focus_reporting(&self, surface_id: &str) -> Result<bool, String> {
        Ok(self
            .surface_or(surface_id)?
            .screen_meta()
            .is_focus_reporting_enabled)
    }

    pub fn backend(&self) -> Backend {
        *lock(&self.backend)
    }

    /// Spawn in the daemon and attach before returning, so a restore's next
    /// call always has a screen to paint.
    pub fn spawn_surface(&self, req: SpawnRequest) -> Result<Spawned, String> {
        let surface_id = req
            .env
            .iter()
            .find(|(key, _)| key == "BERTH_SURFACE_ID")
            .map(|(_, value)| value.clone())
            .ok_or("spawn request is missing BERTH_SURFACE_ID")?;
        let mut env = req.env.clone();
        if let Some(path) = lock(&self.socket_path).clone() {
            env.retain(|(key, _)| key != "BERTH_SOCKET_PATH");
            env.push(("BERTH_SOCKET_PATH".into(), path));
        }
        let argv = if req.argv.is_empty() {
            lock(&self.default_shell).clone()
        } else {
            req.argv.clone()
        };
        lock(&self.spawn_specs).insert(
            surface_id.clone(),
            SpawnSpec {
                cwd: req.cwd.clone(),
                env: env.clone(),
                cols: req.cols,
                rows: req.rows,
            },
        );
        let mut restore_text = req.restore_text.clone();
        let scrollback_restore = self.scrollback_restore.load(Ordering::SeqCst);
        let clean_shutdown_screen = if scrollback_restore && restore_text.is_none() {
            self.request("peek_last_screen", json!({"surface_id": surface_id}))
                .ok()
                .and_then(|saved| {
                    saved
                        .get("text")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
        } else {
            None
        };
        if let Some(text) = clean_shutdown_screen {
            let recovered = recovery_screen(&text);
            if !recovered.is_empty() {
                restore_text = Some(recovered);
            }
        }
        let spawned = self.request(
            "spawn",
            json!({
                "surface_id": surface_id,
                "argv": argv,
                "cwd": req.cwd,
                "env": env,
                "cols": req.cols,
                "rows": req.rows,
                "restore_text": restore_text,
            }),
        )?;
        if scrollback_restore {
            let _ = self.request("take_last_screen", json!({"surface_id": surface_id}));
        }
        let state = self.ensure_attached(&surface_id)?;
        let view = state.screen_view();
        let pid = spawned.get("pid").and_then(Value::as_u64).unwrap_or(0) as u32;
        let tty = spawned
            .get("tty")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        Ok(Spawned {
            pid,
            tty,
            cols: view.cols,
            rows: view.rows,
        })
    }

    fn ensure_attached(&self, surface_id: &str) -> Result<Arc<SurfaceState>, String> {
        if let Some(state) = self.surface(surface_id) {
            return Ok(state);
        }
        let remote = self.attach(surface_id)?;
        Ok(remote.state)
    }

    pub fn send_bytes(&self, surface_id: &str, bytes: &[u8]) -> Result<(), String> {
        self.write(surface_id, bytes)
    }

    pub fn send_key_event(
        &self,
        surface_id: &str,
        input: &crate::keys::KeyInput<'_>,
    ) -> Result<(), String> {
        let flags = self
            .surface_or(surface_id)?
            .screen_meta()
            .kitty_keyboard_flags;
        let bytes = crate::keys::encode_with_flags(input, flags);
        if bytes.is_empty() {
            return Ok(());
        }
        self.write(surface_id, &bytes)
    }

    pub fn send_key(&self, surface_id: &str, key: &str, mods: &[String]) -> Result<(), String> {
        self.send_key_event(surface_id, &crate::keys::KeyInput::press(key, mods))
    }

    pub fn resize_pixels(
        &self,
        surface_id: &str,
        cols: u16,
        rows: u16,
        pixels: Option<(u32, u32)>,
    ) -> Result<(), String> {
        let mut params = json!({"surface_id": surface_id, "cols": cols, "rows": rows});
        if let Some((width, height)) = pixels {
            params["pixel_width"] = json!(width);
            params["pixel_height"] = json!(height);
        }
        self.request("resize", params)?;
        // A row-only change does not reflow, so the local grid can resize in
        // place. A column change reflowed in the daemon, which the client
        // cannot reproduce from its old grid, so it takes a fresh snapshot.
        let state = self.surface(surface_id);
        let needs_reattach = state
            .as_ref()
            .map(|state| state.size().1 != cols)
            .unwrap_or(true);
        if needs_reattach {
            self.attach(surface_id)?;
        } else if let Some(state) = state {
            state.resize(rows, cols);
        }
        Ok(())
    }

    pub fn read_scoped(
        &self,
        surface_id: &str,
        scope: ReadScope,
        max_bytes: usize,
    ) -> Result<Readback, String> {
        let result = self.request(
            "read_text",
            json!({
                "surface_id": surface_id,
                "scope": match scope {
                    ReadScope::Screen => "screen",
                    ReadScope::Scrollback => "scrollback",
                },
                "max_bytes": max_bytes,
            }),
        )?;
        Ok(Readback {
            text: result
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            truncated: result
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }

    /// All history, oldest first, paged so one response cannot approach the
    /// connection cap.
    pub fn scrollback_lines(&self, surface_id: &str) -> Result<Vec<String>, String> {
        const PAGE: usize = 2000;
        let mut all = Vec::new();
        loop {
            let result = self.request(
                "scrollback",
                json!({"surface_id": surface_id, "from": all.len(), "rows": PAGE}),
            )?;
            let total = result.get("total").and_then(Value::as_u64).unwrap_or(0) as usize;
            let page: Vec<String> = result
                .get("lines")
                .and_then(Value::as_array)
                .map(|lines| {
                    lines
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let got = page.len();
            all.extend(page);
            if got == 0 || all.len() >= total {
                return Ok(all);
            }
        }
    }

    pub fn pid_info(&self, surface_id: &str) -> Result<PidInfo, String> {
        let result = self.request("pid_info", json!({"surface_id": surface_id}))?;
        Ok(PidInfo {
            pid: result
                .get("pid")
                .and_then(Value::as_u64)
                .and_then(|pid| u32::try_from(pid).ok()),
            comm: result
                .get("comm")
                .and_then(Value::as_str)
                .map(str::to_string),
            argv: result
                .get("argv")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default(),
        })
    }

    /// One request/response round trip.
    pub fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        lock(&self.pending).insert(id, tx);
        let mut frame = json!({"id": id, "method": method, "params": params});
        if let Some(token) = &self.token {
            frame["token"] = json!(token);
        }
        let line = format!("{frame}\n");
        {
            let mut stream = lock(&self.stream);
            if let Err(error) = stream
                .write_all(line.as_bytes())
                .and_then(|_| stream.flush())
            {
                lock(&self.pending).remove(&id);
                return Err(format!("write: {error}"));
            }
        }
        match rx.recv_timeout(REQUEST_TIMEOUT) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => Err(error),
            Err(_) => {
                lock(&self.pending).remove(&id);
                Err(format!("no response to {method}"))
            }
        }
    }

    pub fn spawn(
        &self,
        surface_id: &str,
        argv: &[String],
        cwd: Option<&str>,
        env: &[(String, String)],
        cols: u16,
        rows: u16,
    ) -> Result<Value, String> {
        self.request(
            "spawn",
            json!({
                "surface_id": surface_id,
                "argv": argv,
                "cwd": cwd,
                "env": env,
                "cols": cols,
                "rows": rows,
            }),
        )
    }

    /// Attach to a live surface and return a locally parsed view of it.
    pub fn attach(&self, surface_id: &str) -> Result<RemoteSurface, String> {
        // One subscription per surface per client. Reattaching detaches the old
        // one first, or the daemon would stream every chunk twice.
        let needs_history = self.surface(surface_id).is_none();
        if let Some(previous) = lock(&self.subs).remove(surface_id) {
            let _ = self.request(
                "detach",
                json!({"surface_id": surface_id, "sub_id": previous}),
            );
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        lock(&self.attaches).insert(id, PendingAttach { reply: tx });
        let line = format!(
            "{}\n",
            json!({
                "id": id,
                "method": "attach",
                "params": {"surface_id": surface_id, "history": needs_history},
                "token": self.token,
            })
        );
        {
            let mut stream = lock(&self.stream);
            if let Err(error) = stream
                .write_all(line.as_bytes())
                .and_then(|_| stream.flush())
            {
                lock(&self.attaches).remove(&id);
                return Err(format!("write: {error}"));
            }
        }
        match rx.recv_timeout(REQUEST_TIMEOUT) {
            Ok(Ok(state)) => Ok(RemoteSurface {
                id: surface_id.to_string(),
                state,
            }),
            Ok(Err(error)) => Err(error),
            Err(_) => {
                lock(&self.attaches).remove(&id);
                Err(format!("no response to attach {surface_id}"))
            }
        }
    }

    pub fn write(&self, surface_id: &str, bytes: &[u8]) -> Result<(), String> {
        self.request(
            "write",
            json!({"surface_id": surface_id, "data": base64_encode(bytes)}),
        )
        .map(|_| ())
    }

    pub fn resize(&self, surface_id: &str, cols: u16, rows: u16) -> Result<(), String> {
        self.resize_pixels(surface_id, cols, rows, None)
    }

    pub fn read_text(&self, surface_id: &str, scrollback: bool) -> Result<String, String> {
        let result = self.request(
            "read_text",
            json!({
                "surface_id": surface_id,
                "scope": if scrollback { "scrollback" } else { "screen" },
            }),
        )?;
        Ok(result
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    pub fn scrollback(
        &self,
        surface_id: &str,
        from: usize,
        rows: usize,
    ) -> Result<Vec<String>, String> {
        let result = self.request(
            "scrollback",
            json!({"surface_id": surface_id, "from": from, "rows": rows}),
        )?;
        Ok(result
            .get("lines")
            .and_then(Value::as_array)
            .map(|lines| {
                lines
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default())
    }

    /// The daemon's canonical view of a surface, for parity checks.
    pub fn digest(&self, surface_id: &str) -> Result<String, String> {
        let result = self.request("digest", json!({"surface_id": surface_id}))?;
        Ok(result
            .get("digest")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }

    pub fn list(&self) -> Result<Value, String> {
        self.request("list", json!({}))
    }

    pub fn close_surface(&self, surface_id: &str) -> Result<(), String> {
        // A restore closes every saved surface before it respawns it. The ids
        // the daemon already had are adopted, so their PTYs stay alive and the
        // respawn attaches to them instead.
        if lock(&self.adopted).remove(surface_id) {
            return Ok(());
        }
        self.request("close", json!({"surface_id": surface_id}))?;
        lock(&self.surfaces).remove(surface_id);
        lock(&self.subs).remove(surface_id);
        Ok(())
    }

    pub fn shutdown(&self) -> Result<(), String> {
        self.intentional_shutdown.store(true, Ordering::SeqCst);
        let result = self.request("shutdown", json!({})).map(|_| ());
        if result.is_err() {
            self.intentional_shutdown.store(false, Ordering::SeqCst);
        }
        result
    }

    /// Reconnect to a replacement daemon and respawn every previously live
    /// surface as a fresh shell, never the agent command that was running.
    fn recover(self: &Arc<Self>) -> Result<(), String> {
        let relaunch = lock(&self.relaunch)
            .clone()
            .ok_or_else(|| "no daemon relauncher".to_string())?;
        if !relaunch() {
            return Err("could not start a replacement berthd".into());
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let stream = loop {
            match berth_transport::connect(&self.path) {
                Ok(stream) => break stream,
                Err(error) if Instant::now() < deadline => {
                    let _ = error;
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(error) => return Err(format!("reconnect: {error}")),
            }
        };
        let reader = berth_transport::try_clone(&stream).map_err(|e| e.to_string())?;
        *lock(&self.stream) = stream;
        start_reader(self, reader).map_err(|e| e.to_string())?;
        self.handshake()?;
        self.connected.store(true, Ordering::SeqCst);
        // A dropped connection (for example a lagging attach stream closed by
        // the daemon) leaves the daemon and its PTYs alive. In that case this
        // is a resync: reattach the existing surfaces without respawning or
        // reporting a crash. Only ids the daemon no longer lists are respawned.
        let live_ids: HashSet<String> = self
            .request("list", json!({}))
            .ok()
            .and_then(|listed| {
                listed
                    .get("surfaces")
                    .and_then(Value::as_array)
                    .map(|surfaces| {
                        surfaces
                            .iter()
                            .filter(|surface| {
                                surface
                                    .get("alive")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false)
                            })
                            .filter_map(|surface| surface.get("surface_id").and_then(Value::as_str))
                            .map(str::to_string)
                            .collect()
                    })
            })
            .unwrap_or_default();
        let ids: Vec<String> = lock(&self.spawn_specs).keys().cloned().collect();
        for surface_id in ids {
            let Some(spec) = lock(&self.spawn_specs).get(&surface_id).cloned() else {
                continue;
            };
            let old = lock(&self.surfaces).remove(&surface_id);
            lock(&self.subs).remove(&surface_id);
            if live_ids.contains(&surface_id) {
                if let Err(error) = self.attach(&surface_id) {
                    eprintln!("berthd recovery: reattach {surface_id}: {error}");
                }
                continue;
            }
            let Some(old) = old else { continue };
            if !old.is_alive() {
                continue;
            }
            let restore = if self.scrollback_restore.load(Ordering::SeqCst) {
                state_visible_text(&old)
                    .map(|text| recovery_screen(&text))
                    .filter(|text| !text.is_empty())
            } else {
                None
            };
            let argv = lock(&self.default_shell).clone();
            let env = spec.env_json_without_agent();
            let mut request = json!({
                "surface_id": surface_id,
                "argv": argv,
                "cwd": spec.cwd,
                "env": env,
                "cols": spec.cols,
                "rows": spec.rows,
            });
            if let Some(text) = restore {
                request["restore_text"] = json!(text);
            }
            match self.request("spawn", request) {
                Ok(_) => {
                    if let Err(error) = self.attach(&surface_id) {
                        eprintln!("berthd recovery: attach {surface_id}: {error}");
                    }
                }
                Err(error) => {
                    eprintln!("berthd recovery: respawn {surface_id}: {error}");
                    continue;
                }
            }
            lock(&self.recovered).push(surface_id);
        }
        self.wake();
        Ok(())
    }

    fn maybe_recover(self: &Arc<Self>) {
        if lock(&self.relaunch).is_none() || self.intentional_shutdown.load(Ordering::SeqCst) {
            return;
        }
        if self.recovering.swap(true, Ordering::SeqCst) {
            return;
        }
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("berth-daemon-recover".into())
            .spawn(move || {
                let Some(client) = weak.upgrade() else {
                    return;
                };
                let mut last_error = String::new();
                let mut recovered = false;
                for attempt in 0..5 {
                    match client.recover() {
                        Ok(()) => {
                            recovered = true;
                            break;
                        }
                        Err(error) => {
                            last_error = error;
                            std::thread::sleep(Duration::from_millis(100 * (attempt + 1)));
                        }
                    }
                }
                client.recovering.store(false, Ordering::SeqCst);
                if recovered {
                    eprintln!("berthd recovered after a daemon stop");
                } else {
                    eprintln!("berthd recovery failed: {last_error}");
                    client.wake();
                }
            });
    }

    fn surface(&self, surface_id: &str) -> Option<Arc<SurfaceState>> {
        lock(&self.surfaces).get(surface_id).cloned()
    }
}

/// A live surface seen from another process.
pub struct RemoteSurface {
    pub id: String,
    state: Arc<SurfaceState>,
}

impl RemoteSurface {
    pub fn screen_view(&self) -> ScreenView {
        self.state.screen_view()
    }

    /// Identical to the daemon's digest when attach reconstructed the screen.
    pub fn digest(&self) -> String {
        screen_digest(&self.screen_view())
    }

    pub fn is_alive(&self) -> bool {
        self.state.is_alive()
    }
}

fn start_reader(
    client: &Arc<SurfaceClient>,
    reader: berth_transport::LocalStream,
) -> std::io::Result<()> {
    let weak = Arc::downgrade(client);
    std::thread::Builder::new()
        .name("berth-attach-reader".into())
        .spawn(move || read_loop(reader, weak))
        .map(|_| ())
}

fn read_loop(reader: berth_transport::LocalStream, client: std::sync::Weak<SurfaceClient>) {
    let mut framer = berth_transport::Framer::new(berth_transport::MAX_LINE_BYTES);
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let read = match (&reader).read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let framed = framer.append(&buffer[..read]);
        if framed.oversized {
            break;
        }
        let Some(client) = client.upgrade() else {
            return;
        };
        for line in framed.lines {
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(id) = value.get("id").and_then(Value::as_u64) {
                if let Some(attach) = lock(&client.attaches).remove(&id) {
                    let _ = attach.reply.send(attach_result(&client, &value));
                    continue;
                }
                if let Some(reply) = lock(&client.pending).remove(&id) {
                    let _ = reply.send(response_result(&value));
                }
                continue;
            }
            route_event(&client, &value);
        }
    }
    let client = match client.upgrade() {
        Some(client) => client,
        None => return,
    };
    for (_, reply) in lock(&client.pending).drain() {
        let _ = reply.send(Err("daemon disconnected".into()));
    }
    for (_, attach) in lock(&client.attaches).drain() {
        let _ = attach.reply.send(Err("daemon disconnected".into()));
    }
    client.connected.store(false, Ordering::SeqCst);
    client.maybe_recover();
    client.wake();
}

fn response_result(value: &Value) -> Result<Value, String> {
    if value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        Ok(value.get("result").cloned().unwrap_or(Value::Null))
    } else {
        let error = value.get("error");
        let code = error
            .and_then(|error| error.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("internal");
        let message = error
            .and_then(|error| error.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("daemon error");
        // Keep the code so the host can answer the core with the same class.
        Err(format!("{code}: {message}"))
    }
}

fn attach_result(client: &Arc<SurfaceClient>, value: &Value) -> Result<Arc<SurfaceState>, String> {
    let result = response_result(value)?;
    let surface_id = result
        .get("surface_id")
        .and_then(Value::as_str)
        .ok_or("attach response has no surface_id")?
        .to_string();
    let cols = result.get("cols").and_then(Value::as_u64).unwrap_or(80) as u16;
    let rows = result.get("rows").and_then(Value::as_u64).unwrap_or(24) as u16;
    let backend = backend_from_name(result.get("backend").and_then(Value::as_str));
    *lock(&client.backend) = backend;
    let scrollback = result
        .get("scrollback_capacity")
        .and_then(Value::as_u64)
        .unwrap_or(crate::DEFAULT_SCROLLBACK as u64) as usize;
    let state = SurfaceState::client(backend, cols, rows, scrollback, true);
    // History is replayed before the screen, so a scroll-up and copy mode have
    // the daemon's lines at the same absolute numbers. A reattach reuses the
    // previous grid's history instead of paying for the transfer again.
    let history = result
        .get("history")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            lock(&client.surfaces)
                .get(&surface_id)
                .map(|previous| previous.scrollback_lines().join("\r\n"))
        });
    if let Some(history) = &history {
        state.process(history.as_bytes());
    }
    if let Some(repaint) = result.get("repaint").and_then(Value::as_str) {
        state.feed(repaint.as_bytes());
        state.discard_responses();
    }
    if let Some(meta) = result.get("meta") {
        state.apply_meta(&meta_from_json(meta));
    }
    if let Some(marks) = result.get("marks") {
        // With the history replayed the marks keep the daemon's absolute
        // lines. A screen-only attach has to rebase them to the visible rows.
        let shift = if history.is_some() {
            0
        } else {
            result
                .get("scrollback_len")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize
        };
        let marks: Vec<_> = marks_from_json(marks)
            .into_iter()
            .filter(|mark| mark.line >= shift)
            .map(|mark| PromptMark {
                line: mark.line - shift,
                ..mark
            })
            .collect();
        state.restore_marks(&marks);
    }
    if !result.get("alive").and_then(Value::as_bool).unwrap_or(true) {
        state.mark_exited();
    }
    if let Some(subscription) = result.get("sub_id").and_then(Value::as_u64) {
        lock(&client.subs).insert(surface_id.clone(), subscription);
    }
    lock(&client.surfaces).insert(surface_id, Arc::clone(&state));
    Ok(state)
}

fn route_event(client: &Arc<SurfaceClient>, value: &Value) {
    let Some(event) = value.get("event").and_then(Value::as_str) else {
        return;
    };
    let surface_id = value
        .get("surface_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Some(state) = client.surface(surface_id) else {
        return;
    };
    match event {
        "output" => {
            if let Some(bytes) = value
                .get("data")
                .and_then(Value::as_str)
                .and_then(|data| crate::decode_base64_bytes(data.as_bytes()))
            {
                state.feed(&bytes);
                state.discard_responses();
                client.wake();
            }
        }
        "exit" => {
            state.mark_exited();
            client.wake();
        }
        _ => {}
    }
}
