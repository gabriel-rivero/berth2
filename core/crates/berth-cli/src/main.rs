//! `berth` — a thin client for the Berth socket protocol.
//!
//! Deliberately dumb: it formats requests and prints responses. Everything it
//! can do, another client can do; that is the point of the protocol.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use berth_transport::LocalStream;
use serde_json::{Value, json};

mod skills;

fn socket_path() -> PathBuf {
    // BERTH_SOCKET_PATH is honoured by the core path helper.
    berth_core::paths::socket_path()
}

fn token_path() -> PathBuf {
    berth_core::paths::token_path()
}

fn token() -> Option<String> {
    if let Ok(value) = std::env::var("BERTH_TOKEN")
        && !value.is_empty()
    {
        return Some(value);
    }
    std::fs::read_to_string(token_path())
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

struct Client {
    stream: BufReader<LocalStream>,
    writer: LocalStream,
    next_id: u64,
    token: Option<String>,
}

fn check_hello(line: &str) -> Result<(), String> {
    let value: Value = serde_json::from_str(line).map_err(|e| format!("handshake: {e}"))?;
    if value.get("ok").and_then(Value::as_bool) == Some(false) {
        let error = value.get("error").cloned().unwrap_or(Value::Null);
        return Err(format!(
            "{}: {}",
            error.get("code").and_then(Value::as_str).unwrap_or("error"),
            error.get("message").and_then(Value::as_str).unwrap_or("")
        ));
    }
    if value["event"] != "hello" {
        return Ok(());
    }
    // Older shells may omit the field; only a stated mismatch is fatal.
    if let Some(server) = value["data"]["protocol"].as_u64()
        && server != u64::from(berth_core::protocol::PROTOCOL_VERSION)
    {
        return Err(format!(
            "server speaks protocol {server}, this client speaks {}; upgrade both together",
            berth_core::protocol::PROTOCOL_VERSION
        ));
    }
    Ok(())
}

impl Client {
    fn connect() -> Result<Self, String> {
        let path = socket_path();
        let stream = berth_transport::connect(&path).map_err(|e| {
            format!(
                "cannot connect to {} ({e}). Is Berth running? Set BERTH_SOCKET_PATH to override.",
                path.display()
            )
        })?;
        let writer = berth_transport::try_clone(&stream).map_err(|e| e.to_string())?;
        let mut stream = BufReader::new(stream);
        let mut hello = String::new();
        stream
            .read_line(&mut hello)
            .map_err(|e| format!("handshake: {e}"))?;
        check_hello(&hello)?;
        let mut client = Self {
            stream,
            writer,
            next_id: 1,
            token: token(),
        };
        client.call(
            "system.hello",
            json!({
                "client_name": "berth-cli",
                "client_version": env!("CARGO_PKG_VERSION"),
                "protocol": berth_core::protocol::PROTOCOL_VERSION,
            }),
        )?;
        Ok(client)
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let mut request = json!({"id": id, "method": method, "params": params});
        if let Some(token) = &self.token {
            request["token"] = json!(token);
        }
        let line = request.to_string();
        self.writer
            .write_all(format!("{line}\n").as_bytes())
            .map_err(|e| e.to_string())?;

        loop {
            let mut buf = String::new();
            let n = self.stream.read_line(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("connection closed by server".into());
            }
            let v: Value = serde_json::from_str(buf.trim()).map_err(|e| e.to_string())?;
            if v.get("id").and_then(Value::as_i64) == Some(id as i64) {
                if v.get("ok").and_then(Value::as_bool) == Some(true) {
                    return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                }
                let err = v.get("error").cloned().unwrap_or(Value::Null);
                return Err(format!(
                    "{}: {}",
                    err.get("code").and_then(Value::as_str).unwrap_or("error"),
                    err.get("message").and_then(Value::as_str).unwrap_or("")
                ));
            }
            // Not our response: it's an event. Print it when streaming.
            if std::env::var_os("BERTH_VERBOSE").is_some() {
                eprintln!("{buf}");
            }
        }
    }

    fn stream_events(
        &mut self,
        types: Option<Vec<String>>,
        since: Option<u64>,
    ) -> Result<(), String> {
        let mut params = json!({});
        if let Some(t) = types {
            params["types"] = json!(t);
        }
        if let Some(s) = since {
            params["since"] = json!(s);
        }
        let _ = self.call("events.subscribe", params)?;
        loop {
            let mut buf = String::new();
            let n = self.stream.read_line(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                return Ok(());
            }
            print!("{buf}");
            let _ = std::io::stdout().flush();
        }
    }

    /// Block until `selector` reaches one of `until`, then print the event that
    /// matched and return. `timeout` is milliseconds; on expiry the exit code
    /// is 2 so a shell can tell "not yet" from "died".
    ///
    /// Reads happen on a thread because the local-socket stream has no portable
    /// read timeout; the main thread waits on a channel with the deadline.
    fn wait_until(
        &mut self,
        selector: &str,
        until: &[String],
        timeout_ms: Option<u64>,
        children: bool,
    ) -> Result<(), String> {
        // Resolve a surface id to its agent before subscribing, while `call`
        // is still safe to use. `--children` waits on everything the agent
        // started, which the parent filter answers directly.
        let mut targets: Vec<String> = Vec::new();
        if children {
            let list = self.call("agent.list", json!({"parent": selector}))?;
            for agent in list["agents"].as_array().into_iter().flatten() {
                if let Some(id) = agent["id"].as_str() {
                    targets.push(id.to_string());
                }
            }
            if targets.is_empty() {
                return Err(format!("wait: {selector} has no children"));
            }
        } else {
            let list = self.call("agent.list", json!({}))?;
            let mut resolved = None;
            for agent in list["agents"].as_array().into_iter().flatten() {
                if agent["id"].as_str() == Some(selector)
                    || agent["surface_id"].as_str() == Some(selector)
                {
                    resolved = agent["id"].as_str().map(str::to_string);
                    break;
                }
            }
            targets.push(resolved.ok_or_else(|| format!("wait: no agent {selector}"))?);
        }

        let _ = self.call(
            "events.subscribe",
            json!({"types": ["agent.state_changed", "agent.deleted", "agent.report"]}),
        )?;

        // Events are not replayed, so a state that landed between the resolve
        // above and this subscription would never be seen. Re-read it once.
        let mut remaining: Vec<String> = targets.clone();
        let list = self.call("agent.list", json!({}))?;
        for agent in list["agents"].as_array().into_iter().flatten() {
            let Some(id) = agent["id"].as_str() else {
                continue;
            };
            if !remaining.iter().any(|target| target == id) {
                continue;
            }
            let reached = agent["state"]
                .as_str()
                .is_some_and(|state| until.iter().any(|u| u == state));
            if reached {
                println!("{agent}");
                remaining.retain(|target| target != id);
            }
        }
        if remaining.is_empty() {
            return Ok(());
        }

        // A watchdog enforces the deadline while the main thread blocks on the
        // socket read, which has no portable read timeout.
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        if let Some(ms) = timeout_ms {
            let done = std::sync::Arc::clone(&done);
            let remaining = targets.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                if !done.load(std::sync::atomic::Ordering::SeqCst) {
                    eprintln!(
                        "wait: timed out with {} still running",
                        remaining.join(", ")
                    );
                    std::process::exit(2);
                }
            });
        }

        loop {
            let mut buf = String::new();
            let n = self.stream.read_line(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("wait: connection closed".into());
            }
            let Ok(event) = serde_json::from_str::<Value>(buf.trim()) else {
                continue;
            };
            let Some(name) = event["event"].as_str() else {
                continue;
            };
            let data = &event["data"];
            let Some(agent_id) = data["agent_id"].as_str() else {
                continue;
            };
            if !remaining.iter().any(|id| id == agent_id) {
                continue;
            }
            // `to` names the new state for state_changed; `agent.report` and
            // `agent.deleted` end the wait without a state.
            let finished = match name {
                "agent.deleted" | "agent.report" => true,
                _ => data["to"]
                    .as_str()
                    .is_some_and(|to| until.iter().any(|u| u == to)),
            };
            if !finished {
                continue;
            }
            remaining.retain(|id| id != agent_id);
            println!("{}", buf.trim());
            if remaining.is_empty() {
                done.store(true, std::sync::atomic::Ordering::SeqCst);
                return Ok(());
            }
        }
    }
}

fn arg_after(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1).cloned())
}

fn positional(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
            continue;
        }
        if a.starts_with("--") {
            skip = !a.contains('=');
            continue;
        }
        out.push(a.clone());
    }
    out
}

/// Accept a pane id directly or resolve a surface id to the pane that holds it.
fn resolve_pane(client: &mut Client, target: &str) -> Result<String, String> {
    if target.starts_with("pne_") {
        return Ok(target.to_string());
    }
    let listed = client.call("surface.list", json!({}))?;
    listed["surfaces"]
        .as_array()
        .and_then(|surfaces| {
            surfaces
                .iter()
                .find(|s| s["id"].as_str() == Some(target))
                .and_then(|s| s["pane_id"].as_str())
                .map(str::to_string)
        })
        .ok_or_else(|| format!("zoom: no pane or surface {target}"))
}

fn provider_for(argv: &[String]) -> String {
    let program = argv
        .first()
        .map(|a| program_basename(a).to_ascii_lowercase())
        .unwrap_or_default();
    let program = program.strip_suffix(".exe").unwrap_or(&program);
    berth_core::providers::detect(Some(program), argv)
        .map(|provider| provider.id.to_string())
        .unwrap_or_else(|| "custom".into())
}

/// Ghostty launches commands through a login shell with a minimal environment,
/// so `claude` on the user's PATH is invisible unless we resolve it here and
/// pass that PATH along. Absolute paths also keep restore independent of PATH.
fn resolve_program(program: &str) -> Option<String> {
    fn executable(path: &std::path::Path) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            path.metadata()
                .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        }
        #[cfg(not(unix))]
        {
            path.is_file()
        }
    }

    if program.contains('/') || program.contains('\\') {
        let path = std::path::Path::new(program);
        return executable(path).then(|| program.to_string());
    }
    let paths = std::env::var_os("PATH")?;

    #[cfg(windows)]
    {
        // Windows resolves through PATHEXT; `.exe` is also accepted bare.
        let extensions =
            std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        for dir in std::env::split_paths(&paths) {
            for extension in extensions.split(';').filter(|e| !e.is_empty()) {
                let candidate = dir.join(format!("{program}{extension}"));
                if executable(&candidate) {
                    return Some(candidate.display().to_string());
                }
            }
            let bare = dir.join(program);
            if executable(&bare) {
                return Some(bare.display().to_string());
            }
        }
        None
    }
    #[cfg(not(windows))]
    {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(program))
            .find(|path| executable(path))
            .map(|path| path.display().to_string())
    }
}

/// Basename for a program path on any platform.
fn program_basename(program: &str) -> &str {
    program.rsplit(['/', '\\']).next().unwrap_or(program)
}

fn agent_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("agt_{nanos:x}{:x}", std::process::id())
}

fn agent_for_surface(c: &mut Client, surface_id: &str) -> Result<String, String> {
    let listed = c.call("agent.list", json!({}))?;
    if let Some(id) = listed["agents"]
        .as_array()
        .and_then(|agents| {
            agents
                .iter()
                .find(|a| a["surface_id"].as_str() == Some(surface_id))
        })
        .and_then(|a| a["id"].as_str())
    {
        return Ok(id.to_string());
    }
    let detected = c.call("agent.detect", json!({"surface_id": surface_id}))?;
    detected["agent"]["id"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| format!("no agent detected on surface {surface_id}"))
}

/// The agent id comes from the wrapper's environment. Passive agents can be
/// resolved from the surface id instead.
fn hook_agent(c: &mut Client) -> Result<String, String> {
    if let Ok(id) = std::env::var("BERTH_AGENT_ID")
        && !id.is_empty()
    {
        return Ok(id);
    }
    let surface = std::env::var("BERTH_SURFACE_ID")
        .map_err(|_| "neither BERTH_AGENT_ID nor BERTH_SURFACE_ID is set".to_string())?;
    agent_for_surface(c, &surface)
}

