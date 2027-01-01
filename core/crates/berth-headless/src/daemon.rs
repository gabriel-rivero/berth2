//! `berthd`: the surface server that owns PTYs.
//!
//! The daemon is the `SurfaceOps` layer across a socket: spawn, write, resize,
//! read back, and attach. A shell keeps the domain state and renders a surface
//! by attaching; the terminal keeps running when that shell exits.
//!
//! Key exports: [`Options`], [`run`].

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use berth_core::{CoreError, ErrorCode, ReadScope, SpawnRequest, SurfaceOps};
use berth_server::SocketMode;
use serde_json::{Value, json};

use crate::attach::{backend_name, base64_encode, marks_json, meta_json, repaint};
use crate::{PtyHost, SurfaceEvent, SurfaceSink};

/// Bytes a connection may have queued before its stream is cut. Matches the
/// automation server's outbound cap (docs/03-protocol.md §1).
pub const MAX_PENDING_BYTES: usize = 4 << 20;

/// The daemon wire protocol, shared with clients that check the `hello`
/// handshake.
pub use berth_core::protocol::DAEMON_PROTOCOL;

#[cfg(unix)]
static SIGNAL_STOP: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_signal(_signal: libc::c_int) {
    SIGNAL_STOP.store(true, Ordering::SeqCst);
}

/// Where the last screen of each live surface is kept across a clean daemon
/// shutdown (system reboot, explicit `shutdown`).
pub fn last_screens_path() -> Option<PathBuf> {
    berth_core::paths::data_dir().map(|dir| dir.join("last-screens.json"))
}

/// Read the saved last screens from disk. A corrupt or missing file is empty.
fn load_saved_screens() -> HashMap<String, Value> {
    let Some(path) = last_screens_path() else {
        return HashMap::new();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return HashMap::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return HashMap::new();
    };
    value
        .get("surfaces")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .filter(|(_, v)| v.get("text").and_then(Value::as_str).is_some())
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        })
        .unwrap_or_default()
}

fn write_saved_screens(screens: &HashMap<String, Value>) {
    let Some(path) = last_screens_path() else {
        return;
    };
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let map: serde_json::Map<String, Value> = screens
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let body = json!({"version": 1, "surfaces": map});
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    let written = {
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)
                .and_then(|mut file| file.write_all(body.to_string().as_bytes()))
                .is_ok()
        }
        #[cfg(not(unix))]
        {
            std::fs::write(&tmp, body.to_string()).is_ok()
        }
    };
    if written {
        #[cfg(windows)]
        if path.exists() {
            let _ = std::fs::remove_file(&path);
        }
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// The encoded visible screen of one live surface, or `None` when it is not
/// worth keeping (dead, alternate screen, or blank).
fn capture_surface(state: &crate::SurfaceState) -> Option<Value> {
    if !state.is_alive() {
        return None;
    }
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
    let captured = berth_core::scrollback::capture(&raw, berth_core::scrollback::MAX_BYTES);
    if captured.is_empty() {
        return None;
    }
    Some(json!({
        "text": captured,
        "cols": view.cols,
        "rows": view.rows,
        "saved_ms": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    }))
}

fn save_live_screens(host: &PtyHost, saved: &mut HashMap<String, Value>) {
    for (surface_id, _pid, _rows, _cols, _alive) in host.surface_list() {
        let Ok(state) = host.surface_state(&surface_id) else {
            continue;
        };
        if let Some(entry) = capture_surface(&state) {
            saved.insert(surface_id, entry);
        }
    }
    write_saved_screens(saved);
}

pub struct Options {
    pub socket: PathBuf,
    pub mode: SocketMode,
    /// Token required in `local` mode. `None` leaves every method denied
    /// except `hello` and `ping`.
    pub token: Option<String>,
    pub scrollback: usize,
    pub graphics: bool,
    pub backend: crate::engine::Backend,
    /// Save the last screen of each live surface on clean shutdown. Only set
    /// when the window's opt-in `scrollbackRestore` is on.
    pub save_screens: bool,
}

/// Hold an exclusive lock for the daemon's lifetime. A second instance exits
/// without unbinding the first one's socket.
fn instance_lock() -> std::io::Result<std::fs::File> {
    let path = berth_core::paths::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("berthd.lock");
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)?;
        use std::os::unix::io::AsRawFd;
        // SAFETY: the descriptor is valid for the call.
        let held = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if held != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .share_mode(0)
            .open(&path)
    }
}

