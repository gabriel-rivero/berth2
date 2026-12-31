//! End-to-end transport tests against a real local socket. These run on
//! Linux, macOS and Windows in CI; no GUI and no Ghostty required.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use berth_core::{AppState, NullOps};
use berth_server::{RateLimit, Server, ServerConfig, SocketMode};
use berth_transport::LocalStream;
use serde_json::{Value, json};

fn endpoint(tag: &str) -> PathBuf {
    #[cfg(unix)]
    {
        let path = std::env::temp_dir().join(format!(
            "berth-server-test-{}-{tag}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }
    #[cfg(windows)]
    {
        PathBuf::from(format!(
            r"\\.\pipe\berth-server-test-{}-{tag}",
            std::process::id()
        ))
    }
}

fn connect(path: &std::path::Path) -> LocalStream {
    let mut last = None;
    for _ in 0..100 {
        match berth_transport::connect(path) {
            Ok(stream) => return stream,
            Err(error) => {
                last = Some(error);
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    panic!("connect failed: {last:?}");
}

fn read_line(reader: &mut BufReader<&LocalStream>) -> Value {
    let mut line = String::new();
    reader.read_line(&mut line).expect("read line");
    serde_json::from_str(line.trim()).unwrap_or_else(|e| panic!("{e}: {line:?}"))
}

/// Send a request and collect events until its response arrives.
fn request(
    stream: &LocalStream,
    reader: &mut BufReader<&LocalStream>,
    body: Value,
) -> (Value, Vec<Value>) {
    let id = body["id"].clone();
    (&*stream)
        .write_all(format!("{body}\n").as_bytes())
        .expect("write request");
    let mut events = Vec::new();
    loop {
        let value = read_line(reader);
        if value.get("id") == Some(&id) {
            return (value, events);
        }
        events.push(value);
    }
}

#[test]
fn handshake_auth_mutations_and_session_save() {
    let path = endpoint("handshake");
    let state = Arc::new(Mutex::new(AppState::default()));
    let saves = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&saves);
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Local).token("s3cret"),
        state,
        Arc::new(NullOps),
    )
    .on_session_save(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }))
    .start()
    .expect("server starts");

    let stream = connect(server.path());
    let mut reader = BufReader::new(&stream);

    // 1. The greeting is an event, not a response, and reports the real mode.
    let hello = read_line(&mut reader);
    assert_eq!(hello["event"], "hello");
    assert_eq!(hello["data"]["protocol"], 1);
    assert_eq!(hello["data"]["auth"], "local");

    // 2. Read-only methods need no token.
    let (listed, events) = request(
        &stream,
        &mut reader,
        json!({"id": 1, "method": "workspace.list", "params": {}}),
    );
    assert_eq!(listed["ok"], true);
    assert!(events.is_empty());

    // 3. Mutations do.
    let (denied, _) = request(
        &stream,
        &mut reader,
        json!({"id": 2, "method": "workspace.create", "params": {"name": "nope"}}),
    );
    assert_eq!(denied["ok"], false);
    assert_eq!(denied["error"]["code"], "permission_denied");

    // 4. With the token the workspace exists and its event reaches us.
    let (created, _) = request(
        &stream,
        &mut reader,
        json!({
            "id": 3,
            "method": "workspace.create",
            "params": {"name": "portable"},
            "token": "s3cret",
        }),
    );
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(created["result"]["workspace"]["name"], "portable");

    // 5. Subscriptions replay and then receive live events.
    let (subscribed, replayed) = request(
        &stream,
        &mut reader,
        json!({
            "id": 4,
            "method": "events.subscribe",
            "params": {"types": ["workspace.created"], "since": 0},
        }),
    );
    assert_eq!(subscribed["ok"], true);
    assert!(
        replayed
            .iter()
            .any(|event| event["event"] == "workspace.created"),
        "replay should include the earlier creation: {replayed:?}"
    );

    let (second, live) = request(
        &stream,
        &mut reader,
        json!({
            "id": 5,
            "method": "workspace.create",
            "params": {"name": "second"},
            "token": "s3cret",
        }),
    );
    assert_eq!(second["ok"], true, "{second}");
    assert!(
        live.iter()
            .any(|event| event["event"] == "workspace.created"),
        "live event missing: {live:?}"
    );

    // 6. session.save is shell policy, forwarded exactly once.
    let (saved, _) = request(
        &stream,
        &mut reader,
        json!({"id": 6, "method": "session.save", "params": {}, "token": "s3cret"}),
    );
    assert_eq!(saved["ok"], true);
    assert_eq!(saves.load(Ordering::SeqCst), 1);
    assert!(
        !saved["result"]["path"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
    );

    server.stop();
}

#[test]
fn a_second_server_is_refused_and_stop_releases_the_endpoint() {
    let path = endpoint("ownership");
    let start = || {
        Server::new(
            ServerConfig::new(path.clone(), SocketMode::Trusted),
            Arc::new(Mutex::new(AppState::default())),
            Arc::new(NullOps),
        )
        .start()
    };
    let mut first = start().expect("first server starts");
    let second = start().expect_err("second server must not steal the endpoint");
    assert_eq!(second.kind(), std::io::ErrorKind::AddrInUse);
    first.stop();
    let mut third = start().expect("the endpoint lock is released on stop");
    third.stop();
}

#[test]
fn clients_report_identity_and_get_distinct_ids() {
    let path = endpoint("identity");
    let mut server = Server::new(
        ServerConfig::new(path, SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let first = connect(server.path());
    let mut first_reader = BufReader::new(&first);
    let _greeting = read_line(&mut first_reader);
    let (first_hello, _) = request(
        &first,
        &mut first_reader,
        json!({
            "id": 1,
            "method": "system.hello",
            "params": {"client_name": "tester-a", "client_version": "1.2.3"},
        }),
    );
    assert_eq!(first_hello["ok"], true, "{first_hello}");
    assert_eq!(first_hello["result"]["client"]["name"], "tester-a");
    assert_eq!(first_hello["result"]["client"]["version"], "1.2.3");
    assert!(
        first_hello["result"]["client"]["connected_ms"]
            .as_u64()
            .is_some()
    );

    let second = connect(server.path());
    let mut second_reader = BufReader::new(&second);
    let _greeting = read_line(&mut second_reader);
    let (second_hello, _) = request(
        &second,
        &mut second_reader,
        json!({
            "id": 1,
            "method": "system.hello",
            "params": {"client_name": "tester-b", "client_version": "4.5.6"},
        }),
    );
    assert_eq!(second_hello["result"]["client"]["name"], "tester-b");
    let first_id = first_hello["result"]["client"]["id"].as_u64().unwrap();
    let second_id = second_hello["result"]["client"]["id"].as_u64().unwrap();
    assert_ne!(first_id, second_id);

    let (listed, _) = request(
        &first,
        &mut first_reader,
        json!({"id": 2, "method": "system.clients", "params": {}}),
    );
    assert_eq!(listed["ok"], true, "{listed}");
    let clients = listed["result"]["clients"].as_array().unwrap();
    assert_eq!(clients.len(), 2);
    assert!(
        clients
            .iter()
            .any(|client| client["id"] == first_id && client["name"] == "tester-a")
    );
    assert!(
        clients
            .iter()
            .any(|client| client["id"] == second_id && client["name"] == "tester-b")
    );

    server.stop();
}

#[test]
fn audit_records_identity_and_outcome_without_tokens_or_payloads() {
    let path = endpoint("audit");
    let audit_path =
        std::env::temp_dir().join(format!("berth-server-audit-{}.ndjson", std::process::id()));
    let _ = std::fs::remove_file(&audit_path);
    let config = ServerConfig::new(path, SocketMode::Local)
        .token("s3cret")
        .with_audit_path(Some(audit_path.clone()));
    let mut server = Server::new(
        config,
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let stream = connect(server.path());
    let mut reader = BufReader::new(&stream);
    let _greeting = read_line(&mut reader);
    let (hello, _) = request(
        &stream,
        &mut reader,
        json!({
            "id": 1,
            "method": "system.hello",
            "params": {"client_name": "audit-client", "client_version": "0.9"},
        }),
    );
    assert_eq!(hello["ok"], true, "{hello}");
    let (listed, _) = request(
        &stream,
        &mut reader,
        json!({"id": 2, "method": "workspace.list", "params": {}}),
    );
    assert_eq!(listed["ok"], true, "{listed}");
    let (denied, _) = request(
        &stream,
        &mut reader,
        json!({
            "id": 3,
            "method": "workspace.create",
            "params": {"name": "secret-payload"},
        }),
    );
    assert_eq!(denied["error"]["code"], "permission_denied");
    let (unknown, _) = request(
        &stream,
        &mut reader,
        json!({"id": 4, "method": format!("system.{}", "x".repeat(200)), "params": {}}),
    );
    assert_eq!(unknown["error"]["code"], "method_not_found");

    let text = std::fs::read_to_string(&audit_path).expect("audit file exists");
    assert!(!text.contains("s3cret"));
    assert!(!text.contains("secret-payload"));
    assert!(!text.contains("\"token\""));
    let records: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("audit line"))
        .collect();
    let hello_record = records
        .iter()
        .find(|record| record["method"] == "system.hello")
        .expect("hello audited");
    assert_eq!(hello_record["client_name"], "audit-client");
    assert_eq!(hello_record["client_version"], "0.9");
    assert_eq!(hello_record["ok"], true);
    assert!(hello_record.get("error_code").is_none());
    let listed_record = records
        .iter()
        .find(|record| record["method"] == "workspace.list")
        .expect("list audited");
    assert_eq!(listed_record["ok"], true);
    assert_eq!(listed_record["client_name"], "audit-client");
    let denied_record = records
        .iter()
        .find(|record| record["method"] == "workspace.create")
        .expect("denied request audited");
    assert_eq!(denied_record["ok"], false);
    assert_eq!(denied_record["error_code"], "permission_denied");
    assert_eq!(denied_record["client_id"], hello_record["client_id"]);
    let unknown_record = records
        .iter()
        .find(|record| {
            record["method"]
                .as_str()
                .is_some_and(|method| method.starts_with("system.xxx"))
        })
        .expect("unknown method audited");
    assert_eq!(unknown_record["method"].as_str().unwrap().len(), 128);
    assert_eq!(unknown_record["error_code"], "method_not_found");

    server.stop();
    let _ = std::fs::remove_file(&audit_path);
}

#[test]
fn an_oversized_request_gets_payload_too_large_and_a_close() {
    let path = endpoint("oversized");
    let mut config = ServerConfig::new(path, SocketMode::Trusted);
    config.max_line_bytes = 64;
    let mut server = Server::new(
        config,
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let stream = connect(server.path());
    let mut reader = BufReader::new(&stream);
    let _hello = read_line(&mut reader);

    let payload = format!(
        "{{\"id\":1,\"method\":\"system.ping\",\"params\":\"{}\"}}\n",
        "x".repeat(200)
    );
    (&stream).write_all(payload.as_bytes()).unwrap();
    let error = read_line(&mut reader);
    assert_eq!(error["ok"], false);
    assert_eq!(error["error"]["code"], "payload_too_large");

    // The server closes the desynchronised connection.
    let mut line = String::new();
    assert_eq!(reader.read_line(&mut line).unwrap(), 0);

    server.stop();
}

#[test]
fn trusted_mode_accepts_mutations_without_a_token() {
    let path = endpoint("trusted");
    let mut server = Server::new(
        ServerConfig::new(path, SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let stream = connect(server.path());
    let mut reader = BufReader::new(&stream);
    let _hello = read_line(&mut reader);

    let (created, _) = request(
        &stream,
        &mut reader,
        json!({"id": 1, "method": "workspace.create", "params": {"name": "trusted"}}),
    );
    assert_eq!(created["ok"], true, "{created}");

    server.stop();
}

#[test]
fn hello_negotiates_the_protocol_version_server_side() {
    let path = endpoint("negotiate");
    let mut server = Server::new(
        ServerConfig::new(path, SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let stream = connect(server.path());
    let mut reader = BufReader::new(&stream);
    let _greeting = read_line(&mut reader);

    let (accepted, _) = request(
        &stream,
        &mut reader,
        json!({
            "id": 1,
            "method": "system.hello",
            "params": {"client_name": "tester", "protocol": 1},
        }),
    );
    assert_eq!(accepted["ok"], true, "{accepted}");
    assert_eq!(accepted["result"]["protocol"], 1);

    let (rejected, _) = request(
        &stream,
        &mut reader,
        json!({"id": 2, "method": "system.hello", "params": {"protocol": 2}}),
    );
    assert_eq!(rejected["ok"], false, "{rejected}");
    assert_eq!(rejected["error"]["code"], "unsupported");
    assert_eq!(rejected["error"]["data"]["supported"], json!([1]));

    let (legacy, _) = request(
        &stream,
        &mut reader,
        json!({"id": 3, "method": "system.hello", "params": {}}),
    );
    assert_eq!(legacy["ok"], true, "{legacy}");

    server.stop();
}

#[test]
fn a_connection_is_rate_limited_after_its_burst() {
    let path = endpoint("rate");
    let mut config = ServerConfig::new(path, SocketMode::Trusted);
    config.rate_limit = Some(RateLimit {
        requests_per_second: 0,
        burst: 1,
    });
    let mut server = Server::new(
        config,
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let stream = connect(server.path());
    let mut reader = BufReader::new(&stream);
    let _greeting = read_line(&mut reader);

    let (first, _) = request(
        &stream,
        &mut reader,
        json!({"id": 1, "method": "system.ping", "params": {}}),
    );
    assert_eq!(first["ok"], true, "{first}");
    let (second, _) = request(
        &stream,
        &mut reader,
        json!({
            "id": 2,
            "method": "workspace.create",
            "params": {"name": "blocked"},
        }),
    );
    assert_eq!(second["ok"], false, "{second}");
    assert_eq!(second["error"]["code"], "rate_limited");
    assert_eq!(second["id"], 2);

    let fresh = connect(server.path());
    let mut fresh_reader = BufReader::new(&fresh);
    let _greeting = read_line(&mut fresh_reader);
    let (listed, _) = request(
        &fresh,
        &mut fresh_reader,
        json!({"id": 1, "method": "workspace.list", "params": {}}),
    );
    assert_eq!(listed["ok"], true, "{listed}");
    assert_eq!(listed["result"]["workspaces"], json!([]));

    server.stop();
}

#[test]
fn a_connection_over_the_cap_is_refused_and_closing_one_frees_the_slot() {
    let path = endpoint("cap");
    let mut config = ServerConfig::new(path, SocketMode::Trusted);
    config.max_connections = 1;
    let mut server = Server::new(
        config,
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let first = connect(server.path());
    let mut first_reader = BufReader::new(&first);
    let greeting = read_line(&mut first_reader);
    assert_eq!(greeting["event"], "hello");

    let second = connect(server.path());
    let mut second_reader = BufReader::new(&second);
    let refused = read_line(&mut second_reader);
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(refused["error"]["code"], "rate_limited");
    let mut line = String::new();
    assert_eq!(second_reader.read_line(&mut line).unwrap(), 0);

    drop(first);
    let mut admitted = false;
    for _ in 0..100 {
        if let Ok(stream) = berth_transport::connect(server.path()) {
            let mut reader = BufReader::new(&stream);
            let line = read_line(&mut reader);
            if line["event"] == "hello" {
                admitted = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(admitted, "closing the first connection frees the slot");

    server.stop();
}
