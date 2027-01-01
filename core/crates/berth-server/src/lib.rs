//! Portable NDJSON socket server for Berth.
//!
//! The server is transport only: framing, authentication, subscriptions,
//! replay and backpressure live here (docs/03-protocol.md). Domain decisions
//! belong to `berth-core`, and terminals belong to the shell via [`SurfaceOps`].
//!
//! ```no_run
//! use std::sync::{Arc, Mutex};
//! use berth_core::{AppState, NullOps};
//! use berth_server::{Server, ServerConfig, SocketMode};
//! use berth_core::paths;
//!
//! let mut server = Server::new(
//!     ServerConfig::new(paths::socket_path(), SocketMode::Local),
//!     Arc::new(Mutex::new(AppState::default())),
//!     Arc::new(NullOps),
//! ).start().unwrap();
//! // ... shell runs ...
//! server.stop();
//! ```
//!
//! Any shell can host it: the macOS app currently uses its Swift twin, while
//! Linux and Windows shells use this crate so they share one contract.

pub mod audit;
pub mod auth;
pub mod ring;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use berth_core::protocol::{
    ClientInfo, ErrorCode, HelloParams, PROTOCOL_VERSION, Request, Response,
};
use berth_core::{AppState, CoreError, SurfaceOps, dispatch};
use berth_transport::{Framer, LocalStream};
use interprocess::TryClone;
use interprocess::local_socket::traits::{Listener as _, Stream as _};
use serde_json::{Value, json};

pub use auth::SocketMode;
pub use ring::{EventReplay, EventRing, WireEvent};

/// How long a connection may be unable to read before the server re-checks its
/// shutdown flag. Bounds graceful-stop latency, not request latency.
const READ_POLL: Duration = Duration::from_millis(250);

/// Server settings.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// Unix socket path, or Windows named-pipe path (`\\.\pipe\berth`).
    pub path: PathBuf,
    /// `local` requires a token for mutations; `trusted` relies on socket
    /// permissions; `off` starts nothing.
    pub mode: SocketMode,
    /// Token for `local` mode. `None` loads or creates `paths::token_path()`.
    pub token: Option<String>,
    /// Replay history length (events).
    pub replay_capacity: usize,
    /// A subscriber that cannot drain this many bytes is disconnected.
    pub max_pending_bytes: usize,
    /// Longest accepted request line.
    pub max_line_bytes: usize,
    /// NDJSON audit trail file. `None` disables the trail; shells point this at
    /// `<log_dir>/audit.ndjson`.
    pub audit_path: Option<PathBuf>,
    /// Maximum concurrent client connections; excess connections are refused.
    pub max_connections: usize,
    /// Per-connection request token bucket. `None` disables throttling.
    pub rate_limit: Option<RateLimit>,
}

/// Per-connection request budget: `burst` immediate requests, refilled at
/// `requests_per_second`. A zero rate allows only the initial burst.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimit {
    pub requests_per_second: u32,
    pub burst: u32,
}

const DEFAULT_MAX_CONNECTIONS: usize = 32;
const DEFAULT_REQUESTS_PER_SECOND: u32 = 100;
const DEFAULT_REQUEST_BURST: u32 = 200;

impl ServerConfig {
    pub fn new(path: impl Into<PathBuf>, mode: SocketMode) -> Self {
        Self {
            path: path.into(),
            mode,
            token: None,
            replay_capacity: 1024,
            max_pending_bytes: 4 << 20,
            max_line_bytes: berth_transport::MAX_LINE_BYTES,
            audit_path: None,
            max_connections: DEFAULT_MAX_CONNECTIONS,
            rate_limit: Some(RateLimit {
                requests_per_second: DEFAULT_REQUESTS_PER_SECOND,
                burst: DEFAULT_REQUEST_BURST,
            }),
        }
    }