/// Bind the socket and serve until the process is killed.
pub fn run(options: Options) -> std::io::Result<()> {
    let _lock = match instance_lock() {
        Ok(file) => file,
        Err(error) => {
            // Another daemon owns this user's terminals; the caller connects.
            println!("berthd: already running ({error})");
            return Ok(());
        }
    };
    let host = Arc::new(PtyHost::with_engine(
        options.backend,
        options.scrollback,
        options.graphics,
    ));
    let listener = berth_transport::bind(&options.socket)?;
    let saved_screens = Arc::new(Mutex::new(if options.save_screens {
        load_saved_screens()
    } else {
        HashMap::new()
    }));
    let shutdown = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    unsafe {
        libc::signal(
            libc::SIGTERM,
            handle_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGHUP,
            handle_signal as *const () as libc::sighandler_t,
        );
    }
    {
        let host = Arc::clone(&host);
        let saved_screens = Arc::clone(&saved_screens);
        let shutdown = Arc::clone(&shutdown);
        #[cfg(unix)]
        let socket = options.socket.clone();
        let save_screens = options.save_screens;
        thread::Builder::new()
            .name("berthd-shutdown".into())
            .spawn(move || {
                loop {
                    thread::sleep(std::time::Duration::from_millis(50));
                    #[cfg(unix)]
                    let signal = SIGNAL_STOP.swap(false, Ordering::SeqCst);
                    #[cfg(not(unix))]
                    let signal = false;
                    if signal || shutdown.load(Ordering::SeqCst) {
                        // Give a queued `shutdown` response a moment to flush.
                        thread::sleep(std::time::Duration::from_millis(100));
                        if save_screens {
                            let mut screens =
                                saved_screens.lock().unwrap_or_else(|p| p.into_inner());
                            save_live_screens(&host, &mut screens);
                        }
                        #[cfg(unix)]
                        let _ = std::fs::remove_file(&socket);
                        std::process::exit(0);
                    }
                }
            })
            .ok();
    }
    println!("socket: {}", options.socket.display());
    println!("ready");
    let token = Arc::new(options.token.clone());
    // Subscription ids are minted here, never by a client: an id a client chose
    // could name another connection's stream and detach it.
    let next_sub = Arc::new(AtomicU64::new(1));
    for stream in berth_transport::incoming(&listener) {
        let Ok(stream) = stream else { continue };
        // The user identity is the first gate; the token is the second. A
        // daemon that hands terminals to another user's process is worse than
        // no daemon, so a peer the platform will not identify is a refusal.
        match berth_transport::peer_is_same_user(&stream) {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                eprintln!("berthd: peer credentials: {error}");
                continue;
            }
        }
        let host = Arc::clone(&host);
        let token = Arc::clone(&token);
        let next_sub = Arc::clone(&next_sub);
        let saved_screens = Arc::clone(&saved_screens);
        let shutdown = Arc::clone(&shutdown);
        let mode = options.mode;
        thread::Builder::new()
            .name("berthd-connection".into())
            .spawn(move || {
                connection(stream, host, token, mode, next_sub, saved_screens, shutdown)
            })?;
    }
    Ok(())
}