fn claude_hook_state<'a>(event: &str, detail: &'a str) -> Option<(&'static str, &'a str)> {
    match event {
        "SessionStart" => Some(("idle", "session started")),
        "UserPromptSubmit" => Some(("thinking", "working")),
        "PreToolUse" => Some(("tool", detail)),
        "PostToolUse" => Some(("thinking", "thinking")),
        "Notification" => {
            if detail.to_ascii_lowercase().contains("permission") {
                Some(("blocked", detail))
            } else {
                Some(("waiting_input", detail))
            }
        }
        "Stop" => Some(("idle", "turn complete")),
        "PreCompact" => Some(("thinking", "compacting context")),
        "SessionEnd" => Some(("done", "session ended")),
        _ => None,
    }
}

/// Build a resume payload for an agent started outside the wrapper. The hook
/// runs in the user's shell, so its PATH is the one a restored agent needs.
/// There is no saved command: restore derives it from the provider and the ref.
fn resume_payload(session_ref: &str, cwd: &str, path: Option<&str>) -> Value {
    let mut env = Vec::new();
    if let Some(path) = path.filter(|path| !path.is_empty()) {
        env.push(json!(["PATH", path]));
    }
    json!({"argv": [], "cwd": cwd, "session_ref": session_ref, "env": env})
}

/// Give a passively detected agent a resume payload before its session id is
/// recorded, so the next launch can rebuild the provider command.
fn ensure_resume_payload(
    c: &mut Client,
    agent_id: &str,
    session_ref: &str,
    cwd: Option<&str>,
) -> Result<(), String> {
    let agent = c.call("agent.get", json!({"agent_id": agent_id}))?;
    let agent = &agent["agent"];
    if !agent["resume"].is_null() {
        return Ok(());
    }
    let surface_id = agent["surface_id"]
        .as_str()
        .ok_or("agent has no surface")?
        .to_string();
    let cwd = cwd
        .map(str::to_string)
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|path| path.display().to_string())
        })
        .unwrap_or_default();
    let path = std::env::var("PATH").ok();
    c.call(
        "agent.register",
        json!({
            "surface_id": surface_id,
            "resume": resume_payload(session_ref, &cwd, path.as_deref()),
        }),
    )?;
    Ok(())
}

fn run_claude_hook(c: &mut Client) -> Result<(), String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    let payload: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let event = payload["hook_event_name"].as_str().unwrap_or_default();
    let tool = payload["tool_name"].as_str().unwrap_or_default();
    let message = payload["message"].as_str().unwrap_or_default();
    let detail = if tool.is_empty() { message } else { tool };
    let Some((state, fallback)) = claude_hook_state(event, detail) else {
        return Ok(());
    };
    let agent_id = hook_agent(c)?;
    let detail = if detail.is_empty() { fallback } else { detail };
    let mut params = json!({"agent_id": agent_id.clone(), "state": state, "detail": detail});
    if event == "SessionStart"
        && let Some(session) = payload["session_id"].as_str()
    {
        ensure_resume_payload(c, &agent_id, session, payload["cwd"].as_str())?;
        params["session_ref"] = json!(session);
    }
    // A hook can arrive out of order (for example PreToolUse before the prompt
    // event). Pass through thinking once instead of losing the update.
    if c.call("agent.update", params.clone()).is_err() {
        let _ = c.call(
            "agent.update",
            json!({"agent_id": agent_id, "state":"thinking"}),
        );
        c.call("agent.update", params)?;
    }
    Ok(())
}

fn copilot_hook_state(event: &str) -> Option<(&'static str, &'static str)> {
    match event {
        "sessionStart" => Some(("idle", "session started")),
        "agentStop" => Some(("idle", "turn complete")),
        "preCompact" => Some(("thinking", "compacting context")),
        "sessionEnd" => Some(("done", "session ended")),
        _ => None,
    }
}

fn run_copilot_hook(c: &mut Client, event: &str) -> Result<(), String> {
    let Some((state, detail)) = copilot_hook_state(event) else {
        return Ok(());
    };
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    let payload: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let session = payload["session_id"]
        .as_str()
        .or_else(|| payload["sessionId"].as_str());
    let agent_id = hook_agent(c)?;
    if let Some(session) = session {
        let cwd = payload["cwd"].as_str();
        ensure_resume_payload(c, &agent_id, session, cwd)?;
    }
    c.call(
        "agent.update",
        json!({"agent_id": agent_id, "state": state, "detail": detail}),
    )?;
    Ok(())
}

fn copilot_hook_command(berth: &str, event: &str) -> String {
    #[cfg(windows)]
    {
        format!("{} hook copilot {event} >NUL 2>&1", shell_quote(berth))
    }
    #[cfg(not(windows))]
    {
        format!(
            "{} hook copilot {event} >/dev/null 2>&1 || true",
            shell_quote(berth)
        )
    }
}

/// Copilot reads one hooks file per provider from `~/.copilot/hooks`. Its known
/// events are agentStop, preCompact and sessionEnd; the session id arrives on
/// the first turn end, which is enough for the next restore.
fn copilot_hook_settings(berth: &str) -> Value {
    let mut hooks = serde_json::Map::new();
    for event in ["agentStop", "preCompact", "sessionEnd"] {
        hooks.insert(
            event.to_string(),
            json!([{
                "type": "command",
                "bash": copilot_hook_command(berth, event),
                "timeoutSec": 5
            }]),
        );
    }
    json!({"version": 1, "hooks": hooks})
}

fn install_copilot_hooks(berth: &str) -> Result<PathBuf, String> {
    let path = home_dir()?.join(".copilot/hooks/berth.json");
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&copilot_hook_settings(berth)).map_err(|e| e.to_string())?
    );
    write_atomic(&path, &text)?;
    Ok(path)
}

fn cmd_hook_state<'a>(event: &str, detail: &'a str) -> Option<(&'static str, &'a str)> {
    match event {
        "SessionStart" => Some(("idle", "session started")),
        "PreToolUse" => Some(("tool", detail)),
        "PostToolUse" => Some(("thinking", "thinking")),
        "Stop" => Some(("idle", "turn complete")),
        _ => None,
    }
}

fn run_cmd_hook(c: &mut Client, event: &str) -> Result<(), String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    let payload: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let event = if event.is_empty() {
        payload["hook_event_name"].as_str().unwrap_or_default()
    } else {
        event
    };
    let detail = payload["tool_display_name"]
        .as_str()
        .or_else(|| payload["tool_name"].as_str())
        .unwrap_or_default();
    let Some((state, fallback)) = cmd_hook_state(event, detail) else {
        return Ok(());
    };
    let agent_id = hook_agent(c)?;
    let detail = if detail.is_empty() { fallback } else { detail };
    let mut params = json!({"agent_id": agent_id.clone(), "state": state, "detail": detail});
    if event == "SessionStart"
        && let Some(session) = payload["session_id"].as_str()
    {
        ensure_resume_payload(c, &agent_id, session, payload["cwd"].as_str())?;
        params["session_ref"] = json!(session);
    }
    c.call("agent.update", params)?;
    Ok(())
}

fn cmd_hook_command(berth: &str, event: &str) -> String {
    #[cfg(windows)]
    {
        format!("{} hook cmd {event} >NUL 2>&1", shell_quote(berth))
    }
    #[cfg(not(windows))]
    {
        format!(
            "{} hook cmd {event} >/dev/null 2>&1 || true",
            shell_quote(berth)
        )
    }
}

const CMD_HOOK_EVENTS: &[&str] = &["SessionStart", "PreToolUse", "PostToolUse", "Stop"];

/// Command Code hooks carry no tool matcher requirement: omitting `matcher`
/// matches every tool, and `SessionStart`/`Stop` must omit it or never fire.
fn cmd_hook_entry(event: &str, berth: &str) -> Value {
    json!({
        "hooks": [
            {"type": "command", "command": cmd_hook_command(berth, event), "timeout": 5}
        ]
    })
}

fn cmd_hook_settings(berth: &str) -> Value {
    let mut hooks = serde_json::Map::new();
    for event in CMD_HOOK_EVENTS {
        hooks.insert((*event).to_string(), json!([cmd_hook_entry(event, berth)]));
    }
    json!({"hooks": hooks})
}

fn install_cmd_hooks(berth: &str) -> Result<PathBuf, String> {
    let path = home_dir()?.join(".commandcode/settings.json");
    let mut root: Value = if path.exists() {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|e| format!("{} is not valid JSON: {e}", path.display()))?
    } else {
        json!({})
    };
    if !root.is_object() {
        return Err(format!("{} must contain a JSON object", path.display()));
    }
    if !root["hooks"].is_object() {
        root["hooks"] = json!({});
    }
    let hooks = root["hooks"].as_object_mut().unwrap();
    for event in CMD_HOOK_EVENTS {
        let groups = hooks
            .entry((*event).to_string())
            .or_insert_with(|| json!([]));
        if !groups.is_array() {
            return Err(format!("hooks.{event} must be an array"));
        }
        let groups = groups.as_array_mut().unwrap();
        // Reinstall replaces our previous entry and leaves other hooks alone.
        groups.retain(|group| !group.to_string().contains(" hook cmd "));
        groups.push(cmd_hook_entry(event, berth));
    }
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?
    );
    write_atomic(&path, &text)?;
    Ok(path)
}

fn gemini_hook_state<'a>(event: &str, detail: &'a str) -> Option<(&'static str, &'a str)> {
    match event {
        "SessionStart" => Some(("idle", "session started")),
        "BeforeAgent" => Some(("thinking", "working")),
        "BeforeTool" => Some(("tool", detail)),
        "AfterTool" => Some(("thinking", "thinking")),
        "AfterAgent" => Some(("idle", "turn complete")),
        "Notification" => {
            if detail.to_ascii_lowercase().contains("permission") {
                Some(("blocked", detail))
            } else {
                Some(("waiting_input", detail))
            }
        }
        "PreCompress" => Some(("thinking", "compacting context")),
        "SessionEnd" => Some(("done", "session ended")),
        _ => None,
    }
}

fn run_gemini_hook(c: &mut Client, event: &str) -> Result<(), String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    let payload: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let event = if event.is_empty() {
        payload["hook_event_name"].as_str().unwrap_or_default()
    } else {
        event
    };
    let detail = payload["tool_name"]
        .as_str()
        .or_else(|| payload["message"].as_str())
        .unwrap_or_default();
    let Some((state, fallback)) = gemini_hook_state(event, detail) else {
        return Ok(());
    };
    let agent_id = hook_agent(c)?;
    let detail = if detail.is_empty() { fallback } else { detail };
    let mut params = json!({"agent_id": agent_id.clone(), "state": state, "detail": detail});
    if event == "SessionStart"
        && let Some(session) = payload["session_id"].as_str()
    {
        ensure_resume_payload(c, &agent_id, session, payload["cwd"].as_str())?;
        params["session_ref"] = json!(session);
    }
    c.call("agent.update", params)?;
    Ok(())
}

fn gemini_hook_command(berth: &str, event: &str) -> String {
    #[cfg(windows)]
    {
        format!("{} hook gemini {event} >NUL 2>&1", shell_quote(berth))
    }
    #[cfg(not(windows))]
    {
        format!(
            "{} hook gemini {event} >/dev/null 2>&1 || true",
            shell_quote(berth)
        )
    }
}

const GEMINI_HOOK_EVENTS: &[&str] = &[
    "SessionStart",
    "BeforeAgent",
    "BeforeTool",
    "AfterTool",
    "AfterAgent",
    "Notification",
    "PreCompress",
    "SessionEnd",
];

