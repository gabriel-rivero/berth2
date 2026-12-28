//! The `berth` binary against a real `berth-server`: transport, auth and
//! framing on every desktop OS, with no GUI.

use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use berth_core::{AppState, NullOps};
use berth_server::{Server, ServerConfig, SocketMode};
use serde_json::json;

fn endpoint(tag: &str) -> PathBuf {
    #[cfg(unix)]
    {
        let path =
            std::env::temp_dir().join(format!("berth-cli-test-{}-{tag}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }
    #[cfg(windows)]
    {
        PathBuf::from(format!(
            r"\\.\pipe\berth-cli-test-{}-{tag}",
            std::process::id()
        ))
    }
}

fn berth(path: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_berth"))
        .args(args)
        .env("BERTH_SOCKET_PATH", path)
        .env_remove("BERTH_TOKEN")
        .output()
        .expect("run berth")
}

/// Runs `berth` with `BERTH_SURFACE_ID` set, the way it sees things from
/// inside a pane.
fn berth_in(path: &std::path::Path, surface: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_berth"))
        .args(args)
        .env("BERTH_SOCKET_PATH", path)
        .env("BERTH_SURFACE_ID", surface)
        .env_remove("BERTH_TOKEN")
        .output()
        .expect("run berth")
}

fn json_of(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).expect("JSON stdout")
}

#[test]
fn cli_identifies_itself_in_the_audit_trail() {
    let path = endpoint("identity");
    let audit_path =
        std::env::temp_dir().join(format!("berth-cli-audit-{}.ndjson", std::process::id()));
    let _ = std::fs::remove_file(&audit_path);
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted)
            .with_audit_path(Some(audit_path.clone())),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");
    let listed = berth(&path, &["ls", "--json"]);
    assert!(listed.status.success(), "{listed:?}");
    let text = std::fs::read_to_string(&audit_path).expect("audit file exists");
    assert!(text.contains("\"method\":\"system.hello\""), "{text}");
    assert!(text.contains("\"client_name\":\"berth-cli\""), "{text}");
    server.stop();
    let _ = std::fs::remove_file(&audit_path);
}

#[test]
fn cli_round_trips_workspaces_over_the_portable_transport() {
    let path = endpoint("roundtrip");
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let ping = berth(server.path(), &["ping"]);
    assert!(ping.status.success(), "{ping:?}");
    assert!(String::from_utf8_lossy(&ping.stdout).contains("pong"));

    let created = berth(server.path(), &["new", "--name", "portable"]);
    assert!(
        created.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&created.stderr)
    );
    let workspace_id = String::from_utf8_lossy(&created.stdout).trim().to_string();
    assert!(workspace_id.starts_with("ws_"), "{workspace_id}");

    let listed = berth(server.path(), &["ls", "--json"]);
    assert!(listed.status.success());
    let json: serde_json::Value =
        serde_json::from_slice(&listed.stdout).expect("ls --json is JSON");
    assert_eq!(json["workspaces"][0]["name"], "portable");
    assert_eq!(json["selected_workspace"], workspace_id);

    let schema = berth(server.path(), &["schema"]);
    assert!(schema.status.success());
    let schema: serde_json::Value = serde_json::from_slice(&schema.stdout).expect("schema JSON");
    assert!(schema["methods"].as_array().is_some_and(|m| !m.is_empty()));

    server.stop();
}