fn connection(
    stream: berth_transport::LocalStream,
    host: Arc<PtyHost>,
    token: Arc<Option<String>>,
    mode: SocketMode,
    next_sub: Arc<AtomicU64>,
    saved_screens: Arc<Mutex<HashMap<String, Value>>>,
    shutdown: Arc<AtomicBool>,
) {
    let owned: Mutex<HashMap<u64, String>> = Mutex::new(HashMap::new());
    let Ok(writer) = berth_transport::try_clone(&stream) else {
        return;
    };
    let (tx, rx) = mpsc::channel::<Frame>();
    let pending = Arc::new(AtomicUsize::new(0));
    let open = Arc::new(AtomicBool::new(true));
    let out = Arc::new(Out {
        tx,
        pending: Arc::clone(&pending),
        open: Arc::clone(&open),
    });
    thread::Builder::new()
        .name("berthd-writer".into())
        .spawn(move || writer_loop(writer, rx, pending, open))
        .ok();
    let mut framer = berth_transport::Framer::new(berth_transport::MAX_LINE_BYTES);
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let read = match (&stream).read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let framed = framer.append(&buffer[..read]);
        if framed.oversized {
            out.send(error(
                Value::Null,
                ErrorCode::PayloadTooLarge,
                "request line too long",
            ));
            break;
        }
        for line in framed.lines {
            let request: Value = match serde_json::from_str(&line) {
                Ok(value) => value,
                Err(_) => {
                    out.send(error(Value::Null, ErrorCode::BadRequest, "invalid JSON"));
                    continue;
                }
            };
            handle(
                &out,
                &host,
                &token,
                mode,
                request,
                &next_sub,
                &owned,
                &saved_screens,
                &shutdown,
            );
            if !out.is_open() {
                break;
            }
        }
        if !out.is_open() {
            break;
        }
    }
    // The connection is gone: drop its streams so the surface's subscriber
    // list does not grow with every window restart.
    for (subscription, surface) in owned.into_inner().unwrap_or_default() {
        if let Ok(state) = host.surface_state(&surface) {
            state.detach(subscription);
        }
    }
}

fn writer_loop(
    stream: berth_transport::LocalStream,
    rx: mpsc::Receiver<Frame>,
    pending: Arc<AtomicUsize>,
    open: Arc<AtomicBool>,
) {
    for frame in rx {
        let line = match frame {
            Frame::Line(line) => line,
            Frame::Close => break,
        };
        let bytes = format!("{line}\n");
        if (&stream)
            .write_all(bytes.as_bytes())
            .and_then(|_| (&stream).flush())
            .is_err()
        {
            break;
        }
        pending.fetch_sub(bytes.len(), Ordering::Relaxed);
    }
    open.store(false, Ordering::Relaxed);
}

#[derive(Clone)]
struct Out {
    tx: mpsc::Sender<Frame>,
    pending: Arc<AtomicUsize>,
    open: Arc<AtomicBool>,
}

enum Frame {
    Line(String),
    /// The connection fell too far behind; close it so the client reattaches.
    Close,
}

impl Out {
    fn is_open(&self) -> bool {
        self.open.load(Ordering::Relaxed)
    }

    fn send(&self, value: Value) {
        if !self.is_open() {
            return;
        }
        let line = value.to_string();
        let size = line.len() + 1;
        let total = self.pending.fetch_add(size, Ordering::Relaxed) + size;
        if total > MAX_PENDING_BYTES {
            self.pending.fetch_sub(size, Ordering::Relaxed);
            self.close();
            return;
        }
        if self.tx.send(Frame::Line(line)).is_err() {
            self.close();
        }
    }

    /// Stop the connection. Its reader sees the closed socket and ends.
    fn close(&self) {
        self.open.store(false, Ordering::Relaxed);
        let _ = self.tx.send(Frame::Close);
    }

    /// Queue terminal output. Returns false when the connection is too far
    /// behind; the attach then stops streaming and the socket is closed.
    fn stream(&self, value: Value) -> bool {
        if !self.is_open() {
            return false;
        }
        let line = value.to_string();
        let size = line.len() + 1;
        let total = self.pending.fetch_add(size, Ordering::Relaxed) + size;
        if total > MAX_PENDING_BYTES {
            self.pending.fetch_sub(size, Ordering::Relaxed);
            self.close();
            return false;
        }
        self.tx.send(Frame::Line(line)).is_ok()
    }
}