    pub fn token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    pub fn with_audit_path(mut self, path: Option<PathBuf>) -> Self {
        self.audit_path = path;
        self
    }
}

/// Shell policy invoked by `session.save` before the core dispatches it.
pub type SessionHook = Arc<dyn Fn() + Send + Sync>;

/// Shell policy invoked after every request, so a GUI can repaint on state that
/// arrived over the socket instead of polling.
pub type RequestHook = Arc<dyn Fn() + Send + Sync>;

/// Builder + owner of the accept thread.
pub struct Server {
    config: ServerConfig,
    state: Arc<Mutex<AppState>>,
    ops: Arc<dyn SurfaceOps>,
    on_session_save: Option<SessionHook>,
    on_request: Option<RequestHook>,
}

impl Server {
    pub fn new(
        config: ServerConfig,
        state: Arc<Mutex<AppState>>,
        ops: Arc<dyn SurfaceOps>,
    ) -> Self {
        Self {
            config,
            state,
            ops,
            on_session_save: None,
            on_request: None,
        }
    }

    /// Called for every `session.save` request. The shell owns paths and the
    /// journal, so persistence is a shell callback, not a core concern.
    pub fn on_session_save(mut self, hook: SessionHook) -> Self {
        self.on_session_save = Some(hook);
        self
    }

    /// Called after each request is dispatched. Must be cheap: the shell
    /// coalesces it into one repaint.
    pub fn on_request(mut self, hook: RequestHook) -> Self {
        self.on_request = Some(hook);
        self
    }

    /// Bind and start accepting. Returns immediately; connections run on
    /// their own threads.
    pub fn start(self) -> std::io::Result<ServerHandle> {
        let token = match self.config.mode {
            SocketMode::Local => match self.config.token {
                Some(token) => Some(token),
                None => Some(auth::load_or_create_token(&berth_core::paths::token_path())?),
            },
            SocketMode::Trusted | SocketMode::Off => self.config.token,
        };

        // Take the exclusive endpoint lock before probing or unlinking anything.
        // The probe keeps the friendly error for an older instance that does
        // not take the lock; the lock closes the race between two starters.
        let lock = if self.config.mode == SocketMode::Off {
            None
        } else {
            Some(berth_transport::lock_endpoint(&self.config.path)?)
        };
        if self.config.mode != SocketMode::Off
            && berth_transport::connect(&self.config.path).is_ok()
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                format!(
                    "another Berth is already listening on {}",
                    self.config.path.display()
                ),
            ));
        }

        let shared = Arc::new(Shared {
            state: self.state,
            ops: self.ops,
            mode: self.config.mode,
            token,
            on_session_save: self.on_session_save,
            on_request: self.on_request,
            fanout: Mutex::new(Fanout {
                ring: EventRing::new(self.config.replay_capacity),
                clients: HashMap::new(),
            }),
            identities: Mutex::new(HashMap::new()),
            audit: if self.config.mode == SocketMode::Off {
                None
            } else {
                self.config.audit_path.clone().map(audit::AuditSink::new)
            },
            request: Mutex::new(()),
            next_client: AtomicU64::new(0),
            running: AtomicBool::new(true),
            max_pending_bytes: self.config.max_pending_bytes,
            max_line_bytes: self.config.max_line_bytes,
            max_connections: self.config.max_connections,
            active_connections: AtomicUsize::new(0),
            rate_limit: self.config.rate_limit,
            path: self.config.path.clone(),
        });

        let mut handle = ServerHandle {
            shared: Arc::clone(&shared),
            thread: None,
            owns_endpoint: false,
            lock,
        };
        if self.config.mode == SocketMode::Off {
            return Ok(handle);
        }

        // A live instance owns its endpoint. Binding unlinks a stale socket
        // file, so the probe above keeps a second copy from cutting the first
        // one off from the CLI.
        let listener = berth_transport::bind(&self.config.path)?;
        handle.owns_endpoint = true;
        let thread = thread::Builder::new()
            .name("berth-accept".into())
            .spawn(move || accept_loop(listener, shared))?;
        handle.thread = Some(thread);
        Ok(handle)
    }
}