fn gemini_hook_entry(event: &str, berth: &str) -> Value {
    json!({
        "matcher": "*",
        "hooks": [{
            "name": "berth",
            "type": "command",
            "command": gemini_hook_command(berth, event),
            "timeout": 5000
        }]
    })
}

fn gemini_hook_settings(berth: &str) -> Value {
    let mut hooks = serde_json::Map::new();
    for event in GEMINI_HOOK_EVENTS {
        hooks.insert(
            (*event).to_string(),
            json!([gemini_hook_entry(event, berth)]),
        );
    }
    json!({"hooks": hooks})
}

fn install_gemini_hooks(berth: &str) -> Result<PathBuf, String> {
    let path = home_dir()?.join(".gemini/settings.json");
    let mut root: Value = if path.exists() {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|e| format!("{} is not valid JSON: {e}", path.display()))?
    } else {
        json!({})
    };
    if !root.is_object() {
        return Err(format!("{} must contain a JSON object", path.display()));
    }
    if !root["hooks"].is_object() {
        root["hooks"] = json!({});
    }
    let hooks = root["hooks"].as_object_mut().unwrap();
    for event in GEMINI_HOOK_EVENTS {
        let groups = hooks
            .entry((*event).to_string())
            .or_insert_with(|| json!([]));
        if !groups.is_array() {
            return Err(format!("hooks.{event} must be an array"));
        }
        let groups = groups.as_array_mut().unwrap();
        groups.retain(|group| !group.to_string().contains(" hook gemini "));
        groups.push(gemini_hook_entry(event, berth));
    }
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?
    );
    write_atomic(&path, &text)?;
    Ok(path)
}

fn cursor_hook_state<'a>(event: &str, detail: &'a str) -> Option<(&'static str, &'a str)> {
    match event {
        "sessionStart" => Some(("idle", "session started")),
        "beforeSubmitPrompt" => Some(("thinking", "working")),
        "preToolUse" => Some(("tool", detail)),
        "postToolUse" => Some(("thinking", "thinking")),
        "stop" => Some(("idle", "turn complete")),
        "sessionEnd" => Some(("done", "session ended")),
        _ => None,
    }
}

fn run_cursor_hook(c: &mut Client, event: &str) -> Result<(), String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|e| e.to_string())?;
    let payload: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let event = if event.is_empty() {
        payload["hook_event_name"].as_str().unwrap_or_default()
    } else {
        event
    };
    let tool = payload["tool_name"].as_str().unwrap_or_default();
    let (state, fallback) = if event == "stop" && payload["status"].as_str() == Some("error") {
        ("errored", "turn error")
    } else {
        let Some(mapped) = cursor_hook_state(event, tool) else {
            return Ok(());
        };
        mapped
    };
    let agent_id = hook_agent(c)?;
    let detail = if tool.is_empty() { fallback } else { tool };
    let mut params = json!({"agent_id": agent_id.clone(), "state": state, "detail": detail});
    if event == "sessionStart" {
        let session = payload["session_id"]
            .as_str()
            .or_else(|| payload["conversation_id"].as_str());
        if let Some(session) = session {
            let cwd = payload["cwd"]
                .as_str()
                .or_else(|| payload["workspace_roots"][0].as_str());
            ensure_resume_payload(c, &agent_id, session, cwd)?;
            params["session_ref"] = json!(session);
        }
    }
    c.call("agent.update", params)?;
    Ok(())
}

fn cursor_hook_command(berth: &str, event: &str) -> String {
    #[cfg(windows)]
    {
        format!("{} hook cursor {event} >NUL 2>&1", shell_quote(berth))
    }
    #[cfg(not(windows))]
    {
        format!(
            "{} hook cursor {event} >/dev/null 2>&1 || true",
            shell_quote(berth)
        )
    }
}

const CURSOR_HOOK_EVENTS: &[&str] = &[
    "sessionStart",
    "beforeSubmitPrompt",
    "preToolUse",
    "postToolUse",
    "stop",
    "sessionEnd",
];

fn cursor_hook_settings(berth: &str) -> Value {
    let mut hooks = serde_json::Map::new();
    for event in CURSOR_HOOK_EVENTS {
        hooks.insert(
            (*event).to_string(),
            json!([{"command": cursor_hook_command(berth, event)}]),
        );
    }
    json!({"version": 1, "hooks": hooks})
}

fn install_cursor_hooks(berth: &str) -> Result<PathBuf, String> {
    let path = home_dir()?.join(".cursor/hooks.json");
    let mut root: Value = if path.exists() {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|e| format!("{} is not valid JSON: {e}", path.display()))?
    } else {
        json!({})
    };
    if !root.is_object() {
        return Err(format!("{} must contain a JSON object", path.display()));
    }
    root["version"] = json!(1);
    if !root["hooks"].is_object() {
        root["hooks"] = json!({});
    }
    let hooks = root["hooks"].as_object_mut().unwrap();
    for event in CURSOR_HOOK_EVENTS {
        let entries = hooks
            .entry((*event).to_string())
            .or_insert_with(|| json!([]));
        if !entries.is_array() {
            return Err(format!("hooks.{event} must be an array"));
        }
        let entries = entries.as_array_mut().unwrap();
        entries.retain(|entry| !entry.to_string().contains(" hook cursor "));
        entries.push(json!({"command": cursor_hook_command(berth, event)}));
    }
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?
    );
    write_atomic(&path, &text)?;
    Ok(path)
}

fn amp_plugin(berth: &str) -> String {
    format!(
        r#"// berth — report Amp session activity to the running Berth instance.
// Installed by `berth hooks install amp`; safe to delete.
import {{ spawn }} from "node:child_process";
import type {{ PluginAPI }} from "@ampcode/plugin";

const BERTH = {berth:?};

function update(state: string, detail: string, sessionRef?: string): Promise<void> {{
  const agent = process.env.BERTH_AGENT_ID;
  const surface = process.env.BERTH_SURFACE_ID;
  if (!agent && !surface) return Promise.resolve();
  const args = [BERTH, "agent-set"];
  if (agent) args.push(agent); else args.push("--surface", surface!);
  args.push("--state", state, "--detail", detail);
  if (sessionRef) args.push("--session-ref", sessionRef);
  return new Promise((resolve) => {{
    const child = spawn(BERTH, args, {{ stdio: "ignore", env: process.env }});
    child.on("error", () => resolve());
    child.on("close", () => resolve());
  }});
}}

export const description = "Report Amp session state to Berth";

export default function (amp: PluginAPI) {{
  amp.on("session.start", async (event: any) => {{
    await update("idle", "session started", event?.thread?.id);
  }});
  amp.on("agent.start", async () => {{
    await update("thinking", "working");
  }});
  amp.on("tool.call", async (event: any) => {{
    await update("tool", typeof event?.tool === "string" ? event.tool : "tool");
  }});
  amp.on("agent.end", async (event: any) => {{
    if (event?.status === "error") {{
      await update("errored", "turn failed");
    }} else {{
      await update("idle", "turn complete");
    }}
  }});
}}
"#,
        berth = berth
    )
}

fn install_amp_plugin(berth: &str) -> Result<PathBuf, String> {
    let path = home_dir()?.join(".config/amp/plugins/berth.ts");
    if path.exists() {
        let existing = std::fs::read_to_string(&path).unwrap_or_default();
        if !existing.contains("Installed by `berth hooks install amp`") {
            let backup = path.with_extension("ts.bak");
            std::fs::write(&backup, existing).map_err(|e| format!("{}: {e}", backup.display()))?;
        }
    }
    write_atomic(&path, &amp_plugin(berth))?;
    Ok(path)
}

fn home_dir() -> Result<PathBuf, String> {
    berth_core::paths::home_dir().ok_or_else(|| "no home directory is set".to_string())
}

#[cfg(not(windows))]
fn shell_quote(value: &str) -> String {
    if value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
    {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

#[cfg(windows)]
fn shell_quote(value: &str) -> String {
    if value.contains([' ', '&', '(', ')']) {
        format!("\"{value}\"")
    } else {
        value.to_string()
    }
}

/// The hook command is executed by Claude Code's shell, which differs by
/// platform: POSIX shells need `>/dev/null 2>&1 || true`, cmd.exe uses NUL.
fn hook_command(berth: &str) -> String {
    #[cfg(windows)]
    {
        format!("{} hook claude >NUL 2>&1", shell_quote(berth))
    }
    #[cfg(not(windows))]
    {
        format!("{} hook claude >/dev/null 2>&1 || true", shell_quote(berth))
    }
}

pub(crate) fn write_atomic(path: &std::path::Path, contents: &str) -> Result<(), String> {
    // A rename over a symlink replaces the link, and a dotfiles manager that
    // syncs this file would silently stop receiving writes.
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, contents).map_err(|e| format!("{}: {e}", tmp.display()))?;
    // Windows' rename refuses to replace an existing file.
    #[cfg(windows)]
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
}

const CLAUDE_HOOK_EVENTS: &[&str] = &[
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Notification",
    "Stop",
    "PreCompact",
    "SessionEnd",
];

fn claude_hook_entry(event: &str, command: &str) -> Value {
    let hook = json!({"type": "command", "command": command});
    if matches!(event, "PreToolUse" | "PostToolUse") {
        json!({"matcher": "*", "hooks": [hook]})
    } else {
        json!({"hooks": [hook]})
    }
}

fn claude_hook_settings(berth: &str) -> Value {
    let command = hook_command(berth);
    let mut hooks = serde_json::Map::new();
    for event in CLAUDE_HOOK_EVENTS {
        hooks.insert(
            (*event).to_string(),
            json!([claude_hook_entry(event, &command)]),
        );
    }
    json!({"hooks": hooks})
}

fn install_claude_hooks(berth: &str) -> Result<PathBuf, String> {
    let path = home_dir()?.join(".claude/settings.json");
    let mut root: Value = if path.exists() {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|e| format!("{} is not valid JSON: {e}", path.display()))?
    } else {
        json!({})
    };
    if !root.is_object() {
        return Err(format!("{} must contain a JSON object", path.display()));
    }
    if !root["hooks"].is_object() {
        root["hooks"] = json!({});
    }
    let hooks = root["hooks"].as_object_mut().unwrap();
    let command = hook_command(berth);
    for event in CLAUDE_HOOK_EVENTS {
        let groups = hooks
            .entry((*event).to_string())
            .or_insert_with(|| json!([]));
        if !groups.is_array() {
            return Err(format!("hooks.{event} must be an array"));
        }
        let groups = groups.as_array_mut().unwrap();
        // Reinstall replaces our previous entry and leaves other hooks alone.
        groups.retain(|group| !group.to_string().contains(" hook claude"));
        groups.push(claude_hook_entry(event, &command));
    }
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?
    );
    write_atomic(&path, &text)?;
    Ok(path)
}

fn opencode_plugin(berth: &str) -> String {
    format!(
        r#"// berth — report OpenCode session activity to the running Berth instance.
// Installed by `berth hooks install opencode`; safe to delete.
import {{ spawn }} from "node:child_process";
import {{ Plugin }} from "@opencode/plugin";

const BERTH = {berth:?};

function update(state: string, detail: string, sessionRef?: string): Promise<void> {{
  const agent = process.env.BERTH_AGENT_ID;
  const surface = process.env.BERTH_SURFACE_ID;
  if (!agent && !surface) return Promise.resolve();
  const args = [BERTH, "agent-set"];
  if (agent) args.push(agent); else args.push("--surface", surface!);
  args.push("--state", state, "--detail", detail);
  if (sessionRef) args.push("--session-ref", sessionRef);
  return new Promise((resolve) => {{
    const child = spawn(BERTH, args, {{ stdio: "ignore", env: process.env }});
    child.on("error", () => resolve());
    child.on("close", () => resolve());
  }});
}}

// OpenCode V2 plugins are definitions with an id and a setup/effect function,
// not a bare event handler. setup subscribes to the public event stream and
// returns the cleanup that unsubscribes on reload.
export default Plugin.define({{
  id: "berth",
  async setup(ctx) {{
    const controller = new AbortController();
    void (async () => {{
      for await (const event of ctx.event.subscribe({{ signal: controller.signal }})) {{
        const p = (event as any).properties ?? {{}};
        const session = p.sessionID ?? p.info?.id;
        switch (event.type) {{
          case "session.created":
            await update("idle", "session started", session);
            break;
          case "session.idle":
            await update("idle", "waiting for input");
            break;
          case "session.error":
            await update("errored", p.error?.message ?? "session error");
            break;
          case "permission.updated":
          case "permission.asked":
            await update("waiting_input", "needs approval");
            break;
          case "permission.replied":
            await update("thinking", "permission answered");
            break;
          case "session.compacted":
            await update("thinking", "compacting context");
            break;
        }}
      }}
    }})().catch(() => {{}});
    return () => controller.abort();
  }},
}});
"#,
        berth = berth
    )
}