#[allow(clippy::too_many_arguments)]
fn handle(
    out: &Arc<Out>,
    host: &Arc<PtyHost>,
    token: &Option<String>,
    mode: SocketMode,
    request: Value,
    next_sub: &AtomicU64,
    owned: &Mutex<HashMap<u64, String>>,
    saved_screens: &Mutex<HashMap<String, Value>>,
    shutdown: &AtomicBool,
) {
    let id = request.get("id").cloned().unwrap_or(Value::Null);
    let method = request
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let params = request.get("params").cloned().unwrap_or_else(|| json!({}));
    if method.is_empty() {
        out.send(error(id, ErrorCode::BadRequest, "missing method"));
        return;
    }
    if method != "hello" && method != "ping" {
        let presented = request
            .get("token")
            .and_then(Value::as_str)
            .or_else(|| params.get("token").and_then(Value::as_str));
        let allowed = match mode {
            SocketMode::Trusted => true,
            SocketMode::Local => match (token.as_deref(), presented) {
                (Some(expected), Some(given)) => {
                    berth_server::auth::constant_time_eq(expected, given)
                }
                _ => false,
            },
            SocketMode::Off => false,
        };
        if !allowed {
            out.send(error(
                id,
                ErrorCode::PermissionDenied,
                format!("token required for {method}"),
            ));
            return;
        }
    }

    let result = match method.as_str() {
        "hello" => {
            if let Some(protocol) = params.get("protocol").and_then(Value::as_u64)
                && protocol != DAEMON_PROTOCOL
            {
                Err(CoreError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "protocol {protocol} is not supported; this daemon speaks {DAEMON_PROTOCOL}"
                    ),
                ))
            } else {
                Ok(Some(json!({
                    "protocol": DAEMON_PROTOCOL,
                    "app": "berthd",
                    "version": env!("CARGO_PKG_VERSION"),
                })))
            }
        }
        "ping" => Ok(Some(json!({"pong": true}))),
        "spawn" => spawn(host, &params).map(Some),
        "attach" => attach(host, out, &id, &params, next_sub, owned).map(|()| None),
        "detach" => detach(host, &params, owned).map(|()| Some(json!({}))),
        "write" => write(host, &params).map(|()| Some(json!({}))),
        "resize" => resize(host, &params).map(|()| Some(json!({}))),
        "read_text" => read_text(host, &params).map(Some),
        "scrollback" => scrollback(host, &params).map(Some),
        "pid_info" => pid_info(host, &params).map(Some),
        "digest" => digest(host, &params).map(Some),
        "close" => close(host, &params).map(|()| Some(json!({}))),
        "list" => list(host).map(Some),
        "peek_last_screen" => peek_last_screen(&params, saved_screens).map(Some),
        "take_last_screen" => take_last_screen(&params, saved_screens).map(Some),
        "shutdown" => {
            shutdown.store(true, Ordering::SeqCst);
            Ok(Some(json!({"shutdown": true})))
        }
        _ => Err(CoreError::new(
            ErrorCode::MethodNotFound,
            format!("unknown method {method}"),
        )),
    };
    match result {
        Ok(Some(result)) => out.send(json!({"id": id, "ok": true, "result": result})),
        Ok(None) => {}
        Err(error) => out.send(error_response(id, &error)),
    }
}

fn error(id: Value, code: ErrorCode, message: impl Into<String>) -> Value {
    json!({
        "id": id,
        "ok": false,
        "error": {"code": code.as_str(), "message": message.into()},
    })
}

fn error_response(id: Value, failure: &CoreError) -> Value {
    error(id, failure.code, failure.message.clone())
}

fn surface_id(params: &Value) -> Result<&str, CoreError> {
    params
        .get("surface_id")
        .and_then(Value::as_str)
        .ok_or_else(|| CoreError::new(ErrorCode::BadRequest, "surface_id is required"))
}

