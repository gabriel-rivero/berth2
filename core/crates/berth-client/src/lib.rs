//! Typed Rust client for the Berth v1 socket protocol.
//!
//! `Client::connect` performs the hello handshake, identifies itself as
//! `berth-client`, and exposes typed convenience methods over the same wire
//! protocol as every other shell. `call` remains a JSON passthrough for
//! methods without a typed wrapper yet.

use std::collections::VecDeque;
use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use berth_core::protocol::{ErrorBody, HelloParams, PROTOCOL_VERSION, Response};
use berth_transport::LocalStream;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use berth_core::model::{AgentSurface, Notification, Window, Workspace, WorkspaceUsage};
pub use berth_core::paths;
pub use berth_core::protocol::{ClientInfo, ErrorCode, Event};
pub use berth_core::store::Snapshot;

/// Name this crate sends as `client_name` in `system.hello`.
pub const CLIENT_NAME: &str = "berth-client";

/// Default automation socket path for this platform (`BERTH_SOCKET_PATH` wins).
pub fn default_socket_path() -> PathBuf {
    berth_core::paths::socket_path()
}

/// A client error: transport, protocol, decoding or a server `error` body.
#[derive(Debug)]
pub enum ClientError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Closed,
    Protocol(String),
    Remote {
        code: ErrorCode,
        message: String,
        data: Value,
    },
}