fn install_opencode_plugin(berth: &str) -> Result<PathBuf, String> {
    let path = home_dir()?.join(".config/opencode/plugins/berth.ts");
    if path.exists() {
        let existing = std::fs::read_to_string(&path).unwrap_or_default();
        if !existing.contains("Installed by `berth hooks install opencode`") {
            let backup = path.with_extension("ts.bak");
            std::fs::write(&backup, existing).map_err(|e| format!("{}: {e}", backup.display()))?;
        }
    }
    write_atomic(&path, &opencode_plugin(berth))?;
    Ok(path)
}

fn hooks_install(target: &str) -> Result<(), String> {
    let berth = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    let claude = target == "claude" || target == "all";
    let opencode = target == "opencode" || target == "all";
    let copilot = target == "copilot" || target == "all";
    let cmd = target == "cmd" || target == "all";
    let gemini = target == "gemini" || target == "all";
    let cursor = target == "cursor" || target == "all";
    let amp = target == "amp" || target == "all";
    if !claude && !opencode && !copilot && !cmd && !gemini && !cursor && !amp {
        return Err(
            "hooks install: target must be claude, opencode, copilot, cmd, gemini, cursor, amp, or all"
                .into(),
        );
    }
    if claude {
        println!("claude: {}", install_claude_hooks(&berth)?.display());
    }
    if opencode {
        println!("opencode: {}", install_opencode_plugin(&berth)?.display());
    }
    if copilot {
        println!("copilot: {}", install_copilot_hooks(&berth)?.display());
    }
    if cmd {
        println!("cmd: {}", install_cmd_hooks(&berth)?.display());
    }
    if gemini {
        println!("gemini: {}", install_gemini_hooks(&berth)?.display());
    }
    if cursor {
        println!("cursor: {}", install_cursor_hooks(&berth)?.display());
    }
    if amp {
        println!("amp: {}", install_amp_plugin(&berth)?.display());
    }
    Ok(())
}

fn skills_install(target: &str) -> Result<(), String> {
    for (name, path) in skills::install(target, &home_dir()?)? {
        println!("{name}: {}", path.display());
    }
    Ok(())
}

fn skills_print(target: &str) -> Result<(), String> {
    for (index, (name, doc)) in skills::print(target)?.into_iter().enumerate() {
        if index > 0 {
            println!();
        }
        if target == "all" {
            println!("# {name}");
        }
        println!("{doc}");
    }
    Ok(())
}

fn hooks_print(target: &str) -> Result<(), String> {
    let berth = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .display()
        .to_string();
    match target {
        "claude" | "all" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&claude_hook_settings(&berth)).unwrap()
            );
        }
        _ => {}
    }
    if target == "opencode" || target == "all" {
        if target == "all" {
            println!();
        }
        println!("{}", opencode_plugin(&berth));
    }
    if target == "copilot" || target == "all" {
        if target == "all" {
            println!();
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&copilot_hook_settings(&berth)).unwrap()
        );
    }
    if target == "cmd" || target == "all" {
        if target == "all" {
            println!();
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&cmd_hook_settings(&berth)).unwrap()
        );
    }
    if target == "gemini" || target == "all" {
        if target == "all" {
            println!();
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&gemini_hook_settings(&berth)).unwrap()
        );
    }
    if target == "cursor" || target == "all" {
        if target == "all" {
            println!();
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&cursor_hook_settings(&berth)).unwrap()
        );
    }
    if target == "amp" || target == "all" {
        if target == "all" {
            println!();
        }
        println!("{}", amp_plugin(&berth));
    }
    Ok(())
}

const USAGE: &str = "\
berth — control a running Berth instance

usage:
  berth help                    this text
  berth ping
  berth ls [--json]             workspaces, surfaces and agents
  berth window list [--json]
  berth window new [--name N] [--workspace WORKSPACE_ID] [--kind main|quick]
  berth window quick            open the dropdown quick terminal
  berth window select WINDOW_ID
  berth window close WINDOW_ID
  berth window update WINDOW_ID [--name N] [--broadcast on|off] [--sidebar-width N]
  berth zoom PANE_OR_SURFACE [--off]
  berth broadcast on|off|toggle
  berth restart SURFACE_ID
  berth duplicate SURFACE_ID
  berth swap-pane PANE_ID TARGET_PANE_ID
  berth move-pane PANE_ID --to TARGET_PANE_ID [--before]
  berth agents [--state S]
  berth working [--workspace W] [--json]   # agents busily working, and those needing you
  berth usage [--workspace W] [--json]     # tokens and cost the agents reported
  berth new [--name N] [--cwd DIR] [--profile P]
  berth profiles                configured launch profiles and commands
  berth layout [list]           saved layouts
  berth layout save NAME        save the selected workspace's tree
  berth layout open NAME        open a saved layout as a workspace
  berth close-workspace [WORKSPACE_ID]
  berth new-tab [--pane PANE_ID] [--cwd DIR] [--profile P]   # beside the caller by default
  berth split SURFACE_ID [--direction right|left|up|down]
  berth rename-workspace WORKSPACE_ID NAME
  berth select-workspace WORKSPACE_ID
  berth group-create NAME [--color C]
  berth group-rename GROUP_ID NAME
  berth group-color GROUP_ID COLOR|clear
  berth group-delete GROUP_ID
  berth focus-pane PANE_ID
  berth close-pane PANE_ID
  berth close-surface SURFACE_ID
  berth rename SURFACE_ID TITLE
  berth move-tab SURFACE_ID [INDEX] [--pane PANE_ID] [--window WINDOW_ID]
  berth save                    write the session snapshot now
  berth send SURFACE_ID TEXT    type into a surface
  berth send-key SURFACE_ID KEY send a named key (enter, esc, ctrl-c, …)
  berth read SURFACE_ID [--scrollback] [--max-bytes N]
  berth notify TITLE [--level info|needs_input|error] [--body B]
  berth agent-register SURFACE_ID [--provider P] [--name N] [--parent AGENT_ID]
  berth agent-set AGENT_ID [--state S] [--detail D] [--progress 0.4] [--session-ref ID]
  berth agent-set --surface SURFACE_ID [--state S] [--detail D]
  berth agent-ack AGENT_ID       # clear attention + acknowledge notifications
  berth agent-usage AGENT_ID [--tokens-in N] [--tokens-out N] [--cost USD]
  berth inbox [--workspace ID] [--agent ID] [--limit N]   # newest first
  berth report MESSAGE [--agent ID]   # deliver a child's report into its parent's pane
  berth wait AGENT_OR_SURFACE [--until a,b] [--children all] [--timeout MS]
                                # block until the agent reaches a state (or the timeout)
  berth mute [PROVIDER...]       # silence OS notifications; empty clears
  berth hooks install [claude|opencode|copilot|cmd|gemini|cursor|amp|all]
  berth hooks print [claude|opencode|copilot|cmd|gemini|cursor|amp|all]
  berth skills install [claude|opencode|copilot|cmd|gemini|cursor|amp|all]  # teach the harness to drive berth
  berth skills print [claude|opencode|copilot|cmd|gemini|cursor|amp|all]    # without writing
  berth hook claude             read a Claude Code hook payload on stdin
  berth hook copilot <event>    read a Copilot CLI hook payload on stdin
  berth hook cmd <event>        read a Command Code hook payload on stdin
  berth hook gemini <event>     read a Gemini CLI hook payload on stdin
  berth hook cursor <event>     read a Cursor CLI hook payload on stdin
  berth run [--name N] [--provider P] [--cwd DIR] [--workspace W | --pane P] [--no-focus]
                [--bypass] [--parent AGENT_ID] -- <argv…>   start an agent in a new tab and register it
  berth events [--types a,b] [--since SEQ]
  berth snapshot                session JSON on stdout
  berth active                  active surface id of the selected workspace
  berth schema                  protocol methods and events as JSON

env:
  BERTH_SOCKET_PATH   socket location
  BERTH_TOKEN         socket token (defaults to the token file)
  BERTH_VERBOSE       print unclaimed events to stderr
";

/// One line of usage: what was spent, and how many agents reported it.
fn format_usage(usage: &berth_core::model::WorkspaceUsage) -> String {
    let tokens = usage.tokens_in + usage.tokens_out;
    let scope = usage.workspace_id.as_deref().unwrap_or("all workspaces");
    format!(
        "{scope}: ${:.2} · {tokens} tok ({} in, {} out) · {}/{} agents reported",
        usage.cost_usd, usage.tokens_in, usage.tokens_out, usage.reporting, usage.agents
    )
}

/// One inbox row: time, agent, what happened, and the detail.
fn format_inbox_event(event: &Value) -> String {
    let ts = event["ts_ms"].as_u64().unwrap_or(0);
    let clock = berth_core::time::rfc3339(ts);
    let name = event["agent_name"].as_str().unwrap_or("?");
    let kind = event["kind"].as_str().unwrap_or("?");
    let mut line = format!("{} {name:<20} {kind}", &clock[11..19]);
    if let (Some(from), Some(to)) = (event["from"].as_str(), event["to"].as_str()) {
        line.push_str(&format!(" {from}->{to}"));
    }
    if let Some(level) = event["level"].as_str() {
        line.push_str(&format!(" {level}"));
    }
    if let Some(detail) = event["detail"].as_str()
        && !detail.is_empty()
    {
        line.push_str(&format!("  {detail}"));
    }
    line
}

/// A thin client for the detached `berthd`, used when no window answers.
struct DaemonClient {
    stream: BufReader<LocalStream>,
    writer: LocalStream,
    next_id: u64,
    token: Option<String>,
}

impl DaemonClient {
    fn connect() -> Result<Self, String> {
        let path = berth_core::paths::daemon_socket_path();
        let stream = berth_transport::connect(&path).map_err(|e| {
            format!(
                "no window is running and no daemon answers at {} ({e})",
                path.display()
            )
        })?;
        berth_transport::set_timeouts(&stream, Some(std::time::Duration::from_secs(10)))
            .map_err(|e| e.to_string())?;
        let writer = berth_transport::try_clone(&stream).map_err(|e| e.to_string())?;
        let mut client = Self {
            stream: BufReader::new(stream),
            writer,
            next_id: 1,
            token: token(),
        };
        let hello = client.call(
            "hello",
            json!({
                "client_name": "berth-cli",
                "client_version": env!("CARGO_PKG_VERSION"),
                "protocol": berth_core::protocol::DAEMON_PROTOCOL,
            }),
        )?;
        if hello.get("app").and_then(Value::as_str) != Some("berthd") {
            return Err("the daemon did not identify itself".into());
        }
        let protocol = hello.get("protocol").and_then(Value::as_u64).unwrap_or(0);
        if protocol != berth_core::protocol::DAEMON_PROTOCOL {
            return Err(format!(
                "daemon speaks protocol {protocol}, this client speaks {}",
                berth_core::protocol::DAEMON_PROTOCOL
            ));
        }
        Ok(client)
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let mut request = json!({"id": id, "method": method, "params": params});
        if let Some(token) = &self.token {
            request["token"] = json!(token);
        }
        let line = request.to_string();
        self.writer
            .write_all(format!("{line}\n").as_bytes())
            .map_err(|e| e.to_string())?;
        loop {
            let mut buf = String::new();
            let n = self
                .stream
                .read_line(&mut buf)
                .map_err(|error| match error.kind() {
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                        format!("no response to {method}")
                    }
                    _ => error.to_string(),
                })?;
            if n == 0 {
                return Err("daemon closed the connection".into());
            }
            let v: Value = serde_json::from_str(buf.trim()).map_err(|e| e.to_string())?;
            if v.get("id").and_then(Value::as_i64) == Some(id as i64) {
                if v.get("ok").and_then(Value::as_bool) == Some(true) {
                    return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                }
                let err = v.get("error").cloned().unwrap_or(Value::Null);
                return Err(format!(
                    "{}: {}",
                    err.get("code").and_then(Value::as_str).unwrap_or("error"),
                    err.get("message").and_then(Value::as_str).unwrap_or("")
                ));
            }
        }
    }
}