fn spawn(host: &PtyHost, params: &Value) -> Result<Value, CoreError> {
    let surface_id = surface_id(params)?;
    let argv: Vec<String> = params
        .get("argv")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let cwd = params
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|cwd| !cwd.is_empty())
        .map(str::to_string);
    let mut env: Vec<(String, String)> = params
        .get("env")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let pair = item.as_array()?;
                    Some((
                        pair.first()?.as_str()?.to_string(),
                        pair.get(1)?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    env.retain(|(key, _)| key != "BERTH_SURFACE_ID");
    env.push(("BERTH_SURFACE_ID".into(), surface_id.to_string()));
    let cols = dimension(params, "cols", 80);
    let rows = dimension(params, "rows", 24);
    let spawned = host.spawn(SpawnRequest {
        cwd,
        argv,
        env,
        cols,
        rows,
        restore_text: params
            .get("restore_text")
            .and_then(Value::as_str)
            .map(str::to_string),
    })?;
    Ok(json!({
        "surface_id": surface_id,
        "pid": spawned.pid,
        "tty": spawned.tty,
        "cols": spawned.cols,
        "rows": spawned.rows,
    }))
}

fn dimension(params: &Value, key: &str, default: u16) -> u16 {
    params
        .get(key)
        .and_then(Value::as_u64)
        .map(|value| value.clamp(1, u64::from(u16::MAX)) as u16)
        .unwrap_or(default)
}

fn attach(
    host: &PtyHost,
    out: &Arc<Out>,
    id: &Value,
    params: &Value,
    next_sub: &AtomicU64,
    owned: &Mutex<HashMap<u64, String>>,
) -> Result<(), CoreError> {
    let surface_id = surface_id(params)?.to_string();
    let subscription = next_sub.fetch_add(1, Ordering::Relaxed);
    owned
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .insert(subscription, surface_id.clone());
    let state = host.surface_state(&surface_id)?;
    let capacity = host.scrollback_capacity();
    let backend = backend_name(host.backend());
    let history = params
        .get("history")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        .then(|| state.scrollback_lines().join("\r\n"));
    let sink: SurfaceSink = {
        // A weak handle: when the connection goes away the sink stops and the
        // writer thread is released instead of waiting on a surface close.
        let out = Arc::downgrade(out);
        let surface_id = surface_id.clone();
        Arc::new(move |event| {
            let Some(out) = out.upgrade() else {
                return;
            };
            if !out.is_open() {
                return;
            }
            match event {
                SurfaceEvent::Output(bytes) => {
                    let _ = out.stream(json!({
                        "event": "output",
                        "surface_id": surface_id,
                        "data": base64_encode(&bytes),
                    }));
                }
                SurfaceEvent::Exit => {
                    let _ = out.stream(json!({
                        "event": "exit",
                        "surface_id": surface_id,
                    }));
                }
            }
        })
    };
    state.attach(
        subscription,
        |view| {
            out.send(json!({
                "id": id,
                "ok": true,
                "result": {
                    "surface_id": surface_id,
                    "sub_id": subscription,
                    "cols": view.cols,
                    "rows": view.rows,
                    "backend": backend,
                    "scrollback_capacity": capacity,
                    "repaint": repaint(view),
                    "meta": meta_json(&state.screen_meta()),
                    "marks": marks_json(&state.marks()),
                    "scrollback_len": view.scrollback_len,
                    "alive": state.is_alive(),
                    "history": history,
                },
            }));
        },
        sink,
    );
    Ok(())
}

/// Stop a stream the caller owns. The daemon mints the subscription id, so a
/// reattach never doubles the byte flow and one connection cannot detach
/// another's stream.
fn detach(
    host: &PtyHost,
    params: &Value,
    owned: &Mutex<HashMap<u64, String>>,
) -> Result<(), CoreError> {
    let _ = surface_id(params)?;
    let subscription = params.get("sub_id").and_then(Value::as_u64).unwrap_or(0);
    if let Some(surface) = owned
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&subscription)
        && let Ok(state) = host.surface_state(&surface)
    {
        state.detach(subscription);
    }
    Ok(())
}

fn write(host: &PtyHost, params: &Value) -> Result<(), CoreError> {
    let surface_id = surface_id(params)?;
    let data = params
        .get("data")
        .and_then(Value::as_str)
        .ok_or_else(|| CoreError::new(ErrorCode::BadRequest, "data is required"))?;
    let bytes = crate::decode_base64_bytes(data.as_bytes())
        .ok_or_else(|| CoreError::new(ErrorCode::BadRequest, "data is not base64"))?;
    host.send_bytes(surface_id, &bytes)
}