/// Running server. Drop stops it; call [`stop`](Self::stop) to join cleanly.
pub struct ServerHandle {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    /// Only the handle that bound the endpoint may unlink it on stop.
    owns_endpoint: bool,
    /// Exclusive ownership of the endpoint, held for the server's lifetime.
    lock: Option<berth_transport::EndpointLock>,
}

impl ServerHandle {
    /// Endpoint the server is listening on.
    pub fn path(&self) -> &Path {
        &self.shared.path
    }

    /// Token required by mutating requests in `local` mode.
    pub fn token(&self) -> Option<&str> {
        self.shared.token.as_deref()
    }

    /// Drain core events queued by the shell (detection sweeps, timers) and
    /// fan them out. Requests already do this; shells call it on their own
    /// tick when the core changes state outside a request.
    pub fn flush_events(&self) {
        self.shared.flush_events();
    }

    /// Broadcast an already-serialized NDJSON event batch.
    pub fn broadcast(&self, ndjson: &str) {
        self.shared.broadcast(ndjson);
    }

    /// Stop accepting, wake blocked reads, and join the accept thread.
    pub fn stop(&mut self) {
        self.shared.running.store(false, Ordering::SeqCst);
        // A connection wakes the blocking accept on every platform.
        let _ = berth_transport::connect(&self.shared.path);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        #[cfg(unix)]
        if self.owns_endpoint {
            let _ = std::fs::remove_file(&self.shared.path);
        }
        // Release ownership only after the endpoint is gone, so the next starter
        // cannot bind and then be unlinked by this handle.
        self.lock = None;
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

impl std::fmt::Debug for ServerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerHandle")
            .field("path", &self.shared.path)
            .finish()
    }
}

struct Fanout {
    ring: EventRing,
    clients: HashMap<u64, ClientTx>,
}

struct ClientTx {
    tx: Sender<Command>,
    pending: Arc<AtomicUsize>,
    limit: usize,
}

impl ClientTx {
    fn send(&self, command: Command, bytes: usize) -> bool {
        let pending = self.pending.fetch_add(bytes, Ordering::SeqCst) + bytes;
        if pending > self.limit {
            return false;
        }
        self.tx.send(command).is_ok()
    }
}

enum Command {
    Line(String),
    Subscribe {
        types: Option<Vec<String>>,
        last_seq: u64,
    },
    Unsubscribe,
    Events(Vec<WireEvent>),
    Close,
}

struct Shared {
    state: Arc<Mutex<AppState>>,
    ops: Arc<dyn SurfaceOps>,
    mode: SocketMode,
    token: Option<String>,
    on_session_save: Option<SessionHook>,
    on_request: Option<RequestHook>,
    fanout: Mutex<Fanout>,
    identities: Mutex<HashMap<u64, ClientInfo>>,
    audit: Option<audit::AuditSink>,
    /// Serializes request dispatch so event sequence order matches response
    /// order across connections (normally the shell's main thread).
    request: Mutex<()>,
    next_client: AtomicU64,
    running: AtomicBool,
    max_pending_bytes: usize,
    max_line_bytes: usize,
    max_connections: usize,
    active_connections: AtomicUsize,
    rate_limit: Option<RateLimit>,
    path: PathBuf,
}

impl Shared {
    fn lock_state(&self) -> MutexGuard<'_, AppState> {
        // A panic inside the core must not brick the server; the state is plain
        // data and remains usable.
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_fanout(&self) -> MutexGuard<'_, Fanout> {
        self.fanout
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_identities(&self) -> MutexGuard<'_, HashMap<u64, ClientInfo>> {
        self.identities
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn client_info(&self, id: u64) -> Option<ClientInfo> {
        self.lock_identities().get(&id).cloned()
    }