#[test]
fn cli_drives_windows_pane_zoom_and_tab_moves() {
    let path = endpoint("windows");
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let created = berth(server.path(), &["new", "--name", "first"]);
    assert!(created.status.success(), "{created:?}");
    let tab = berth(server.path(), &["new-tab"]);
    assert!(tab.status.success(), "{tab:?}");
    let surface_id = String::from_utf8_lossy(&tab.stdout).trim().to_string();
    assert!(surface_id.starts_with("srf_"), "{surface_id}");

    let window = berth(server.path(), &["window", "new", "--name", "second"]);
    assert!(window.status.success(), "{window:?}");
    let window_id = String::from_utf8_lossy(&window.stdout).trim().to_string();
    assert!(window_id.starts_with("wdw_"), "{window_id}");

    let listed = berth(server.path(), &["window", "list", "--json"]);
    assert!(listed.status.success());
    let json: serde_json::Value = serde_json::from_slice(&listed.stdout).expect("window list JSON");
    assert_eq!(json["windows"].as_array().map(Vec::len), Some(2));
    assert_eq!(json["selected_window"], window_id);

    assert!(
        berth(server.path(), &["zoom", &surface_id])
            .status
            .success()
    );
    assert!(
        berth(server.path(), &["zoom", &surface_id, "--off"])
            .status
            .success()
    );
    assert!(berth(server.path(), &["broadcast", "on"]).status.success());
    assert!(
        berth(
            server.path(),
            &["move-tab", &surface_id, "--window", &window_id]
        )
        .status
        .success()
    );
    assert!(
        berth(server.path(), &["restart", &surface_id])
            .status
            .success()
    );
    assert!(
        berth(server.path(), &["duplicate", &surface_id])
            .status
            .success()
    );
    assert!(
        berth(server.path(), &["window", "close", &window_id])
            .status
            .success()
    );

    server.stop();
}

#[test]
fn given_a_selected_workspace_when_run_targets_another_then_it_does_not_steal_the_view() {
    let path = endpoint("delegate");
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let first = berth(server.path(), &["new", "--name", "first"]);
    assert!(first.status.success(), "{first:?}");
    let first_id = String::from_utf8_lossy(&first.stdout).trim().to_string();
    let second = berth(server.path(), &["new", "--name", "second"]);
    assert!(second.status.success(), "{second:?}");
    let second_id = String::from_utf8_lossy(&second.stdout).trim().to_string();

    let before = json_of(&berth(server.path(), &["ls", "--json"]));
    assert_eq!(before["selected_workspace"], json!(second_id));

    // `berth run` resolves the program on PATH; `true` exists everywhere.
    let child = berth(
        server.path(),
        &["run", "--no-focus", "--workspace", &first_id, "--", "true"],
    );
    assert!(child.status.success(), "{child:?}");
    let surface_id = String::from_utf8_lossy(&child.stdout).trim().to_string();
    assert!(surface_id.starts_with("srf_"), "{surface_id}");

    let after = json_of(&berth(server.path(), &["ls", "--json"]));
    assert_eq!(
        after["selected_workspace"], before["selected_workspace"],
        "delegating must not change the selected workspace"
    );

    let active = |json: &serde_json::Value, name: &str| -> serde_json::Value {
        json["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["name"] == json!(name))
            .map(|w| w["active_surface"].clone())
            .unwrap()
    };
    assert_eq!(
        active(&after, "second"),
        active(&before, "second"),
        "the workspace the user is looking at must keep its tab"
    );
    assert_eq!(
        active(&after, "first"),
        active(&before, "first"),
        "the target workspace must not jump to the new tab"
    );

    let created = after["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"].as_str() == Some(&surface_id))
        .expect("the delegated surface");
    assert_eq!(created["workspace_id"], json!(first_id));

    server.stop();
}