fn base64_encode_cli(bytes: &[u8]) -> String {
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

/// Commands that need only the terminals work without a window: they fall
/// through to `berthd`. Agent and workspace verbs still need the app.
fn run_daemon_fallback(cmd: &str, rest: &[String]) -> Option<Result<(), String>> {
    if !matches!(cmd, "ping" | "ls" | "read" | "send" | "close-surface") {
        return None;
    }
    Some((|| {
        let mut daemon = DaemonClient::connect()?;
        match cmd {
            "ping" => {
                let hello = daemon.call("hello", json!({}))?;
                println!("{}", json!({"pong": true, "daemon": hello}));
            }
            "ls" => {
                let listed = daemon.call("list", json!({}))?;
                let mut surfaces = Vec::new();
                for surface in listed["surfaces"].as_array().into_iter().flatten() {
                    let id = surface["surface_id"].as_str().unwrap_or("?");
                    let alive = surface["alive"].as_bool().unwrap_or(false);
                    if rest.iter().any(|a| a == "--json") {
                        surfaces.push(json!({
                            "id": id,
                            "surface_id": id,
                            "workspace_id": "berthd",
                            "title": id,
                            "pid": surface["pid"],
                            "cols": surface["cols"],
                            "rows": surface["rows"],
                            "alive": alive,
                        }));
                    } else {
                        println!(
                            "{id}  {}x{}  pid {}  {}",
                            surface["cols"].as_u64().unwrap_or(0),
                            surface["rows"].as_u64().unwrap_or(0),
                            surface["pid"].as_u64().unwrap_or(0),
                            if alive { "live" } else { "exited" }
                        );
                    }
                }
                if rest.iter().any(|a| a == "--json") {
                    let combined = json!({
                        "workspaces": [{
                            "id": "berthd",
                            "name": "berthd (no window)",
                            "unread": 0
                        }],
                        "groups": [],
                        "selected_workspace": "berthd",
                        "surfaces": surfaces,
                        "agents": [],
                    });
                    println!("{}", serde_json::to_string_pretty(&combined).unwrap());
                }
            }
            "read" => {
                let pos = positional(rest);
                let sid = pos.first().ok_or("read: missing SURFACE_ID")?;
                let mut params = json!({"surface_id": sid, "scope": "screen"});
                if rest.iter().any(|a| a == "--scrollback") {
                    params["scope"] = json!("scrollback");
                }
                if let Some(value) = arg_after(rest, "--max-bytes") {
                    let n: u64 = value.parse().map_err(|_| "max-bytes must be a number")?;
                    params["max_bytes"] = json!(n);
                }
                let v = daemon.call("read_text", params)?;
                print!("{}", v["text"].as_str().unwrap_or(""));
            }
            "send" => {
                if rest
                    .iter()
                    .any(|arg| arg == "--hold" || arg == "--no-hold" || arg.starts_with("--hold="))
                {
                    return Err(
                        "send: --hold and --no-hold need a running window; berthd sends at once"
                            .into(),
                    );
                }
                let pos = positional(rest);
                let sid = pos.first().ok_or("send: missing SURFACE_ID")?;
                let text = pos.get(1..).map(|t| t.join(" ")).unwrap_or_default();
                daemon.call(
                    "write",
                    json!({"surface_id": sid, "data": base64_encode_cli(text.as_bytes())}),
                )?;
            }
            "close-surface" => {
                let pos = positional(rest);
                let sid = pos.first().ok_or("close-surface: missing SURFACE_ID")?;
                daemon.call("close", json!({"surface_id": sid}))?;
            }
            _ => {}
        }
        Ok(())
    })())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().cloned().unwrap_or_else(|| "ls".into());
    let rest = if args.len() > 1 { &args[1..] } else { &[][..] };

    if matches!(cmd.as_str(), "help" | "-h" | "--help") {
        print!("{USAGE}");
        return Ok(());
    }
    if cmd == "hooks" {
        let sub = rest.first().map(String::as_str).unwrap_or("print");
        let target = rest.get(1).map(String::as_str).unwrap_or("all");
        return match sub {
            "install" => hooks_install(target),
            "print" => hooks_print(target),
            other => Err(format!("hooks: unknown subcommand {other}")),
        };
    }

    if cmd == "skills" {
        let sub = rest.first().map(String::as_str).unwrap_or("print");
        let target = rest.get(1).map(String::as_str).unwrap_or("all");
        return match sub {
            "install" => skills_install(target),
            "print" => skills_print(target),
            other => Err(format!("skills: unknown subcommand {other}")),
        };
    }

    if cmd == "schema" {
        // Generated from the core's Rust types; no running app required.
        println!(
            "{}",
            serde_json::to_string_pretty(&berth_core::schema::document()).unwrap()
        );
        return Ok(());
    }

    let mut c = match Client::connect() {
        Ok(client) => client,
        Err(app_error) => {
            if let Some(result) = run_daemon_fallback(&cmd, rest) {
                return result;
            }
            return Err(app_error);
        }
    };

    match cmd.as_str() {
        "ping" => println!("{}", c.call("system.ping", json!({}))?),

        "ls" => {
            let workspaces = c.call("workspace.list", json!({}))?;
            let surfaces = c.call("surface.list", json!({}))?;
            let agents = c.call("agent.list", json!({}))?;
            if rest.iter().any(|a| a == "--json") {
                let combined = json!({
                    "workspaces": workspaces["workspaces"],
                    "groups": workspaces["groups"],
                    "selected_workspace": workspaces["selected_workspace"],
                    "surfaces": surfaces["surfaces"],
                    "agents": agents["agents"],
                });
                println!("{}", serde_json::to_string_pretty(&combined).unwrap());
            } else {
                print_ls(&workspaces, &surfaces, &agents);
            }
        }

        "agents" => {
            let mut params = json!({});
            if let Some(s) = arg_after(rest, "--state") {
                params["state"] = json!(s);
            }
            let v = c.call("agent.list", params)?;
            for a in v["agents"].as_array().cloned().unwrap_or_default() {
                println!(
                    "{}\t{}\t{}\t{}",
                    a["name"].as_str().unwrap_or("?"),
                    a["state"].as_str().unwrap_or("?"),
                    a["provider"].as_str().unwrap_or("?"),
                    a["detail"].as_str().unwrap_or("")
                );
            }
        }

        // Answers "is anything running", which decides whether the terminal
        // can be restarted.
        "working" | "busy" => {
            let mut params = json!({});
            if let Some(w) = arg_after(rest, "--workspace") {
                params["workspace_id"] = json!(w);
            }
            let v = c.call("agent.list", params)?;
            let agents: Vec<berth_core::model::AgentSurface> =
                serde_json::from_value(v["agents"].clone())
                    .map_err(|e| format!("agent.list returned an unexpected shape: {e}"))?;
            let counts = berth_core::model::working_counts(agents.iter(), None);
            if rest.iter().any(|a| a == "--json") {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &json!({"working": counts.working, "attention": counts.attention})
                    )
                    .unwrap()
                );
            } else {
                println!("{}", counts.label().unwrap_or_else(|| "idle".into()));
            }
        }

        // What the agents in one workspace (or all of them) have reported, so
        // a script can watch a budget and a person can see where the cost is.
        "usage" => {
            let mut params = json!({});
            if let Some(w) = arg_after(rest, "--workspace") {
                params["workspace_id"] = json!(w);
            }
            let v = c.call("agent.usage_summary", params)?;
            let usage: berth_core::model::WorkspaceUsage =
                serde_json::from_value(v["usage"].clone()).map_err(|e| {
                    format!("agent.usage_summary returned an unexpected shape: {e}")
                })?;
            if rest.iter().any(|a| a == "--json") {
                println!("{}", serde_json::to_string_pretty(&usage).unwrap());
            } else {
                println!("{}", format_usage(&usage));
            }
        }

        "new" => {
            let mut params = json!({});
            if let Some(n) = arg_after(rest, "--name") {
                params["name"] = json!(n);
            }
            if let Some(d) = arg_after(rest, "--cwd") {
                params["cwd"] = json!(d);
            }
            if let Some(profile) = arg_after(rest, "--profile") {
                // `--name` names the workspace; without it the profile's name
                // is the default, which the core already applies.
                let mut launch = json!({"name": profile, "kind": "workspace"});
                if let Some(cwd) = params.get("cwd") {
                    launch["cwd"] = cwd.clone();
                }
                let v = c.call("launch.open", launch)?;
                println!("{}", v["workspace_id"].as_str().unwrap_or(""));
                return Ok(());
            }
            let v = c.call("workspace.create", params)?;
            let id = v["workspace"]["id"]
                .as_str()
                .ok_or("workspace.create returned no workspace id")?;
            println!("{id}");
        }

        "close-workspace" => {
            let pos = positional(rest);
            let wid = if let Some(id) = pos.first() {
                id.clone()
            } else {
                let v = c.call("workspace.list", json!({}))?;
                v["selected_workspace"]
                    .as_str()
                    .ok_or("close-workspace: no selected workspace")?
                    .to_string()
            };
            c.call("workspace.close", json!({"workspace_id": wid}))?;
        }

        "split" => {
            let pos = positional(rest);
            let sid = pos.first().ok_or("split: missing SURFACE_ID")?;
            let dir = arg_after(rest, "--direction").unwrap_or_else(|| "right".into());
            let v = c.call(
                "surface.split",
                json!({"surface_id": sid, "direction": dir}),
            )?;
            let new_id = v["surface_id"]
                .as_str()
                .ok_or("surface.split returned no surface id")?;
            println!("{new_id}");
        }

        "rename-workspace" => {
            let pos = positional(rest);
            let wid = pos
                .first()
                .ok_or("rename-workspace: missing WORKSPACE_ID")?;
            let name = pos.get(1..).map(|t| t.join(" ")).unwrap_or_default();
            c.call(
                "workspace.update",
                json!({"workspace_id": wid, "name": name}),
            )?;
        }

        "group-create" => {
            let pos = positional(rest);
            let name = pos.join(" ");
            let mut params = json!({"name": name});
            if let Some(color) = arg_after(rest, "--color") {
                params["color"] = json!(color);
            }
            let v = c.call("group.create", params)?;
            println!("{}", v["group"]["id"].as_str().unwrap_or(""));
        }

        "group-rename" => {
            let pos = positional(rest);
            let gid = pos.first().ok_or("group-rename: missing GROUP_ID")?;
            let name = pos.get(1..).map(|t| t.join(" ")).unwrap_or_default();
            c.call("group.update", json!({"group_id": gid, "name": name}))?;
        }

        "group-color" => {
            let pos = positional(rest);
            let gid = pos.first().ok_or("group-color: missing GROUP_ID")?;
            let color = pos.get(1).ok_or("group-color: missing COLOR or 'clear'")?;
            let params = if color == "clear" {
                json!({"group_id": gid, "clear_color": true})
            } else {
                json!({"group_id": gid, "color": color})
            };
            c.call("group.update", params)?;
        }

        "group-delete" => {
            let pos = positional(rest);
            let gid = pos.first().ok_or("group-delete: missing GROUP_ID")?;
            c.call("group.delete", json!({"group_id": gid}))?;
        }

        "new-tab" | "tab" => {
            let mut params = json!({});
            if let Some(pane) = arg_after(rest, "--pane") {
                params["pane_id"] = json!(pane);
            }
            if let Some(cwd) = arg_after(rest, "--cwd") {
                params["cwd"] = json!(cwd);
            }
            // Without this, `surface.create` uses the selected workspace and the
            // app's own cwd, not the caller's.
            if (params.get("pane_id").is_none() || params.get("cwd").is_none())
                && let Ok(surface) = std::env::var("BERTH_SURFACE_ID")
                && !surface.is_empty()
                && let Ok(listed) = c.call("surface.list", json!({}))
                && let Some(caller) = listed["surfaces"]
                    .as_array()
                    .and_then(|all| all.iter().find(|s| s["id"].as_str() == Some(&surface)))
            {
                if params.get("pane_id").is_none()
                    && let Some(pane) = caller["pane_id"].as_str()
                {
                    params["pane_id"] = json!(pane);
                }
                if params.get("cwd").is_none()
                    && let Some(cwd) = caller["cwd"].as_str().filter(|cwd| !cwd.is_empty())
                {
                    params["cwd"] = json!(cwd);
                }
            }
            if let Some(profile) = arg_after(rest, "--profile") {
                let mut launch = json!({"name": profile, "kind": "tab"});
                for key in ["pane_id", "cwd"] {
                    if let Some(value) = params.get(key) {
                        launch[key] = value.clone();
                    }
                }
                let v = c.call("launch.open", launch)?;
                println!("{}", v["surface_id"].as_str().unwrap_or(""));
                return Ok(());
            }
            let v = c.call("surface.create", params)?;
            let id = v["surface_id"]
                .as_str()
                .ok_or("surface.create returned no surface id")?;
            println!("{id}");
        }

        "select-workspace" => {
            let pos = positional(rest);
            let wid = pos
                .first()
                .ok_or("select-workspace: missing WORKSPACE_ID")?;
            c.call("workspace.select", json!({"workspace_id": wid}))?;
        }

        "focus-pane" => {
            let pos = positional(rest);
            let pid = pos.first().ok_or("focus-pane: missing PANE_ID")?;
            c.call("pane.focus", json!({"pane_id": pid}))?;
        }

        "close-pane" => {
            let pos = positional(rest);
            let pid = pos.first().ok_or("close-pane: missing PANE_ID")?;
            c.call("pane.close", json!({"pane_id": pid}))?;
        }

        "window" => {
            let pos = positional(rest);
            let sub = pos.first().map(String::as_str).unwrap_or("list");
            match sub {
                "list" => {
                    let v = c.call("window.list", json!({}))?;
                    if rest.iter().any(|a| a == "--json") {
                        println!("{}", serde_json::to_string_pretty(&v).unwrap());
                    } else {
                        let selected = v["selected_window"].as_str().unwrap_or("");
                        for window in v["windows"].as_array().into_iter().flatten() {
                            let id = window["id"].as_str().unwrap_or("");
                            let name = window["name"].as_str().unwrap_or("");
                            let marker = if id == selected { "*" } else { " " };
                            let workspace = window["active_workspace"].as_str().unwrap_or("-");
                            let broadcast = if window["broadcast"].as_bool().unwrap_or(false) {
                                " broadcast"
                            } else {
                                ""
                            };
                            println!("{marker} {id}  {name}  {workspace}{broadcast}");
                        }
                    }
                }
                "new" => {
                    let mut params = json!({});
                    if let Some(name) = arg_after(rest, "--name") {
                        params["name"] = json!(name);
                    }
                    if let Some(workspace) = arg_after(rest, "--workspace") {
                        params["workspace_id"] = json!(workspace);
                    }
                    if let Some(kind) = arg_after(rest, "--kind") {
                        params["kind"] = json!(kind);
                    }
                    let v = c.call("window.create", params)?;
                    println!("{}", v["window"]["id"].as_str().unwrap_or(""));
                }
                // Open the dropdown quick terminal, creating it on first use.
                "quick" => {
                    let v = c.call("window.quick", json!({}))?;
                    println!("{}", v["window"]["id"].as_str().unwrap_or(""));
                }
                "select" => {
                    let id = pos.get(1).ok_or("window select: missing WINDOW_ID")?;
                    c.call("window.select", json!({"window_id": id}))?;
                }
                "close" => {
                    let id = pos.get(1).ok_or("window close: missing WINDOW_ID")?;
                    c.call("window.close", json!({"window_id": id}))?;
                }
                "update" => {
                    let id = pos.get(1).ok_or("window update: missing WINDOW_ID")?;
                    let mut params = json!({"window_id": id});
                    if let Some(name) = arg_after(rest, "--name") {
                        params["name"] = json!(name);
                    }
                    if let Some(width) = arg_after(rest, "--sidebar-width") {
                        let n: f64 = width
                            .parse()
                            .map_err(|_| "window update: --sidebar-width must be a number")?;
                        params["sidebar_width"] = json!(n);
                    }
                    if let Some(value) = arg_after(rest, "--broadcast") {
                        params["broadcast"] = json!(matches!(value.as_str(), "on" | "true" | "1"));
                    }
                    c.call("window.update", params)?;
                }
                other => return Err(format!("window: unknown subcommand {other}")),
            }
        }

        "zoom" => {
            let pos = positional(rest);
            let target = pos.first().ok_or("zoom: missing PANE_OR_SURFACE")?;
            let pane_id = resolve_pane(&mut c, target)?;
            let mut params = json!({"pane_id": pane_id});
            if rest.iter().any(|a| a == "--off") {
                params["zoomed"] = json!(false);
            }
            c.call("pane.zoom", params)?;
        }

        "broadcast" => {
            let mode = positional(rest)
                .first()
                .cloned()
                .unwrap_or_else(|| "toggle".to_string());
            let listed = c.call("window.list", json!({}))?;
            let window = listed["selected_window"]
                .as_str()
                .or_else(|| listed["windows"].as_array()?.first()?.get("id")?.as_str())
                .ok_or("broadcast: no window")?
                .to_string();
            let current = listed["windows"]
                .as_array()
                .and_then(|windows| {
                    windows
                        .iter()
                        .find(|w| w["id"].as_str() == Some(window.as_str()))
                })
                .and_then(|w| w["broadcast"].as_bool())
                .unwrap_or(false);
            let value = match mode.as_str() {
                "on" => true,
                "off" => false,
                "toggle" => !current,
                other => return Err(format!("broadcast: expected on|off|toggle, got {other}")),
            };
            c.call(
                "window.update",
                json!({"window_id": window, "broadcast": value}),
            )?;
        }

        "restart" => {
            let pos = positional(rest);
            let sid = pos.first().ok_or("restart: missing SURFACE_ID")?;
            let v = c.call("surface.restart", json!({"surface_id": sid}))?;
            println!("{}", v["surface_id"].as_str().unwrap_or(""));
        }

        "duplicate" => {
            let pos = positional(rest);
            let sid = pos.first().ok_or("duplicate: missing SURFACE_ID")?;
            let v = c.call("surface.duplicate", json!({"surface_id": sid}))?;
            println!("{}", v["surface_id"].as_str().unwrap_or(""));
        }

        "swap-pane" => {
            let pos = positional(rest);
            let a = pos.first().ok_or("swap-pane: missing PANE_ID")?;
            let b = pos.get(1).ok_or("swap-pane: missing TARGET_PANE_ID")?;
            c.call("pane.swap", json!({"pane_id": a, "target_pane_id": b}))?;
        }

        "move-pane" => {
            let pos = positional(rest);
            let a = pos.first().ok_or("move-pane: missing PANE_ID")?;
            let target = arg_after(rest, "--to").ok_or("move-pane: missing --to TARGET_PANE_ID")?;
            let before = rest.iter().any(|arg| arg == "--before");
            c.call(
                "pane.move",
                json!({"pane_id": a, "target_pane_id": target, "before": before}),
            )?;
        }

        "rename" => {
            let pos = positional(rest);
            let sid = pos.first().ok_or("rename: missing SURFACE_ID")?;
            let title = pos.get(1..).map(|t| t.join(" ")).unwrap_or_default();
            c.call("surface.rename", json!({"surface_id": sid, "title": title}))?;
        }

        "move-tab" => {
            let pos = positional(rest);
            let sid = pos.first().ok_or("move-tab: missing SURFACE_ID")?;
            let mut params = json!({"surface_id": sid});
            if let Some(index) = pos.get(1) {
                let index: usize = index
                    .parse()
                    .map_err(|_| "move-tab: INDEX must be a number")?;
                params["index"] = json!(index);
            }
            if let Some(pane) = arg_after(rest, "--pane") {
                params["pane_id"] = json!(pane);
            }
            if let Some(window) = arg_after(rest, "--window") {
                params["window_id"] = json!(window);
            }
            c.call("surface.move", params)?;
        }

        "profiles" => {
            let v = c.call("launch.list", json!({}))?;
            for key in ["profiles", "commands"] {
                for launch in v[key].as_array().into_iter().flatten() {
                    println!(
                        "{}\t{}\t{}",
                        launch["name"].as_str().unwrap_or("?"),
                        launch["label"].as_str().unwrap_or(""),
                        launch["argv"]
                            .as_array()
                            .map(|argv| argv
                                .iter()
                                .filter_map(|a| a.as_str())
                                .collect::<Vec<_>>()
                                .join(" "))
                            .unwrap_or_default()
                    );
                }
            }
        }
        "layout" => {
            let pos = positional(rest);
            match pos.first().map(String::as_str).unwrap_or("list") {
                "save" => {
                    let name = pos.get(1).ok_or("layout save: missing NAME")?;
                    c.call("layout.save", json!({"name": name}))?;
                }
                "open" => {
                    let name = pos.get(1).ok_or("layout open: missing NAME")?;
                    let v = c.call("layout.open", json!({"name": name}))?;
                    println!("{}", v["workspace_id"].as_str().unwrap_or(""));
                }
                _ => {
                    let v = c.call("layout.list", json!({}))?;
                    for name in v["layouts"].as_array().into_iter().flatten() {
                        println!("{}", name.as_str().unwrap_or(""));
                    }
                }
            }
        }

        "save" => {
            let v = c.call("session.save", json!({}))?;
            println!("{}", v["path"].as_str().unwrap_or(""));
        }

        "send" => {
            let pos = positional(rest);
            let sid = pos.first().ok_or("send: missing SURFACE_ID")?;
            let text = pos.get(1..).map(|t| t.join(" ")).unwrap_or_default();
            // Hold the text while the user is typing, so an agent's send does
            // not interleave with a half-written prompt. --no-hold skips it.
            let mut params = json!({"surface_id": sid, "text": text});
            if rest.iter().any(|a| a == "--no-hold") {
                params["hold_ms"] = json!(0);
            } else {
                params["hold_ms"] = json!(
                    arg_after(rest, "--hold")
                        .map(|ms| ms.parse::<u64>())
                        .transpose()
                        .map_err(|_| "send: --hold must be milliseconds")?
                        .unwrap_or(2000)
                );
            }
            c.call("surface.send_text", params)?;
        }

        "send-key" => {
            let pos = positional(rest);
            let sid = pos.first().ok_or("send-key: missing SURFACE_ID")?;
            let key = pos.get(1).ok_or("send-key: missing KEY")?;
            c.call("surface.send_key", json!({"surface_id": sid, "key": key}))?;
        }

        "read" => {
            let pos = positional(rest);
            let sid = pos.first().ok_or("read: missing SURFACE_ID")?;
            let mut params = json!({"surface_id": sid, "scope": "screen"});
            if rest.iter().any(|a| a == "--scrollback") {
                params["scope"] = json!("scrollback");
            }
            if let Some(value) = arg_after(rest, "--max-bytes") {
                let n: u64 = value.parse().map_err(|_| "max-bytes must be a number")?;
                params["max_bytes"] = json!(n);
            }
            let v = c.call("surface.read_text", params)?;
            print!("{}", v["text"].as_str().unwrap_or(""));
        }

        "notify" => {
            let pos = positional(rest);
            let title = pos.join(" ");
            if title.is_empty() {
                return Err("notify: missing TITLE".into());
            }
            let mut params = json!({"title": title});
            if let Some(l) = arg_after(rest, "--level") {
                params["level"] = json!(l);
            }
            if let Some(b) = arg_after(rest, "--body") {
                params["body"] = json!(b);
            }
            c.call("notification.create", params)?;
        }

        "agent-register" => {
            let pos = positional(rest);
            let sid = pos.first().ok_or("agent-register: missing SURFACE_ID")?;
            let mut params = json!({"surface_id": sid});
            if let Some(p) = arg_after(rest, "--provider") {
                params["provider"] = json!(p);
            }
            if let Some(n) = arg_after(rest, "--name") {
                params["name"] = json!(n);
            }
            if let Some(id) = arg_after(rest, "--id") {
                params["agent_id"] = json!(id);
            }
            if let Some(parent) = arg_after(rest, "--parent") {
                params["parent"] = json!(parent);
            }
            let v = c.call("agent.register", params)?;
            println!("{}", v["agent"]["id"].as_str().unwrap_or("?"));
        }

        "agent-set" => {
            let pos = positional(rest);
            let mut aid = pos.first().cloned();
            if aid.is_none()
                && let Some(surface) = arg_after(rest, "--surface")
            {
                aid = Some(agent_for_surface(&mut c, &surface)?);
            }
            if aid.is_none() {
                aid = std::env::var("BERTH_AGENT_ID")
                    .ok()
                    .filter(|s| !s.is_empty());
            }
            let aid = aid.ok_or("agent-set: missing AGENT_ID or --surface")?;
            let mut params = json!({"agent_id": aid});
            if let Some(s) = arg_after(rest, "--state") {
                params["state"] = json!(s);
            }
            if let Some(d) = arg_after(rest, "--detail") {
                params["detail"] = json!(d);
            }
            if let Some(p) = arg_after(rest, "--progress") {
                let f: f64 = p.parse().map_err(|_| "progress must be 0..1")?;
                params["progress"] = json!(f);
            }
            if let Some(r) = arg_after(rest, "--session-ref") {
                ensure_resume_payload(&mut c, &aid, &r, None)?;
                params["session_ref"] = json!(r);
            }
            if rest.iter().any(|a| a == "--clear-progress") {
                params["clear_progress"] = json!(true);
            }
            c.call("agent.update", params)?;
        }

        "mute" => {
            let providers: Vec<String> = positional(rest)
                .iter()
                .flat_map(|arg| arg.split(','))
                .map(str::trim)
                .filter(|arg| !arg.is_empty())
                .map(str::to_string)
                .collect();
            c.call("agent.mute", json!({"providers": providers}))?;
        }

        "agent-usage" => {
            let pos = positional(rest);
            let aid = pos.first().ok_or("agent-usage: missing AGENT_ID")?;
            let mut params = json!({"agent_id": aid});
            if let Some(v) = arg_after(rest, "--tokens-in") {
                params["tokens_in"] =
                    json!(v.parse::<u64>().map_err(|_| "tokens-in must be a number")?);
            }
            if let Some(v) = arg_after(rest, "--tokens-out") {
                params["tokens_out"] = json!(
                    v.parse::<u64>()
                        .map_err(|_| "tokens-out must be a number")?
                );
            }
            if let Some(v) = arg_after(rest, "--cost") {
                params["cost_usd"] = json!(v.parse::<f64>().map_err(|_| "cost must be a number")?);
            }
            c.call("agent.usage", params)?;
        }

        "agent-ack" => {
            let pos = positional(rest);
            let aid = pos.first().ok_or("agent-ack: missing AGENT_ID")?;
            c.call("agent.ack", json!({"agent_id": aid}))?;
        }

        "inbox" => {
            let mut params = json!({});
            if let Some(id) = arg_after(rest, "--workspace") {
                params["workspace_id"] = json!(id);
            }
            if let Some(id) = arg_after(rest, "--agent") {
                params["agent_id"] = json!(id);
            }
            if let Some(value) = arg_after(rest, "--limit") {
                params["limit"] = json!(
                    value
                        .parse::<usize>()
                        .map_err(|_| "inbox: --limit must be a number")?
                );
            }
            let v = c.call("agent.inbox", params)?;
            for event in v["events"].as_array().into_iter().flatten() {
                println!("{}", format_inbox_event(event));
            }
        }

        "hook" => {
            let provider = rest.first().map(String::as_str).unwrap_or_default();
            match provider {
                "claude" => run_claude_hook(&mut c)?,
                "copilot" => {
                    let event = rest.get(1).map(String::as_str).unwrap_or_default();
                    run_copilot_hook(&mut c, event)?;
                }
                "cmd" => {
                    let event = rest.get(1).map(String::as_str).unwrap_or_default();
                    run_cmd_hook(&mut c, event)?;
                }
                "gemini" => {
                    let event = rest.get(1).map(String::as_str).unwrap_or_default();
                    run_gemini_hook(&mut c, event)?;
                }
                "cursor" => {
                    let event = rest.get(1).map(String::as_str).unwrap_or_default();
                    run_cursor_hook(&mut c, event)?;
                }
                other => return Err(format!("hook: unknown provider {other}")),
            }
        }

        "run" => {
            let sep = rest
                .iter()
                .position(|a| a == "--")
                .ok_or("run: expected `-- <argv…>`")?;
            let flags = &rest[..sep];
            let argv = &rest[sep + 1..];
            if argv.is_empty() {
                return Err("run: missing command after --".into());
            }
            let program = resolve_program(&argv[0])
                .ok_or_else(|| format!("run: {} not found on PATH", argv[0]))?;
            let mut argv = argv.to_vec();
            argv[0] = program;
            let cwd = arg_after(flags, "--cwd").or_else(|| {
                std::env::current_dir()
                    .ok()
                    .map(|p| p.display().to_string())
            });
            let provider = arg_after(flags, "--provider").unwrap_or_else(|| provider_for(&argv));
            let name = arg_after(flags, "--name")
                .unwrap_or_else(|| program_basename(&argv[0]).to_string());
            if flags.iter().any(|a| a == "--bypass") {
                match berth_core::providers::by_id(&provider) {
                    Some(p) if !p.bypass.is_empty() => {
                        argv = berth_core::providers::with_bypass(p, &argv);
                    }
                    _ => {
                        return Err(format!(
                            "run: no permission-bypass flag is known for provider {provider}"
                        ));
                    }
                }
            }

            let listed = c.call("workspace.list", json!({}))?;
            if listed["workspaces"].as_array().is_none_or(|w| w.is_empty()) {
                c.call("workspace.create", json!({"name": "agents"}))?;
            }

            // Without a target, `surface.create` lands in the selected
            // workspace's pane rather than the caller's.
            let pane_id = match (arg_after(flags, "--workspace"), arg_after(flags, "--pane")) {
                (Some(_), Some(_)) => {
                    return Err("run: --workspace and --pane are mutually exclusive".into());
                }
                (_, Some(pane)) => Some(pane),
                (Some(workspace), None) => {
                    let found = c.call("surface.list", json!({"workspace_id": workspace}))?;
                    let pane = found["surfaces"]
                        .as_array()
                        .and_then(|s| s.first())
                        .and_then(|s| s["pane_id"].as_str())
                        .ok_or_else(|| format!("run: workspace {workspace} has no pane"))?;
                    Some(pane.to_string())
                }
                (None, None) => None,
            };
            let focus = !flags.iter().any(|a| a == "--no-focus");
            // Started from inside an agent's terminal, the new agent is its
            // child, so `berth report` finds its way home. An explicit
            // --parent wins, and a session outside any agent has none.
            let parent = arg_after(flags, "--parent").or_else(|| {
                std::env::var("BERTH_AGENT_ID")
                    .ok()
                    .filter(|id| !id.is_empty())
            });

            let id = agent_id();
            let mut env = vec![vec!["BERTH_AGENT_ID".to_string(), id.clone()]];
            if let Ok(path) = std::env::var("PATH") {
                env.push(vec!["PATH".to_string(), path]);
            }
            let mut request = json!({
                "argv": argv,
                "cwd": cwd.clone(),
                "env": env,
                "focus": focus,
            });
            if let Some(pane) = pane_id {
                request["pane_id"] = json!(pane);
            }
            let created = c.call("surface.create", request)?;
            let surface_id = created["surface_id"]
                .as_str()
                .ok_or("surface.create returned no surface id")?;
            let mut register = json!({
                "surface_id": surface_id,
                "agent_id": id,
                "provider": provider,
                "name": name,
                "resume": {"argv": argv, "cwd": cwd, "env": env, "session_ref": null},
            });
            if let Some(parent) = parent {
                register["parent"] = json!(parent);
            }
            c.call("agent.register", register)?;
            println!("{surface_id}");
        }

        "report" => {
            let pos = positional(rest);
            let message = pos.join(" ");
            if message.is_empty() {
                return Err("report: missing MESSAGE".into());
            }
            let agent_id = match arg_after(rest, "--agent") {
                Some(id) => id,
                None => hook_agent(&mut c)?,
            };
            let v = c.call(
                "agent.report",
                json!({"agent_id": agent_id, "message": message}),
            )?;
            println!("{}", v["agent"]["id"].as_str().unwrap_or(""));
        }

        "wait" => {
            let pos = positional(rest);
            let selector = pos.first().ok_or("wait: missing AGENT_OR_SURFACE")?;
            let until: Vec<String> = match arg_after(rest, "--until") {
                Some(list) => list
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect(),
                None => ["done", "errored", "blocked", "waiting_input"]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            };
            let timeout = arg_after(rest, "--timeout")
                .map(|ms| ms.parse::<u64>())
                .transpose()
                .map_err(|_| "wait: timeout must be milliseconds")?;
            let children = rest.iter().any(|a| a == "--children");
            c.wait_until(selector, &until, timeout, children)?;
        }

        "events" => {
            let types = arg_after(rest, "--types").map(|t| {
                t.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            });
            let since = arg_after(rest, "--since")
                .map(|s| s.parse::<u64>())
                .transpose()
                .map_err(|_| "since must be a sequence number")?;
            c.stream_events(types, since)?;
        }

        "snapshot" => {
            let v = c.call("session.dump", json!({}))?;
            println!("{}", serde_json::to_string_pretty(&v["session"]).unwrap());
        }

        "active" => {
            let v = c.call("workspace.list", json!({}))?;
            println!("{}", v["selected_surface"].as_str().unwrap_or(""));
        }

        other => {
            eprintln!("unknown command: {other}\n\n{USAGE}");
            return Err(String::new());
        }
    }
    Ok(())
}