impl ClientError {
    fn remote(error: ErrorBody) -> Self {
        Self::Remote {
            code: error.code,
            message: error.message,
            data: error.data,
        }
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "io: {error}"),
            Self::Json(error) => write!(formatter, "json: {error}"),
            Self::Closed => formatter.write_str("connection closed by server"),
            Self::Protocol(message) => write!(formatter, "protocol: {message}"),
            Self::Remote {
                code,
                message,
                data,
            } => {
                write!(formatter, "{}: {message}", code.as_str())?;
                if !data.is_null() {
                    write!(formatter, " ({data})")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Json(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ClientError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for ClientError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

/// The server's greeting and `system.hello` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerHello {
    pub protocol: u32,
    pub app: String,
    pub version: String,
    #[serde(default)]
    pub instance: String,
    pub auth: String,
    #[serde(default)]
    pub client: Option<ClientInfo>,
}

/// The `system.capabilities` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Capabilities {
    pub protocol: u32,
    pub methods: Vec<String>,
    pub events: Vec<String>,
    pub features: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ClientsResult {
    clients: Vec<ClientInfo>,
}

#[derive(Debug, Deserialize)]
struct WorkspacesResult {
    #[serde(default)]
    workspaces: Vec<Workspace>,
}

#[derive(Debug, Deserialize)]
struct AgentsResult {
    #[serde(default)]
    agents: Vec<AgentSurface>,
}

#[derive(Debug, Deserialize)]
struct NotificationsResult {
    #[serde(default)]
    notifications: Vec<Notification>,
}

#[derive(Debug, Deserialize)]
struct SessionDumpResult {
    session: Snapshot,
}

/// One connection to a Berth automation socket.
pub struct Client {
    stream: BufReader<LocalStream>,
    writer: LocalStream,
    next_id: u64,
    token: Option<String>,
    server: ServerHello,
    pending: VecDeque<Event>,
}

impl Client {
    /// Connect to `path`, read the greeting and complete `system.hello`.
    pub fn connect(path: impl AsRef<Path>) -> Result<Self, ClientError> {
        Self::connect_with_token(path, default_token())
    }

    /// Connect using an explicit token (`None` sends no token).
    pub fn connect_with_token(
        path: impl AsRef<Path>,
        token: Option<String>,
    ) -> Result<Self, ClientError> {
        let stream = berth_transport::connect(path.as_ref())?;
        let writer = berth_transport::try_clone(&stream)?;
        let mut stream = BufReader::new(stream);
        let mut line = String::new();
        if stream.read_line(&mut line)? == 0 {
            return Err(ClientError::Closed);
        }
        let value: Value = serde_json::from_str(line.trim())?;
        let server = parse_greeting(&value)?;
        let mut client = Self {
            stream,
            writer,
            next_id: 1,
            token,
            server,
            pending: VecDeque::new(),
        };
        client.hello()?;
        Ok(client)
    }

    /// The server's stored greeting or the latest `system.hello` result.
    pub fn server(&self) -> &ServerHello {
        &self.server
    }

    /// Send `system.hello`, refresh the stored server facts and return them.
    pub fn hello(&mut self) -> Result<ServerHello, ClientError> {
        let params = serde_json::to_value(HelloParams {
            client_name: Some(CLIENT_NAME.into()),
            client_version: Some(env!("CARGO_PKG_VERSION").into()),
            protocol: Some(PROTOCOL_VERSION),
        })?;
        let hello: ServerHello = self.request("system.hello", params)?;
        check_protocol(hello.protocol)?;
        self.server = hello.clone();
        Ok(hello)
    }

    /// Ask the server which methods, events and features it advertises.
    pub fn capabilities(&mut self) -> Result<Capabilities, ClientError> {
        self.request("system.capabilities", json!({}))
    }

    /// List live connections (`system.clients`).
    pub fn clients(&mut self) -> Result<Vec<ClientInfo>, ClientError> {
        let result: ClientsResult = self.request("system.clients", json!({}))?;
        Ok(result.clients)
    }

    /// List every workspace (`workspace.list`).
    pub fn workspaces(&mut self) -> Result<Vec<Workspace>, ClientError> {
        let result: WorkspacesResult = self.request("workspace.list", json!({}))?;
        Ok(result.workspaces)
    }

    /// List agents, optionally restricted to one workspace (`agent.list`).
    pub fn agents(&mut self, workspace_id: Option<&str>) -> Result<Vec<AgentSurface>, ClientError> {
        let mut params = json!({});
        if let Some(workspace_id) = workspace_id {
            params["workspace_id"] = json!(workspace_id);
        }
        let result: AgentsResult = self.request("agent.list", params)?;
        Ok(result.agents)
    }

    /// List notifications, optionally only unacknowledged ones.
    pub fn notifications(&mut self, unread_only: bool) -> Result<Vec<Notification>, ClientError> {
        let result: NotificationsResult =
            self.request("notification.list", json!({"unread_only": unread_only}))?;
        Ok(result.notifications)
    }

    /// Capture the current session snapshot (`session.dump`).
    pub fn snapshot(&mut self) -> Result<Snapshot, ClientError> {
        let result: SessionDumpResult = self.request("session.dump", json!({}))?;
        Ok(result.session)
    }

    /// Send any protocol request and return its untyped `result`.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        self.request_value(method, params)
    }

    /// Arm an event subscription; read events with [`next_event`](Self::next_event).
    pub fn subscribe(
        &mut self,
        types: Option<&[&str]>,
        since: Option<u64>,
    ) -> Result<(), ClientError> {
        let mut params = json!({});
        if let Some(types) = types {
            params["types"] = json!(types);
        }
        if let Some(since) = since {
            params["since"] = json!(since);
        }
        self.request_value("events.subscribe", params)?;
        Ok(())
    }

    /// Read the next event from an armed subscription, including queued ones
    /// that arrived while another request was in flight.
    pub fn next_event(&mut self) -> Result<Event, ClientError> {
        if let Some(event) = self.pending.pop_front() {
            return Ok(event);
        }
        loop {
            let mut line = String::new();
            if self.stream.read_line(&mut line)? == 0 {
                return Err(ClientError::Closed);
            }
            let value: Value = serde_json::from_str(line.trim())?;
            if value.get("event").is_some() {
                return Ok(serde_json::from_value(value)?);
            }
            if value.get("ok").and_then(Value::as_bool) == Some(false) {
                let error =
                    serde_json::from_value(value.get("error").cloned().unwrap_or(Value::Null))?;
                return Err(ClientError::remote(error));
            }
        }
    }

    fn request<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<T, ClientError> {
        let value = self.request_value(method, params)?;
        Ok(serde_json::from_value(value)?)
    }

    fn request_value(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        let mut request = json!({"id": id, "method": method, "params": params});
        if let Some(token) = &self.token {
            request["token"] = json!(token);
        }
        self.writer.write_all(format!("{request}\n").as_bytes())?;
        self.writer.flush()?;

        loop {
            let mut line = String::new();
            if self.stream.read_line(&mut line)? == 0 {
                return Err(ClientError::Closed);
            }
            let value: Value = serde_json::from_str(line.trim())?;
            if value.get("id").and_then(Value::as_u64) == Some(id) && value.get("ok").is_some() {
                let response: Response = serde_json::from_value(value)?;
                if response.ok {
                    return Ok(response.result.unwrap_or(Value::Null));
                }
                if let Some(error) = response.error {
                    return Err(ClientError::remote(error));
                }
                return Err(ClientError::Protocol(
                    "error response without an error body".into(),
                ));
            }
            if value.get("event").is_some() {
                let event: Event = serde_json::from_value(value)?;
                self.pending.push_back(event);
            }
        }
    }
}

fn parse_greeting(value: &Value) -> Result<ServerHello, ClientError> {
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        let error = serde_json::from_value(value.get("error").cloned().unwrap_or(Value::Null))?;
        return Err(ClientError::remote(error));
    }
    if value.get("event").and_then(Value::as_str) != Some("hello") {
        return Err(ClientError::Protocol("expected a hello event".into()));
    }
    let hello: ServerHello =
        serde_json::from_value(value.get("data").cloned().unwrap_or(Value::Null))?;
    check_protocol(hello.protocol)?;
    Ok(hello)
}

fn check_protocol(protocol: u32) -> Result<(), ClientError> {
    if protocol == PROTOCOL_VERSION {
        Ok(())
    } else {
        Err(ClientError::Protocol(format!(
            "server speaks protocol {protocol}, this client speaks {PROTOCOL_VERSION}"
        )))
    }
}

fn default_token() -> Option<String> {
    if let Ok(value) = std::env::var("BERTH_TOKEN")
        && !value.is_empty()
    {
        return Some(value);
    }
    std::fs::read_to_string(berth_core::paths::token_path())
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}