#[test]
fn given_run_with_bypass_then_the_agent_launches_with_the_provider_flag() {
    let path = endpoint("bypass");
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    // The pinned provider keeps this test independent of what is installed.
    let child = berth(
        server.path(),
        &["run", "--provider", "claude-code", "--bypass", "--", "true"],
    );
    assert!(child.status.success(), "{child:?}");
    let surface_id = String::from_utf8_lossy(&child.stdout).trim().to_string();

    let listed = json_of(&berth(server.path(), &["ls", "--json"]));
    let agent = listed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["surface_id"].as_str() == Some(&surface_id))
        .expect("the registered agent");
    let argv = agent["resume"]["argv"].as_array().expect("saved argv");
    assert_eq!(
        argv.last().map(|v| v.as_str().unwrap_or_default()),
        Some("--dangerously-skip-permissions"),
        "the bypass flag must be part of the saved launch command: {argv:?}"
    );
    // A Windows PATH hit carries its PATHEXT extension (`true.EXE`).
    assert!(
        argv[0]
            .as_str()
            .and_then(|p| std::path::Path::new(p).file_stem())
            .is_some_and(|stem| stem.eq_ignore_ascii_case("true")),
        "the resolved program stays first: {argv:?}"
    );

    server.stop();
}

#[test]
fn given_run_with_bypass_for_an_unknown_provider_then_it_is_refused() {
    let path = endpoint("bypass-unknown");
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let child = berth(
        server.path(),
        &["run", "--provider", "custom", "--bypass", "--", "true"],
    );
    assert!(!child.status.success(), "{child:?}");
    assert!(
        String::from_utf8_lossy(&child.stderr).contains("no permission-bypass flag"),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );

    server.stop();
}

#[test]
fn given_a_thinking_agent_when_working_runs_then_it_counts_as_busy() {
    let path = endpoint("working");
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    let idle = berth(server.path(), &["working"]);
    assert!(idle.status.success(), "{idle:?}");
    assert_eq!(String::from_utf8_lossy(&idle.stdout).trim(), "idle");

    assert!(
        berth(server.path(), &["new", "--name", "ws"])
            .status
            .success()
    );
    let surface_id = String::from_utf8_lossy(&berth(server.path(), &["new-tab"]).stdout)
        .trim()
        .to_string();
    let agent_id = "agt_worker";
    assert!(
        berth(
            server.path(),
            &[
                "agent-register",
                &surface_id,
                "--provider",
                "claude-code",
                "--name",
                "worker",
                "--id",
                agent_id,
            ]
        )
        .status
        .success()
    );
    assert!(
        berth(
            server.path(),
            &["agent-set", agent_id, "--state", "thinking"]
        )
        .status
        .success()
    );
    let thinking = json_of(&berth(server.path(), &["working", "--json"]));
    assert_eq!(thinking["working"], 1, "{thinking}");

    assert!(
        berth(
            server.path(),
            &["agent-set", agent_id, "--state", "tool", "--detail", "Bash"]
        )
        .status
        .success()
    );

    let busy = berth(server.path(), &["working", "--json"]);
    assert!(busy.status.success(), "{busy:?}");
    let counts = json_of(&busy);
    assert_eq!(counts["working"], 1, "{counts}");
    assert_eq!(counts["attention"], 0, "{counts}");

    let line = berth(server.path(), &["working"]);
    assert_eq!(String::from_utf8_lossy(&line.stdout).trim(), "1 working");

    assert!(
        berth(
            server.path(),
            &["agent-set", agent_id, "--state", "waiting_input"]
        )
        .status
        .success()
    );
    let waiting = json_of(&berth(server.path(), &["working", "--json"]));
    assert_eq!(waiting["working"], 0, "{waiting}");
    assert_eq!(waiting["attention"], 1, "{waiting}");

    server.stop();
}