    fn client_list(&self) -> Vec<ClientInfo> {
        let mut clients: Vec<ClientInfo> = self.lock_identities().values().cloned().collect();
        clients.sort_by_key(|client| client.id);
        clients
    }

    fn update_identity(&self, id: u64, hello: HelloParams) {
        let mut identities = self.lock_identities();
        let Some(info) = identities.get_mut(&id) else {
            return;
        };
        if let Some(name) = hello.client_name {
            info.name = normalize_identity(&name);
        }
        if let Some(version) = hello.client_version {
            info.version = normalize_identity(&version);
        }
    }

    fn record_audit(&self, client_id: u64, method: &str, ok: bool, error_code: Option<&str>) {
        let Some(audit) = &self.audit else {
            return;
        };
        let info = self.client_info(client_id);
        audit.record(&audit::AuditRecord {
            ts: berth_core::time::rfc3339(berth_core::time::now_ms()),
            client_id,
            client_name: info.as_ref().and_then(|info| info.name.clone()),
            client_version: info.as_ref().and_then(|info| info.version.clone()),
            uid: info.and_then(|info| info.uid),
            method: normalize_method(method),
            ok,
            error_code: error_code.map(str::to_string),
        });
    }

    fn request_guard(&self) -> MutexGuard<'_, ()> {
        self.request
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The greeting: protocol/app/instance facts, no event sequence.
    fn hello(&self) -> Option<String> {
        let _guard = self.request_guard();
        let response = {
            let mut state = self.lock_state();
            dispatch(
                &mut state,
                self.ops.as_ref(),
                &Request {
                    id: json!("hello"),
                    method: "system.hello".into(),
                    params: json!({}),
                },
            )
        };
        let mut result = serde_json::to_value(response).ok()?.get("result")?.clone();
        result["auth"] = json!(self.mode.as_str());
        serde_json::to_string(&json!({"event": "hello", "data": result})).ok()
    }

    /// Handle one request line. Returns the response line; events are fanned
    /// out before the response, matching the Swift server.
    fn handle(&self, client_id: u64, line: &str) -> Option<String> {
        let parsed: Result<Value, _> = serde_json::from_str(line);
        let (method, request_id, presented, params) = match &parsed {
            Ok(value) => (
                value.get("method").and_then(Value::as_str),
                value.get("id").cloned().unwrap_or(Value::Null),
                presented_token(value),
                value.get("params").cloned().unwrap_or(Value::Null),
            ),
            Err(_) => (None, Value::Null, None, Value::Null),
        };

        if method == Some("system.hello") {
            let hello = serde_json::from_value::<HelloParams>(params).unwrap_or_default();
            if hello
                .protocol
                .is_none_or(|protocol| protocol == PROTOCOL_VERSION)
            {
                self.update_identity(client_id, hello);
            }
        }

        if let Some(method) = method {
            if !auth::authorized(
                method,
                presented.as_deref(),
                self.token.as_deref(),
                self.mode,
            ) {
                self.record_audit(
                    client_id,
                    method,
                    false,
                    Some(ErrorCode::PermissionDenied.as_str()),
                );
                return Some(error_line(
                    request_id,
                    ErrorCode::PermissionDenied,
                    &format!("token required for {method}"),
                ));
            }
            if method == "session.save"
                && let Some(hook) = &self.on_session_save
            {
                hook();
            }
        }

        let _guard = self.request_guard();
        let response = if method == Some("system.clients") {
            self.clients_response(request_id)
        } else {
            self.dispatch_line(line)
        };
        let response = if method == Some("system.hello") {
            inject_hello(
                &response,
                self.mode.as_str(),
                self.client_info(client_id).as_ref(),
            )
        } else {
            response
        };
        self.flush_events_locked();
        if let Some(hook) = &self.on_request {
            hook();
        }
        let (ok, error_code) = response_outcome(&response);
        self.record_audit(
            client_id,
            method.unwrap_or("<invalid>"),
            ok,
            error_code.as_deref(),
        );
        Some(response)
    }