fn resize(host: &PtyHost, params: &Value) -> Result<(), CoreError> {
    let surface_id = surface_id(params)?;
    let cols = dimension(params, "cols", 80);
    let rows = dimension(params, "rows", 24);
    let pixels = match (
        params.get("pixel_width").and_then(Value::as_u64),
        params.get("pixel_height").and_then(Value::as_u64),
    ) {
        (Some(width), Some(height)) => Some((width as u32, height as u32)),
        _ => None,
    };
    host.resize_pixels(surface_id, cols, rows, pixels)
}

fn read_text(host: &PtyHost, params: &Value) -> Result<Value, CoreError> {
    let surface_id = surface_id(params)?;
    let scope = match params.get("scope").and_then(Value::as_str) {
        Some("scrollback") => ReadScope::Scrollback,
        _ => ReadScope::Screen,
    };
    let max_bytes = params
        .get("max_bytes")
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or(1 << 20);
    let readback = host.read_text(surface_id, scope, max_bytes)?;
    Ok(json!({"text": readback.text, "truncated": readback.truncated}))
}

fn scrollback(host: &PtyHost, params: &Value) -> Result<Value, CoreError> {
    let surface_id = surface_id(params)?;
    let from = params.get("from").and_then(Value::as_u64).unwrap_or(0) as usize;
    let rows = params.get("rows").and_then(Value::as_u64).unwrap_or(200) as usize;
    let lines = host.scrollback_lines(surface_id)?;
    let total = lines.len();
    let page: Vec<String> = lines.into_iter().skip(from).take(rows).collect();
    Ok(json!({"lines": page, "total": total}))
}

fn pid_info(host: &PtyHost, params: &Value) -> Result<Value, CoreError> {
    let surface_id = surface_id(params)?;
    let info = host.pid_info(surface_id)?;
    Ok(json!({"pid": info.pid, "comm": info.comm, "argv": info.argv}))
}

/// The daemon's own view, canonicalized, so a client can prove its attached
/// screen matches. Also the S2 acceptance check.
fn digest(host: &PtyHost, params: &Value) -> Result<Value, CoreError> {
    let state = host.surface_state(surface_id(params)?)?;
    Ok(json!({"digest": crate::attach::screen_digest(&state.screen_view())}))
}

fn close(host: &PtyHost, params: &Value) -> Result<(), CoreError> {
    host.close(surface_id(params)?)
}

/// Return the last screen saved before a clean shutdown without consuming it.
fn peek_last_screen(
    params: &Value,
    saved_screens: &Mutex<HashMap<String, Value>>,
) -> Result<Value, CoreError> {
    let surface_id = surface_id(params)?;
    let screens = saved_screens.lock().unwrap_or_else(|p| p.into_inner());
    Ok(match screens.get(surface_id) {
        Some(entry) => json!({
            "text": entry.get("text").cloned().unwrap_or(Value::Null),
            "cols": entry.get("cols").cloned().unwrap_or(Value::Null),
            "rows": entry.get("rows").cloned().unwrap_or(Value::Null),
        }),
        None => json!({"text": null}),
    })
}

/// Hand back the last screen saved before a clean shutdown, once. Consuming
/// it removes the entry so a second spawn of the same id gets a blank one.
fn take_last_screen(
    params: &Value,
    saved_screens: &Mutex<HashMap<String, Value>>,
) -> Result<Value, CoreError> {
    let surface_id = surface_id(params)?;
    let mut screens = saved_screens.lock().unwrap_or_else(|p| p.into_inner());
    let entry = screens.remove(surface_id);
    if entry.is_some() {
        write_saved_screens(&screens);
    }
    Ok(match entry {
        Some(entry) => json!({
            "text": entry.get("text").cloned().unwrap_or(Value::Null),
            "cols": entry.get("cols").cloned().unwrap_or(Value::Null),
            "rows": entry.get("rows").cloned().unwrap_or(Value::Null),
        }),
        None => json!({"text": null}),
    })
}

fn list(host: &PtyHost) -> Result<Value, CoreError> {
    let surfaces: Vec<Value> = host
        .surface_list()
        .into_iter()
        .map(|(id, pid, rows, cols, alive)| {
            json!({"surface_id": id, "pid": pid, "rows": rows, "cols": cols, "alive": alive})
        })
        .collect();
    Ok(json!({"surfaces": surfaces}))
}