#[test]
fn given_a_caller_surface_when_new_tab_runs_then_it_lands_beside_it() {
    let path = endpoint("tab-beside");
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    assert!(
        berth(server.path(), &["new", "--name", "ws"])
            .status
            .success()
    );
    // A second workspace, so the selected one is NOT where the caller lives.
    assert!(
        berth(server.path(), &["new", "--name", "other"])
            .status
            .success()
    );

    let listed = json_of(&berth(server.path(), &["ls", "--json"]));
    let caller = listed["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["workspace_id"] != listed["selected_workspace"])
        .expect("a surface in the unselected workspace")
        .clone();
    let caller_id = caller["id"].as_str().unwrap().to_string();
    let caller_pane = caller["pane_id"].as_str().unwrap().to_string();

    let tab = berth_in(server.path(), &caller_id, &["new-tab"]);
    assert!(tab.status.success(), "{tab:?}");
    let tab_id = String::from_utf8_lossy(&tab.stdout).trim().to_string();

    let after = json_of(&berth(server.path(), &["ls", "--json"]));
    let created = after["surfaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"].as_str() == Some(&tab_id))
        .expect("the new tab");
    assert_eq!(
        created["pane_id"].as_str(),
        Some(caller_pane.as_str()),
        "the tab belongs in the caller's pane"
    );
    assert_eq!(
        created["workspace_id"].as_str(),
        caller["workspace_id"].as_str()
    );

    server.stop();
}

/// A state that lands before `wait` subscribes is never replayed, so the verb
/// has to read it once instead of blocking on an event that is already gone.
#[test]
fn given_an_agent_already_done_when_wait_starts_then_it_returns_immediately() {
    let path = endpoint("wait-early");
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    assert!(
        berth(server.path(), &["new", "--name", "ws"])
            .status
            .success()
    );
    let surface = String::from_utf8_lossy(&berth(server.path(), &["new-tab"]).stdout)
        .trim()
        .to_string();
    assert!(
        berth(
            server.path(),
            &["agent-register", &surface, "--id", "agt_early"]
        )
        .status
        .success()
    );
    assert!(
        berth(
            server.path(),
            &["agent-set", "agt_early", "--state", "done"]
        )
        .status
        .success()
    );

    let waiter = berth_child(server.path(), &["wait", "agt_early", "--until", "done"]);
    let status = wait_child(waiter, 5000).expect("wait returned");
    assert!(status.success(), "wait exited {status:?}");

    server.stop();
}

/// Spawn `berth` as a child so a blocking verb can be waited on with a deadline.
fn berth_child(path: &std::path::Path, args: &[&str]) -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_berth"))
        .args(args)
        .env("BERTH_SOCKET_PATH", path)
        .env_remove("BERTH_TOKEN")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn berth")
}

/// Wait up to `ms` for a child to exit, then kill it if it has not.
fn wait_child(mut child: std::process::Child, ms: u64) -> Option<std::process::ExitStatus> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