    fn clients_response(&self, request_id: Value) -> String {
        serde_json::to_string(&Response::ok(
            request_id,
            json!({"clients": self.client_list()}),
        ))
        .unwrap_or_else(|_| {
            r#"{"id":null,"ok":false,"error":{"code":"internal","message":"encode"}}"#.into()
        })
    }

    fn dispatch_line(&self, line: &str) -> String {
        let response = match serde_json::from_str::<Request>(line) {
            Ok(request) => {
                let mut state = self.lock_state();
                dispatch(&mut state, self.ops.as_ref(), &request)
            }
            Err(error) => Response::err(
                Value::Null,
                CoreError::new(ErrorCode::BadRequest, format!("invalid request: {error}")),
            ),
        };
        serde_json::to_string(&response).unwrap_or_else(|_| {
            r#"{"id":null,"ok":false,"error":{"code":"internal","message":"encode"}}"#.into()
        })
    }

    fn flush_events(&self) {
        let _guard = self.request_guard();
        self.flush_events_locked();
    }

    fn flush_events_locked(&self) {
        let ndjson = {
            let mut state = self.lock_state();
            state
                .drain_events()
                .iter()
                .filter_map(|event| serde_json::to_string(event).ok())
                .collect::<Vec<_>>()
                .join("\n")
        };
        if !ndjson.is_empty() {
            self.broadcast(&ndjson);
        }
    }

    /// Record an event batch for replay, then fan it out. Filtering happens in
    /// each client so a reconnect can replay events it never asked to see live.
    fn broadcast(&self, ndjson: &str) {
        let mut fanout = self.lock_fanout();
        let events = fanout.ring.record(ndjson);
        if events.is_empty() {
            return;
        }
        let bytes: usize = events.iter().map(|event| event.line.len() + 1).sum();
        let mut dead = Vec::new();
        for (id, client) in &fanout.clients {
            if !client.send(Command::Events(events.clone()), bytes) {
                dead.push(*id);
            }
        }
        for id in dead {
            if let Some(client) = fanout.clients.remove(&id) {
                let _ = client.tx.send(Command::Close);
            }
        }
    }

    fn register(&self, id: u64, client: ClientTx, info: ClientInfo) {
        self.lock_fanout().clients.insert(id, client);
        self.lock_identities().insert(id, info);
    }

    fn unregister(&self, id: u64) {
        self.lock_fanout().clients.remove(&id);
        self.lock_identities().remove(&id);
    }

    fn send_to(&self, id: u64, line: String) -> bool {
        let mut fanout = self.lock_fanout();
        let bytes = line.len() + 1;
        let Some(client) = fanout.clients.get(&id) else {
            return false;
        };
        if client.send(Command::Line(line), bytes) {
            true
        } else {
            if let Some(client) = fanout.clients.remove(&id) {
                let _ = client.tx.send(Command::Close);
            }
            false
        }
    }

    /// `events.subscribe`: queue the subscription plus any replay under the
    /// fanout lock so no live event can slip in between.
    fn subscribe(&self, id: u64, types: Option<Vec<String>>, since: Option<u64>) -> bool {
        let fanout = self.lock_fanout();
        let (replay, head) = match since {
            Some(since) => (Some(fanout.ring.replay(since, types.as_deref())), 0),
            None => (None, fanout.ring.head()),
        };
        let last_seq = replay.as_ref().map_or(head, |replay| replay.up_to);
        let Some(client) = fanout.clients.get(&id) else {
            return false;
        };
        let mut ok = client.send(Command::Subscribe { types, last_seq }, 0);
        if let Some(replay) = replay {
            if replay.dropped > 0 {
                let gap = gap_line(replay.dropped);
                let bytes = gap.len() + 1;
                ok &= client.send(Command::Line(gap), bytes);
            }
            for line in replay.lines {
                let bytes = line.len() + 1;
                ok &= client.send(Command::Line(line), bytes);
            }
        }
        ok
    }

