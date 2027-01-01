//! Typed client integration tests against a real `berth-server`.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use berth_client::{Client, ClientError, ErrorCode};
use berth_core::{AppState, NullOps};
use berth_server::{Server, ServerConfig, SocketMode};
use serde_json::json;

fn endpoint(tag: &str) -> PathBuf {
    #[cfg(unix)]
    {
        let path = std::env::temp_dir().join(format!(
            "berth-client-test-{}-{tag}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }
    #[cfg(windows)]
    {
        PathBuf::from(format!(
            r"\\.\pipe\berth-client-test-{}-{tag}",
            std::process::id()
        ))
    }
}

fn start(tag: &str) -> (PathBuf, berth_server::ServerHandle) {
    let path = endpoint(tag);
    let server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");
    std::thread::sleep(Duration::from_millis(10));
    (path, server)
}

#[test]
fn connect_identifies_and_typed_methods_round_trip() {
    let (path, mut server) = start("typed");
    let mut client = Client::connect(&path).expect("connect");

    let hello = client.server();
    assert_eq!(hello.protocol, 1);
    assert_eq!(hello.app, "Berth");
    assert_eq!(
        hello
            .client
            .as_ref()
            .and_then(|client| client.name.as_deref()),
        Some("berth-client")
    );
    assert_eq!(
        hello
            .client
            .as_ref()
            .and_then(|client| client.version.as_deref()),
        Some(env!("CARGO_PKG_VERSION"))
    );

    let capabilities = client.capabilities().expect("capabilities");
    assert_eq!(capabilities.protocol, 1);
    assert!(capabilities.methods.iter().any(|m| m == "system.clients"));
    assert!(capabilities.events.iter().any(|e| e == "surface.renamed"));

    let clients = client.clients().expect("clients");
    assert!(
        clients
            .iter()
            .any(|client| client.name.as_deref() == Some("berth-client"))
    );

    client
        .call("workspace.create", json!({"name": "typed"}))
        .expect("create workspace");
    let workspaces = client.workspaces().expect("workspaces");
    assert_eq!(workspaces.len(), 1);
    assert_eq!(workspaces[0].name, "typed");
    assert!(client.agents(None).expect("agents").is_empty());
    assert!(
        client
            .notifications(false)
            .expect("notifications")
            .is_empty()
    );
    let snapshot = client.snapshot().expect("snapshot");
    assert_eq!(snapshot.workspaces.len(), 1);

    server.stop();
}

#[test]
fn subscription_queues_events_that_arrive_during_a_request() {
    let (path, mut server) = start("events");
    let mut client = Client::connect(&path).expect("connect");
    client
        .subscribe(Some(&["workspace.created"]), Some(0))
        .expect("subscribe");
    client
        .call("workspace.create", json!({"name": "watched"}))
        .expect("create workspace");
    let event = client.next_event().expect("event");
    assert_eq!(event.event, "workspace.created");
    assert_eq!(event.data["name"], "watched");
    server.stop();
}

#[test]
fn server_errors_surface_as_typed_remote_errors() {
    let (path, mut server) = start("error");
    let mut client = Client::connect(&path).expect("connect");
    let error = client
        .call("does.not_exist", json!({}))
        .expect_err("unknown method must fail");
    match error {
        ClientError::Remote { code, .. } => assert_eq!(code, ErrorCode::MethodNotFound),
        other => panic!("expected a remote error, got {other:?}"),
    }
    server.stop();
}