#[test]
fn given_a_child_agent_when_it_reports_then_wait_returns_on_its_state() {
    let path = endpoint("wait");
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    assert!(
        berth(server.path(), &["new", "--name", "ws"])
            .status
            .success()
    );
    let parent_surface = String::from_utf8_lossy(&berth(server.path(), &["new-tab"]).stdout)
        .trim()
        .to_string();
    let parent = "agt_parent";
    assert!(
        berth(
            server.path(),
            &["agent-register", &parent_surface, "--id", parent]
        )
        .status
        .success()
    );

    let child_surface = String::from_utf8_lossy(&berth(server.path(), &["new-tab"]).stdout)
        .trim()
        .to_string();
    let child = "agt_child";
    assert!(
        berth(
            server.path(),
            &[
                "agent-register",
                &child_surface,
                "--id",
                child,
                "--parent",
                parent,
            ]
        )
        .status
        .success()
    );

    // `wait` blocks; drive the transition from the test thread.
    let waiter = berth_child(server.path(), &["wait", child, "--until", "done,errored"]);

    assert!(
        berth(server.path(), &["agent-set", child, "--state", "thinking"])
            .status
            .success()
    );
    assert!(
        berth(server.path(), &["agent-set", child, "--state", "done"])
            .status
            .success()
    );

    let status = wait_child(waiter, 5000).expect("wait returned");
    assert!(status.success(), "wait exited {status:?}");

    // The parent link is what routes a child's report home.
    let listed = json_of(&berth(server.path(), &["ls", "--json"]));
    assert!(
        listed["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == child && a["parent"] == parent),
        "{listed}"
    );

    server.stop();
}

#[test]
fn given_a_stuck_agent_when_wait_times_out_then_it_exits_two() {
    let path = endpoint("wait-timeout");
    let mut server = Server::new(
        ServerConfig::new(path.clone(), SocketMode::Trusted),
        Arc::new(Mutex::new(AppState::default())),
        Arc::new(NullOps),
    )
    .start()
    .expect("server starts");

    assert!(
        berth(server.path(), &["new", "--name", "ws"])
            .status
            .success()
    );
    let surface_id = String::from_utf8_lossy(&berth(server.path(), &["new-tab"]).stdout)
        .trim()
        .to_string();
    let agent_id = "agt_slow";
    assert!(
        berth(
            server.path(),
            &["agent-register", &surface_id, "--id", agent_id]
        )
        .status
        .success()
    );

    let waiter = berth_child(
        server.path(),
        &["wait", agent_id, "--until", "done", "--timeout", "250"],
    );
    let status = wait_child(waiter, 5000).expect("wait returned on timeout");
    assert_eq!(status.code(), Some(2), "a timeout is exit 2");

    server.stop();
}

#[test]
fn cli_falls_back_to_the_daemon_when_no_window_answers() {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::atomic::{AtomicBool, Ordering};

    let app = endpoint("noapp");
    let _ = std::fs::remove_file(&app);
    let daemon_path = endpoint("daemon");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let listener_path = daemon_path.clone();
    let server = std::thread::spawn(move || {
        let listener = berth_transport::bind(&listener_path).expect("bind mock daemon");
        while !stop_thread.load(Ordering::SeqCst) {
            let Ok(stream) = berth_transport::accept(&listener) else {
                continue;
            };
            let reader_stream = berth_transport::try_clone(&stream).expect("clone");
            let mut reader = BufReader::new(reader_stream);
            let mut writer = stream;
            let mut line = String::new();
            while reader.read_line(&mut line).map(|n| n > 0).unwrap_or(false) {
                let request: serde_json::Value =
                    serde_json::from_str(line.trim()).unwrap_or_default();
                let id = request.get("id").cloned().unwrap_or(json!(null));
                let method = request.get("method").and_then(|m| m.as_str()).unwrap_or("");
                let result = match method {
                    "hello" => json!({"protocol": 1, "app": "berthd", "version": "test"}),
                    "list" => json!({"surfaces": [
                        {"surface_id": "srf_orphan", "pid": 4242, "rows": 24, "cols": 80, "alive": true}
                    ]}),
                    "read_text" => json!({"text": "orphan screen\n", "truncated": false}),
                    "write" => json!({}),
                    "close" => json!({}),
                    _ => json!({}),
                };
                let response = json!({"id": id, "ok": true, "result": result});
                let _ = writer.write_all(format!("{response}\n").as_bytes());
                let _ = writer.flush();
                line.clear();
            }
        }
    });

    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_berth"))
            .args(args)
            .env("BERTH_SOCKET_PATH", &app)
            .env("BERTH_DAEMON_SOCKET_PATH", &daemon_path)
            .env_remove("BERTH_TOKEN")
            .output()
            .expect("run berth")
    };
    let listed = run(&["ls", "--json"]);
    assert!(listed.status.success(), "{listed:?}");
    let json = json_of(&listed);
    assert_eq!(json["surfaces"][0]["surface_id"], "srf_orphan");
    let read = run(&["read", "srf_orphan"]);
    assert!(read.status.success(), "{read:?}");
    assert_eq!(String::from_utf8_lossy(&read.stdout), "orphan screen\n");
    let sent = run(&["send", "srf_orphan", "echo hi"]);
    assert!(sent.status.success(), "{sent:?}");
    stop.store(true, Ordering::SeqCst);
    // Unblock the accept loop so the test can join its thread.
    let _ = berth_transport::connect(&daemon_path);
    let _ = server.join();
}