    fn unsubscribe(&self, id: u64) -> bool {
        let fanout = self.lock_fanout();
        fanout
            .clients
            .get(&id)
            .is_some_and(|client| client.send(Command::Unsubscribe, 0))
    }
}

fn accept_loop(listener: berth_transport::Listener, shared: Arc<Shared>) {
    loop {
        if !shared.running.load(Ordering::SeqCst) {
            break;
        }
        let stream = match listener.accept() {
            Ok(stream) => stream,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        // A local socket is reachable by every process of every user on the
        // machine; the token is the second gate, the user identity is the first.
        match berth_transport::peer_is_same_user(&stream) {
            Ok(true) => {}
            Ok(false) => {
                eprintln!("berth-server: rejected a client from another user");
                continue;
            }
            Err(error) => {
                eprintln!("berth-server: peer credentials: {error}");
                continue;
            }
        }
        if !shared.running.load(Ordering::SeqCst) {
            break;
        }
        let active = shared.active_connections.fetch_add(1, Ordering::SeqCst) + 1;
        if active > shared.max_connections {
            shared.active_connections.fetch_sub(1, Ordering::SeqCst);
            let refusal = error_line(Value::Null, ErrorCode::RateLimited, "too many connections");
            let _ = (&stream).write_all(format!("{refusal}\n").as_bytes());
            continue;
        }
        let slot = ConnectionSlot(Arc::clone(&shared));
        let uid = berth_transport::peer_uid(&stream).ok().flatten();
        let shared = Arc::clone(&shared);
        let _ = thread::Builder::new()
            .name("berth-client".into())
            .spawn(move || {
                let _slot = slot;
                client_loop(shared, stream, uid);
            });
    }
}

struct ConnectionSlot(Arc<Shared>);

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        self.0.active_connections.fetch_sub(1, Ordering::SeqCst);
    }
}

struct TokenBucket {
    rate: f64,
    capacity: f64,
    tokens: f64,
    last: Instant,
}

impl TokenBucket {
    fn new(limit: RateLimit) -> Self {
        let capacity = f64::from(limit.burst.max(1));
        Self {
            rate: f64::from(limit.requests_per_second),
            capacity,
            tokens: capacity,
            last: Instant::now(),
        }
    }