fn print_ls(workspaces: &Value, surfaces: &Value, agents: &Value) {
    let empty = vec![];
    let ws = workspaces["workspaces"].as_array().unwrap_or(&empty);
    let sfs = surfaces["surfaces"].as_array().unwrap_or(&empty);
    let ags = agents["agents"].as_array().unwrap_or(&empty);

    for w in ws {
        let wid = w["id"].as_str().unwrap_or("?");
        let count = sfs
            .iter()
            .filter(|s| s["workspace_id"].as_str() == Some(wid))
            .count();
        let unread = w["unread"].as_u64().unwrap_or(0);
        let marker = if unread > 0 {
            format!(" ●{unread}")
        } else {
            String::new()
        };
        println!("{wid}  {}{marker}", w["name"].as_str().unwrap_or("?"),);
        println!("  {count} surface(s)");
        for a in ags
            .iter()
            .filter(|a| a["workspace_id"].as_str() == Some(wid))
        {
            println!(
                "  └ {}  [{}]  {}",
                a["name"].as_str().unwrap_or("?"),
                a["state"].as_str().unwrap_or("?"),
                a["detail"].as_str().unwrap_or("")
            );
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.is_empty() => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("berth: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_rows_read_time_agent_transition_and_detail() {
        let event = json!({
            "ts_ms": 1_700_000_000_000u64,
            "agent_name": "fix-auth",
            "kind": "state",
            "from": "thinking",
            "to": "tool",
            "detail": "pnpm test",
        });
        assert_eq!(
            format_inbox_event(&event),
            "22:13:20 fix-auth             state thinking->tool  pnpm test"
        );

        let level = json!({
            "ts_ms": 0,
            "agent_name": "a",
            "kind": "notification",
            "level": "error",
        });
        assert_eq!(
            format_inbox_event(&level),
            "00:00:00 a                    notification error"
        );
    }

    #[test]
    fn hello_protocol_mismatch_is_refused() {
        assert!(check_hello(r#"{"event":"hello","data":{"protocol":1}}"#).is_ok());
        let bad = format!(
            r#"{{"event":"hello","data":{{"protocol":{}}}}}"#,
            berth_core::protocol::PROTOCOL_VERSION + 1
        );
        assert!(check_hello(&bad).is_err());
    }

    #[test]
    fn a_refusal_line_is_surfaced_as_a_handshake_error() {
        let line = r#"{"id":null,"ok":false,"error":{"code":"rate_limited","message":"too many connections"}}"#;
        let error = check_hello(line).expect_err("a refusal must not look like a greeting");
        assert!(error.contains("rate_limited"), "{error}");
        assert!(error.contains("too many connections"), "{error}");
    }

    #[test]
    fn claude_hooks_map_to_agent_states() {
        assert_eq!(
            claude_hook_state("SessionStart", ""),
            Some(("idle", "session started"))
        );
        assert_eq!(
            claude_hook_state("UserPromptSubmit", ""),
            Some(("thinking", "working"))
        );
        assert_eq!(
            claude_hook_state("PreToolUse", "Bash"),
            Some(("tool", "Bash"))
        );
        assert_eq!(
            claude_hook_state("Notification", "Claude needs your permission to use Bash"),
            Some(("blocked", "Claude needs your permission to use Bash"))
        );
        assert_eq!(
            claude_hook_state("Notification", "Claude is waiting for your input"),
            Some(("waiting_input", "Claude is waiting for your input"))
        );
        assert_eq!(claude_hook_state("UnknownEvent", ""), None);
    }

    #[test]
    fn a_hook_resume_payload_carries_the_ref_and_the_shell_path() {
        let payload = resume_payload(
            "sess-9",
            "/work/project",
            Some("/opt/homebrew/bin:/Users/me/.local/bin:/usr/bin"),
        );
        assert_eq!(payload["argv"], json!([]));
        assert_eq!(payload["cwd"], "/work/project");
        assert_eq!(payload["session_ref"], "sess-9");
        assert_eq!(
            payload["env"],
            json!([["PATH", "/opt/homebrew/bin:/Users/me/.local/bin:/usr/bin"]])
        );
    }

    #[test]
    fn a_hook_resume_payload_without_a_path_has_an_empty_env() {
        let payload = resume_payload("sess-9", "/tmp", None);
        assert_eq!(payload["env"], json!([]));
    }

    #[test]
    fn copilot_hooks_map_to_agent_states() {
        assert_eq!(
            copilot_hook_state("agentStop"),
            Some(("idle", "turn complete"))
        );
        assert_eq!(
            copilot_hook_state("sessionEnd"),
            Some(("done", "session ended"))
        );
        assert_eq!(
            copilot_hook_state("preCompact"),
            Some(("thinking", "compacting context"))
        );
        assert_eq!(copilot_hook_state("unknown"), None);
    }

    #[test]
    fn copilot_hook_settings_cover_the_known_events() {
        let settings = copilot_hook_settings("/opt/berth");
        assert_eq!(settings["version"], 1);
        for event in ["agentStop", "preCompact", "sessionEnd"] {
            let command = settings["hooks"][event][0]["bash"].as_str().unwrap();
            assert!(command.contains("hook copilot"));
            assert!(command.contains(event));
        }
    }

    #[test]
    fn cmd_hooks_map_to_agent_states() {
        assert_eq!(
            cmd_hook_state("SessionStart", ""),
            Some(("idle", "session started"))
        );
        assert_eq!(
            cmd_hook_state("PreToolUse", "SHELL"),
            Some(("tool", "SHELL"))
        );
        assert_eq!(
            cmd_hook_state("PostToolUse", "SHELL"),
            Some(("thinking", "thinking"))
        );
        assert_eq!(cmd_hook_state("Stop", ""), Some(("idle", "turn complete")));
        assert_eq!(cmd_hook_state("UnknownEvent", ""), None);
    }

    #[test]
    fn cmd_hook_settings_cover_the_known_events() {
        let settings = cmd_hook_settings("/opt/berth");
        for event in CMD_HOOK_EVENTS {
            let command = settings["hooks"][event][0]["hooks"][0]["command"]
                .as_str()
                .unwrap();
            assert!(command.contains("hook cmd"));
            assert!(command.contains(event));
        }
        // A matcher on SessionStart/Stop would stop the hook firing entirely.
        assert!(
            settings["hooks"]["SessionStart"][0]
                .get("matcher")
                .is_none()
        );
        assert!(settings["hooks"]["Stop"][0].get("matcher").is_none());
    }

    #[test]
    fn gemini_hooks_map_to_agent_states() {
        assert_eq!(
            gemini_hook_state("SessionStart", ""),
            Some(("idle", "session started"))
        );
        assert_eq!(
            gemini_hook_state("BeforeAgent", ""),
            Some(("thinking", "working"))
        );
        assert_eq!(
            gemini_hook_state("BeforeTool", "run_shell_command"),
            Some(("tool", "run_shell_command"))
        );
        assert_eq!(
            gemini_hook_state("AfterTool", "run_shell_command"),
            Some(("thinking", "thinking"))
        );
        assert_eq!(
            gemini_hook_state("AfterAgent", ""),
            Some(("idle", "turn complete"))
        );
        assert_eq!(
            gemini_hook_state("Notification", "Tool permission required"),
            Some(("blocked", "Tool permission required"))
        );
        assert_eq!(
            gemini_hook_state("SessionEnd", ""),
            Some(("done", "session ended"))
        );
        assert_eq!(gemini_hook_state("Unknown", ""), None);
    }

    #[test]
    fn gemini_hook_settings_cover_the_known_events() {
        let settings = gemini_hook_settings("/opt/berth");
        for event in GEMINI_HOOK_EVENTS {
            let entry = &settings["hooks"][event][0];
            assert_eq!(entry["matcher"], "*");
            let command = entry["hooks"][0]["command"].as_str().unwrap();
            assert!(command.contains("hook gemini"));
            assert!(command.contains(event));
        }
    }

    #[test]
    fn cursor_hooks_map_to_agent_states() {
        assert_eq!(
            cursor_hook_state("sessionStart", ""),
            Some(("idle", "session started"))
        );
        assert_eq!(
            cursor_hook_state("beforeSubmitPrompt", ""),
            Some(("thinking", "working"))
        );
        assert_eq!(
            cursor_hook_state("preToolUse", "Shell"),
            Some(("tool", "Shell"))
        );
        assert_eq!(
            cursor_hook_state("postToolUse", "Shell"),
            Some(("thinking", "thinking"))
        );
        assert_eq!(
            cursor_hook_state("stop", ""),
            Some(("idle", "turn complete"))
        );
        assert_eq!(
            cursor_hook_state("sessionEnd", ""),
            Some(("done", "session ended"))
        );
        assert_eq!(cursor_hook_state("unknown", ""), None);
    }

    #[test]
    fn cursor_hook_settings_have_version_one_and_the_known_events() {
        let settings = cursor_hook_settings("/opt/berth");
        assert_eq!(settings["version"], 1);
        for event in CURSOR_HOOK_EVENTS {
            let command = settings["hooks"][event][0]["command"].as_str().unwrap();
            assert!(command.contains("hook cursor"));
            assert!(command.contains(event));
        }
    }

    #[test]
    fn amp_plugin_uses_berth_agent_set_and_lifecycle_events() {
        let plugin = amp_plugin("/opt/berth");
        assert!(plugin.contains("const BERTH = \"/opt/berth\""));
        assert!(plugin.contains("session.start"));
        assert!(plugin.contains("agent.start"));
        assert!(plugin.contains("agent.end"));
        assert!(plugin.contains("agent-set"));
    }

    #[test]
    fn provider_for_recognises_command_code() {
        assert_eq!(provider_for(&["command-code".to_string()]), "command-code");
        assert_eq!(provider_for(&["cmdc".to_string()]), "command-code");
        assert_eq!(provider_for(&["cmdc.exe".to_string()]), "command-code");
        if cfg!(not(windows)) {
            assert_eq!(provider_for(&["cmd".to_string()]), "command-code");
        } else {
            assert_eq!(provider_for(&["cmd".to_string()]), "custom");
        }
        // A loose prefix must not swallow unrelated programs.
        assert_eq!(provider_for(&["cmdfoo".to_string()]), "custom");
    }

    #[test]
    fn provider_for_covers_every_detected_provider() {
        assert_eq!(provider_for(&["gemini".to_string()]), "gemini");
        assert_eq!(provider_for(&["cursor-agent".to_string()]), "cursor");
        assert_eq!(provider_for(&["amp".to_string()]), "amp");
        assert_eq!(provider_for(&["copilot".to_string()]), "copilot");
        assert_eq!(provider_for(&["claude".to_string()]), "claude-code");
        assert_eq!(provider_for(&["codex".to_string()]), "codex");
        assert_eq!(provider_for(&["opencode".to_string()]), "opencode");
    }

    #[test]
    fn claude_settings_cover_every_hook_event() {
        let settings = claude_hook_settings("/opt/berth");
        for event in CLAUDE_HOOK_EVENTS {
            assert!(
                settings["hooks"][event].is_array(),
                "missing hook for {event}"
            );
        }
        let command = settings["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(command.contains("hook claude"));
        assert!(!command.contains('\''));
    }

    #[test]
    fn opencode_plugin_uses_the_installed_berth_path() {
        let plugin = opencode_plugin("/opt/berth");
        assert!(plugin.contains("const BERTH = \"/opt/berth\""));
        assert!(plugin.contains("BERTH_AGENT_ID"));
        assert!(plugin.contains("permission.updated"));
    }

    #[test]
    fn opencode_plugin_is_a_v2_definition() {
        // OpenCode V2 rejects a bare handler export with
        // "Expected object at [\"default\"]". Guard the exact schema it asks
        // for: a Plugin.define object with an id and a setup/effect function.
        let plugin = opencode_plugin("/opt/berth");
        assert!(plugin.contains("import { Plugin } from \"@opencode/plugin\""));
        assert!(plugin.contains("export default Plugin.define({"));
        assert!(plugin.contains("id: \"berth\""));
        assert!(plugin.contains("async setup(ctx)"));
        assert!(plugin.contains("ctx.event.subscribe"));
        assert!(plugin.contains("return () => controller.abort()"));
        assert!(!plugin.contains("export default BerthPlugin"));
        assert!(!plugin.contains("event: async ({ event })"));
    }

    #[cfg(unix)]
    #[test]
    fn given_a_symlinked_settings_file_when_installed_then_the_link_survives() {
        let root = std::env::temp_dir().join(format!("berth-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("real")).unwrap();
        let target = root.join("real/settings.json");
        std::fs::write(&target, "{}").unwrap();
        let link = root.join("settings.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        write_atomic(&link, "{\"hooks\":{}}").unwrap();

        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "{\"hooks\":{}}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