    fn allow(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last);
        self.last = now;
        self.tokens = (self.tokens + elapsed.as_secs_f64() * self.rate).min(self.capacity);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

fn client_loop(shared: Arc<Shared>, stream: LocalStream, uid: Option<u32>) {
    let id = shared.next_client.fetch_add(1, Ordering::SeqCst) + 1;
    let mut limiter = shared.rate_limit.map(TokenBucket::new);
    let info = ClientInfo {
        id,
        name: None,
        version: None,
        uid,
        connected_ms: berth_core::time::now_ms(),
    };
    let Ok(writer_stream) = stream.try_clone() else {
        return;
    };
    let pending = Arc::new(AtomicUsize::new(0));
    let closed = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();

    let writer_pending = Arc::clone(&pending);
    let writer_closed = Arc::clone(&closed);
    let writer = thread::Builder::new()
        .name("berth-writer".into())
        .spawn(move || writer_loop(writer_stream, rx, writer_pending, writer_closed))
        .ok();

    shared.register(
        id,
        ClientTx {
            tx: tx.clone(),
            pending: Arc::clone(&pending),
            limit: shared.max_pending_bytes,
        },
        info,
    );
    if let Some(hello) = shared.hello()
        && !shared.send_to(id, hello)
    {
        shared.unregister(id);
        return;
    }

    let _ = stream.set_recv_timeout(Some(READ_POLL));
    let mut framer = Framer::new(shared.max_line_bytes);
    let mut buffer = [0u8; 16 * 1024];
    let mut alive = true;

    while alive && shared.running.load(Ordering::SeqCst) && !closed.load(Ordering::SeqCst) {
        match (&stream).read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                let framed = framer.append(&buffer[..read]);
                if framed.oversized {
                    shared.send_to(
                        id,
                        error_line(
                            Value::Null,
                            ErrorCode::PayloadTooLarge,
                            "request exceeds the maximum line size",
                        ),
                    );
                    break;
                }
                for line in framed.lines {
                    if !handle_client_line(&shared, id, &line, &mut limiter) {
                        alive = false;
                        break;
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::Interrupted
                ) => {}
            Err(_) => break,
        }
    }

    shared.unregister(id);
    drop(tx);
    closed.store(true, Ordering::SeqCst);
    if let Some(writer) = writer {
        let _ = writer.join();
    }
}

/// Transport-level methods are handled here as well as in the core: the
/// subscription must be armed before live events can be queued.
fn handle_client_line(
    shared: &Shared,
    id: u64,
    line: &str,
    limiter: &mut Option<TokenBucket>,
) -> bool {
    let parsed = serde_json::from_str::<Value>(line).ok();
    let method = parsed
        .as_ref()
        .and_then(|value| value.get("method"))
        .and_then(Value::as_str);

    if let Some(limiter) = limiter.as_mut()
        && !limiter.allow(Instant::now())
    {
        let request_id = parsed
            .as_ref()
            .and_then(|value| value.get("id"))
            .cloned()
            .unwrap_or(Value::Null);
        let method = method.unwrap_or("<invalid>");
        shared.record_audit(id, method, false, Some(ErrorCode::RateLimited.as_str()));
        return shared.send_to(
            id,
            error_line(
                request_id,
                ErrorCode::RateLimited,
                "request rate limit exceeded",
            ),
        );
    }

    match method {
        Some("events.subscribe") => {
            let params = parsed
                .as_ref()
                .and_then(|value| value.get("params"))
                .cloned()
                .unwrap_or(Value::Null);
            let types = params.get("types").and_then(Value::as_array).map(|types| {
                types
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|t| !t.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            });
            let since = params.get("since").and_then(Value::as_u64);
            if !shared.subscribe(id, types, since) {
                return false;
            }
        }
        Some("events.unsubscribe") => {
            let armed = shared.unsubscribe(id);
            if !armed {
                return false;
            }
        }
        _ => {}
    }

    match shared.handle(id, line) {
        Some(response) => shared.send_to(id, response),
        None => true,
    }
}

fn writer_loop(
    stream: LocalStream,
    rx: mpsc::Receiver<Command>,
    pending: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
) {
    let mut subscribed = false;
    let mut filters: Option<Vec<String>> = None;
    let mut last_seq = 0u64;

    'commands: while let Ok(command) = rx.recv() {
        let bytes = match command {
            Command::Line(line) => {
                if write_line(&stream, &line).is_err() {
                    break 'commands;
                }
                line.len() + 1
            }
            Command::Subscribe {
                types,
                last_seq: resume,
            } => {
                subscribed = true;
                filters = types;
                last_seq = last_seq.max(resume);
                0
            }
            Command::Unsubscribe => {
                subscribed = false;
                filters = None;
                0
            }
            Command::Events(events) => {
                let mut bytes = 0usize;
                for event in events {
                    bytes += event.line.len() + 1;
                    if !subscribed || event.seq <= last_seq {
                        continue;
                    }
                    last_seq = event.seq;
                    if filters
                        .as_ref()
                        .is_none_or(|filters| filters.iter().any(|t| t == &event.event_type))
                        && write_line(&stream, &event.line).is_err()
                    {
                        break 'commands;
                    }
                }
                bytes
            }
            Command::Close => break,
        };
        pending.fetch_sub(bytes, Ordering::SeqCst);
    }
    closed.store(true, Ordering::SeqCst);
}

fn write_line(stream: &LocalStream, line: &str) -> std::io::Result<()> {
    (&*stream).write_all(line.as_bytes())?;
    (&*stream).write_all(b"\n")
}

fn presented_token(value: &Value) -> Option<String> {
    value
        .get("token")
        .and_then(Value::as_str)
        .or_else(|| {
            value
                .get("params")
                .and_then(|params| params.get("token"))
                .and_then(Value::as_str)
        })
        .map(str::to_string)
}

fn error_line(id: Value, code: ErrorCode, message: &str) -> String {
    serde_json::to_string(&json!({
        "id": id,
        "ok": false,
        "error": {"code": code.as_str(), "message": message},
    }))
    .unwrap_or_else(|_| {
        r#"{"id":null,"ok":false,"error":{"code":"internal","message":"encode"}}"#.into()
    })
}

fn gap_line(dropped: u64) -> String {
    format!(r#"{{"event":"gap","data":{{"dropped":{dropped}}}}}"#)
}

fn normalize_method(value: &str) -> String {
    let cleaned: String = value
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(128)
        .collect();
    if cleaned.is_empty() {
        "-".into()
    } else {
        cleaned
    }
}

fn normalize_identity(value: &str) -> Option<String> {
    let cleaned: String = value
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(64)
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn response_outcome(response: &str) -> (bool, Option<String>) {
    let Ok(value) = serde_json::from_str::<Value>(response) else {
        return (false, Some(ErrorCode::Internal.as_str().to_string()));
    };
    if value.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return (true, None);
    }
    let code = value
        .get("error")
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .map(str::to_string);
    (false, code)
}

/// Replace the core's placeholder `auth` field with the transport's real mode,
/// and attach the connected client's identity to a `system.hello` response.
fn inject_hello(response: &str, mode: &str, client: Option<&ClientInfo>) -> String {
    let Ok(mut value) = serde_json::from_str::<Value>(response) else {
        return response.to_string();
    };
    if let Some(result) = value.get_mut("result") {
        result["auth"] = json!(mode);
        if let Some(client) = client
            && let Ok(client) = serde_json::to_value(client)
        {
            result["client"] = client;
        }
    }
    serde_json::to_string(&value).unwrap_or_else(|_| response.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use berth_core::{AppState, NullOps};

    fn temp_socket(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "berth-server-{tag}-{}-{}",
            std::process::id(),
            berth_core::time::now_ms()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join("berth.sock")
    }

    fn server(path: &std::path::Path) -> Server {
        Server::new(
            ServerConfig::new(path, SocketMode::Trusted),
            Arc::new(Mutex::new(AppState::default())),
            Arc::new(NullOps),
        )
    }

    #[test]
    fn token_bucket_allows_burst_and_refills_at_the_configured_rate() {
        let start = Instant::now();
        let mut bucket = TokenBucket {
            rate: 2.0,
            capacity: 2.0,
            tokens: 2.0,
            last: start,
        };
        assert!(bucket.allow(start));
        assert!(bucket.allow(start));
        assert!(!bucket.allow(start));
        assert!(!bucket.allow(start + Duration::from_millis(250)));
        assert!(bucket.allow(start + Duration::from_millis(500)));
        assert!(!bucket.allow(start + Duration::from_millis(500)));
    }

    #[test]
    fn given_a_live_server_when_a_second_starts_then_it_refuses_the_endpoint() {
        let path = temp_socket("live");
        let first = server(&path).start().expect("first server starts");
        let error = server(&path).start().expect_err("second must refuse");
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
        // The first instance is untouched: its endpoint still accepts clients.
        assert!(berth_transport::connect(&path).is_ok());
        drop(first);
        let third = server(&path).start();
        assert!(third.is_ok(), "a freed endpoint can be bound again");
    }
}
