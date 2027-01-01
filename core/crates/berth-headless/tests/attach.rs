//! S2 acceptance: a second process attaches to a surface a daemon owns.
//!
//! Starts the real `berthd` binary, spawns a shell in it, attaches over the
//! socket, and asserts the attached `ScreenView` is the daemon's: same text,
//! styles, cursor and marks. Then it types, resizes, pages scrollback, and
//! disconnects the first client to prove the surface outlives it.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use berth_headless::ScreenView;
use berth_headless::attach::SurfaceClient;

fn endpoint(tag: &str) -> PathBuf {
    #[cfg(unix)]
    {
        let path = std::env::temp_dir().join(format!(
            "berth-attach-test-{}-{tag}.sock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        path
    }
    #[cfg(windows)]
    {
        PathBuf::from(format!(
            r"\\.\pipe\berth-attach-test-{}-{tag}",
            std::process::id()
        ))
    }
}

struct Daemon {
    child: Child,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(path: &Path, tag: &str) -> Daemon {
    let data = std::env::temp_dir().join(format!("berth-attach-data-{}-{tag}", std::process::id()));
    start_with(path, "trusted", Some(&data))
}

fn start_with(path: &Path, mode: &str, data_dir: Option<&Path>) -> Daemon {
    start_with_save(path, mode, data_dir, false)
}

fn start_with_save(path: &Path, mode: &str, data_dir: Option<&Path>, save: bool) -> Daemon {
    let mut command = Command::new(env!("CARGO_BIN_EXE_berthd"));
    command
        .arg("--socket")
        .arg(path)
        .arg("--mode")
        .arg(mode)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(data_dir) = data_dir {
        command.env("BERTH_DATA_DIR", data_dir);
    }
    if save {
        command.arg("--save-screens");
    }
    Daemon {
        child: command.spawn().expect("start berthd"),
    }
}

fn temp_data(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("berth-attach-data-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("data dir");
    dir
}

fn wait_for<F: FnMut() -> bool>(what: &str, mut check: F) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if check() {
            return;
        }
        if Instant::now() > deadline {
            panic!("timed out waiting for {what}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn connect(path: &Path) -> Arc<SurfaceClient> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match SurfaceClient::connect(path, None) {
            Ok(client) => return client,
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("connect to berthd failed: {error}"),
        }
    }
}

fn view_text(view: &ScreenView) -> String {
    view.cells
        .chunks(usize::from(view.cols.max(1)))
        .map(|row| {
            row.iter()
                .map(|cell| cell.contents.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn wait_text(client: &SurfaceClient, surface_id: &str, needle: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut text = client.read_text(surface_id, false).unwrap_or_default();
        if let Ok(lines) = client.scrollback(surface_id, 0, 2000) {
            text.push('\n');
            text.push_str(&lines.join("\n"));
        }
        if text.contains(needle) {
            return;
        }
        if Instant::now() > deadline {
            panic!("timed out waiting for {needle:?}; screen was:\n{text}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Attach and compare against the daemon's own view, retrying while the shell
/// is still writing its prompt.
fn assert_parity(client: &SurfaceClient, surface_id: &str) {
    // One attach, then wait for the stream to catch up. Re-attaching inside the
    // loop would hide a lossy stream behind a fresh snapshot.
    let remote = client.attach(surface_id).expect("attach");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        std::thread::sleep(Duration::from_millis(20));
        let daemon = client.digest(surface_id).expect("digest");
        if remote.digest() == daemon {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "attached view never matched the daemon"
        );
    }
}

#[test]
fn probe_a_running_daemon_when_asked() {
    let Ok(path) = std::env::var("BERTH_PROBE_SOCKET") else {
        return;
    };
    let client = SurfaceClient::connect(Path::new(&path), None).expect("connect");
    let listed = client.list().expect("list");
    let id = listed["surfaces"]
        .as_array()
        .and_then(|items| items.first())
        .and_then(|item| item["surface_id"].as_str())
        .expect("one surface")
        .to_string();
    let remote = client.attach(&id).expect("attach");
    let daemon = client.digest(&id).expect("digest");
    println!("SURFACE {id}");
    println!("digest match: {}", remote.digest() == daemon);
    println!("TEXT:\n{}", view_text(&remote.screen_view()));
}

#[test]
fn attach_renders_the_daemons_screen_and_survives_the_client() {
    let path = endpoint("attach");
    let _daemon = start(&path, "main");
    let client = connect(&path);

    let surface_id = "srf_attach_test";
    let spawned = client
        .spawn(surface_id, &[], None, &[], 100, 30)
        .expect("spawn");
    assert!(spawned["pid"].as_u64().unwrap_or(0) > 0);

    client
        .write(surface_id, b"echo attach-marker\r")
        .expect("type");
    wait_text(&client, surface_id, "attach-marker");

    // The attached view is the daemon's: text, styles, cursor, modes, marks.
    assert_parity(&client, surface_id);

    // Live bytes reach the client after attach.
    let remote = client.attach(surface_id).expect("attach");
    client
        .write(surface_id, b"echo live-marker\r")
        .expect("type");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !view_text(&remote.screen_view()).contains("live-marker") {
        assert!(
            Instant::now() < deadline,
            "live output did not reach the client"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // Resize reaches the daemon and the client reattaches at the new width.
    client.resize(surface_id, 40, 12).expect("resize");
    let view = client.view(surface_id).expect("view after resize");
    assert_eq!((view.cols, view.rows), (40, 12));
    assert_parity(&client, surface_id);

    // Scrollback pages come back in order and contain the command output.
    let command = if cfg!(windows) {
        "for /L %i in (1,1,60) do @echo line%i\r"
    } else {
        "for i in $(seq 1 60); do echo line$i; done\r"
    };
    client.write(surface_id, command.as_bytes()).expect("type");
    wait_text(&client, surface_id, "line60");
    let page = client.scrollback(surface_id, 0, 200).expect("scrollback");
    assert!(page.len() >= 60, "only {} scrollback lines", page.len());
    assert!(
        page.iter().any(|line| line.contains("line60")),
        "line60 missing from scrollback"
    );

    // A second process sees the same running surface after the first leaves.
    let pid = spawned["pid"].clone();
    drop(remote);
    drop(client);

    let client = connect(&path);
    let listed = client.list().expect("list");
    let surfaces = listed["surfaces"].as_array().cloned().unwrap_or_default();
    let surface = surfaces
        .iter()
        .find(|surface| surface["surface_id"] == surface_id)
        .unwrap_or_else(|| panic!("surface gone after the first client: {listed}"));
    assert_eq!(surface["pid"], pid, "the surface was respawned");
    assert_eq!(surface["alive"], true);

    let remote = client.attach(surface_id).expect("reattach");
    assert!(
        view_text(&remote.screen_view()).contains("line60"),
        "the reattached screen is not the running one:\n{}",
        view_text(&remote.screen_view())
    );
    let history = client
        .scrollback(surface_id, 0, 2000)
        .expect("scrollback after reattach")
        .join("\n");
    assert!(
        history.contains("attach-marker"),
        "history lost after reattach:\n{history}"
    );

    // A restore adopts instead of respawning, and only the restore window is
    // protected: a later close must really close the surface.
    client.adopt_existing();
    assert!(client.adopted().contains(&surface_id.to_string()));
    let respawned = client
        .spawn_surface(berth_core::SpawnRequest {
            env: vec![("BERTH_SURFACE_ID".into(), surface_id.to_string())],
            cols: 40,
            rows: 12,
            ..Default::default()
        })
        .expect("restore spawn");
    assert_eq!(
        respawned.pid,
        pid.as_u64().unwrap() as u32,
        "restore respawned the surface instead of adopting it"
    );
    let adopted = client.view(surface_id).expect("adopted view");
    assert!(
        view_text(&adopted).contains("line60"),
        "the adopted screen lost its content"
    );
    assert!(
        adopted.scrollback_len > 0,
        "the attach did not replay the daemon's history"
    );
    client.release_adoptions();
    client
        .close_surface(surface_id)
        .expect("close after restore");
    let listed = client.list().expect("list after close");
    assert!(
        !listed["surfaces"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|surface| surface["surface_id"] == surface_id),
        "the close after a restore did not remove the surface: {listed}"
    );
}

#[test]
fn attach_reports_an_exited_surface_as_dead() {
    let path = endpoint("exit");
    let _daemon = start(&path, "exit");
    let client = connect(&path);
    let surface_id = "srf_exit_test";
    client
        .spawn(surface_id, &[], None, &[], 80, 24)
        .expect("spawn");
    client.write(surface_id, b"exit\r").expect("type exit");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let alive = client
            .list()
            .ok()
            .and_then(|listed| {
                listed["surfaces"]
                    .as_array()?
                    .iter()
                    .find(|surface| surface["surface_id"] == surface_id)
                    .and_then(|surface| surface["alive"].as_bool())
            })
            .unwrap_or(true);
        if !alive {
            break;
        }
        assert!(Instant::now() < deadline, "the surface never exited");
        std::thread::sleep(Duration::from_millis(20));
    }
    let remote = client.attach(surface_id).expect("attach dead surface");
    assert!(!remote.is_alive(), "an exited surface attached as alive");
    client.close_surface(surface_id).expect("close");
}

#[test]
fn a_row_only_resize_keeps_the_local_grid() {
    let path = endpoint("rows");
    let _daemon = start(&path, "rows");
    let client = connect(&path);
    let surface_id = "srf_rows_test";
    client
        .spawn(surface_id, &[], None, &[], 80, 24)
        .expect("spawn");
    client.resize(surface_id, 80, 20).expect("resize rows");
    let view = client.view(surface_id).expect("view");
    assert_eq!((view.cols, view.rows), (80, 20));
    client.close_surface(surface_id).expect("close");
}

#[test]
fn local_mode_refuses_a_client_without_the_token() {
    use std::io::{Read, Write};

    let path = endpoint("auth");
    let data = std::env::temp_dir().join(format!("berth-attach-auth-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).expect("data dir");
    let _daemon = start_with(&path, "local", Some(&data));

    let deadline = Instant::now() + Duration::from_secs(10);
    let stream = loop {
        match berth_transport::connect(&path) {
            Ok(stream) => break stream,
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => panic!("connect: {error}"),
        }
    };
    (&stream)
        .write_all(b"{\"id\":1,\"method\":\"list\",\"params\":{}}\n")
        .expect("write");
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while (&stream).read(&mut byte).expect("read") == 1 && byte[0] != b'\n' {
        line.push(byte[0]);
    }
    let value: serde_json::Value = serde_json::from_slice(&line).expect("json");
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["code"], "permission_denied");
    drop(stream);

    let token = std::fs::read_to_string(data.join("token")).expect("token");
    let client = SurfaceClient::connect(&path, Some(token.trim().to_string())).expect("connect");
    assert!(client.list().is_ok());
}

#[test]
fn clean_shutdown_saves_the_last_screen_for_one_replay() {
    let path = endpoint("sigterm");
    let data = temp_data("sigterm");
    let _daemon = start_with_save(&path, "trusted", Some(&data), true);
    let client = connect(&path);
    let surface_id = "srf_sigterm";
    client
        .spawn(surface_id, &[], None, &[], 90, 30)
        .expect("spawn");
    client
        .write(surface_id, b"echo clean-shutdown-marker\r")
        .expect("type");
    wait_text(&client, surface_id, "clean-shutdown-marker");

    #[cfg(unix)]
    {
        let daemon = &_daemon.child;
        let pid = daemon.id() as i32;
        // SAFETY: the pid is our child daemon.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    }
    #[cfg(not(unix))]
    {
        client.shutdown().expect("shutdown");
    }
    drop(client);
    let mut daemon = _daemon;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = daemon.child.try_wait().expect("wait") {
            assert!(status.success(), "berthd exited with {status}");
            break;
        }
        assert!(Instant::now() < deadline, "berthd did not exit on SIGTERM");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !path.exists(),
        "the daemon left its socket behind after a clean shutdown"
    );
    let saved = std::fs::read_to_string(data.join("last-screens.json")).expect("last screens");
    assert!(
        saved.contains("clean-shutdown-marker"),
        "the last screen was not saved: {saved}"
    );

    let _second = start_with_save(&path, "trusted", Some(&data), true);
    let client = connect(&path);
    client.set_scrollback_restore(true);
    client
        .spawn_surface(berth_core::SpawnRequest {
            env: vec![("BERTH_SURFACE_ID".into(), surface_id.to_string())],
            cols: 90,
            rows: 30,
            ..Default::default()
        })
        .expect("respawn after clean shutdown");
    let view = client.view(surface_id).expect("view");
    let text = view_text(&view);
    assert!(
        text.contains("clean-shutdown-marker") && text.contains("previous screen"),
        "the saved screen was not replayed behind the divider:\n{text}"
    );
    let taken = client
        .request(
            "take_last_screen",
            serde_json::json!({"surface_id": surface_id}),
        )
        .expect("take again");
    assert!(
        taken["text"].is_null(),
        "the saved screen replayed twice: {taken}"
    );
}

#[test]
fn a_failed_spawn_keeps_the_saved_clean_shutdown_screen() {
    let path = endpoint("keep-screen");
    let data = temp_data("keep-screen");
    std::fs::create_dir_all(&data).expect("data dir");
    let saved = serde_json::json!({
        "version": 1,
        "surfaces": {"srf_failed": {"text": "keep-me\r\n", "cols": 80, "rows": 24}}
    });
    std::fs::write(data.join("last-screens.json"), saved.to_string()).expect("write saved");
    let _daemon = start_with_save(&path, "trusted", Some(&data), true);
    let client = connect(&path);
    client.set_scrollback_restore(true);
    let failed = client.spawn_surface(berth_core::SpawnRequest {
        argv: vec!["/definitely/not/a/program".into()],
        env: vec![("BERTH_SURFACE_ID".into(), "srf_failed".into())],
        cols: 80,
        rows: 24,
        ..Default::default()
    });
    assert!(failed.is_err(), "a missing program spawned");
    let peeked = client
        .request(
            "peek_last_screen",
            serde_json::json!({"surface_id": "srf_failed"}),
        )
        .expect("peek");
    assert!(
        peeked["text"]
            .as_str()
            .is_some_and(|text| text.contains("keep-me")),
        "the failed spawn consumed the saved screen: {peeked}"
    );
    client
        .spawn_surface(berth_core::SpawnRequest {
            env: vec![("BERTH_SURFACE_ID".into(), "srf_failed".into())],
            cols: 80,
            rows: 24,
            ..Default::default()
        })
        .expect("valid spawn");
    let taken = client
        .request(
            "take_last_screen",
            serde_json::json!({"surface_id": "srf_failed"}),
        )
        .expect("take");
    assert!(taken["text"].is_null(), "the saved screen was not consumed");
}

#[test]
fn crash_recovery_respawns_a_fresh_shell_with_the_last_screen_once() {
    let path = endpoint("crash");
    let data = temp_data("crash");
    let first = start_with_save(&path, "trusted", Some(&data), false);
    let client = connect(&path);
    client.set_scrollback_restore(true);
    let relaunch_path = path.clone();
    let relaunch_data = data.clone();
    let launched = Arc::new(std::sync::Mutex::new(Vec::<u32>::new()));
    let launched_in_closure = Arc::clone(&launched);
    client.set_relauncher(Arc::new(move || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_berthd"));
        command
            .arg("--socket")
            .arg(&relaunch_path)
            .arg("--mode")
            .arg("trusted")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env("BERTH_DATA_DIR", &relaunch_data);
        match command.spawn() {
            Ok(child) => {
                if let Ok(mut pids) = launched_in_closure.lock() {
                    pids.push(child.id());
                }
                true
            }
            Err(_) => false,
        }
    }));
    let surface_id = "srf_crash";
    let task_argv = if cfg!(windows) {
        vec![
            "cmd".to_string(),
            "/C".to_string(),
            "echo CRASH-TASK-MARKER & echo TASK-RAN-OUTPUT & ping -n 60 127.0.0.1 >NUL".to_string(),
        ]
    } else {
        vec![
            "sh".to_string(),
            "-c".to_string(),
            "echo CRASH-TASK-MARKER; echo TASK-RAN-OUTPUT; sleep 30".to_string(),
        ]
    };
    let spawned = client
        .spawn_surface(berth_core::SpawnRequest {
            argv: task_argv,
            env: vec![
                ("BERTH_SURFACE_ID".into(), surface_id.to_string()),
                ("BERTH_AGENT_ID".into(), "agt_dead".to_string()),
            ],
            cols: 90,
            rows: 30,
            ..Default::default()
        })
        .expect("spawn agent shell");
    let old_pid = spawned.pid;
    wait_text(&client, surface_id, "TASK-RAN-OUTPUT");

    // Kill the daemon hard: the cached screen is the only copy.
    let mut first = first;
    let _ = first.child.kill();
    let _ = first.child.wait();

    wait_for("the recovered surface", || {
        client.take_recovered().iter().any(|id| id == surface_id)
    });
    wait_for("the divider on the recovered screen", || {
        client
            .scrollback_lines(surface_id)
            .map(|lines| lines.join("\n").contains("previous screen"))
            .unwrap_or(false)
    });
    let history = client
        .scrollback_lines(surface_id)
        .expect("scrollback after recovery")
        .join("\n");
    assert!(
        history.contains("CRASH-TASK-MARKER"),
        "last screen lost:\n{history}"
    );
    assert_eq!(
        history.matches("TASK-RAN-OUTPUT").count(),
        1,
        "the crashed task was rerun instead of a fresh shell:\n{history}"
    );
    let surfaces = client.list().expect("list after recovery");
    let new_pid = surfaces["surfaces"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["surface_id"] == surface_id)
        .and_then(|s| s["pid"].as_u64())
        .expect("recovered surface in list");
    assert_ne!(new_pid, u64::from(old_pid), "the task process was kept");
    #[cfg(unix)]
    {
        client
            .write(surface_id, b"echo agent=${BERTH_AGENT_ID:-none}\r")
            .expect("type env probe");
        wait_text(&client, surface_id, "agent=none");
    }

    for pid in launched.lock().unwrap().drain(..) {
        #[cfg(unix)]
        unsafe {
            libc::kill(pid as i32, libc::SIGKILL);
        }
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .output();
        }
    }
}

#[test]
fn the_daemon_rejects_a_foreign_protocol_version() {
    use std::io::{BufRead, BufReader, Write};

    let path = endpoint("protocol");
    let _daemon = start(&path, "protocol");
    let deadline = Instant::now() + Duration::from_secs(10);
    let stream = loop {
        match berth_transport::connect(&path) {
            Ok(stream) => break stream,
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => panic!("connect: {error}"),
        }
    };
    let mut reader = BufReader::new(berth_transport::try_clone(&stream).expect("clone"));
    let mut writer = stream;
    let mut round = |id: u64, protocol: u64| {
        let request = serde_json::json!({
            "id": id,
            "method": "hello",
            "params": {"protocol": protocol, "client_name": "test", "client_version": "1"},
        });
        writer
            .write_all(format!("{request}\n").as_bytes())
            .expect("write");
        let mut line = String::new();
        reader.read_line(&mut line).expect("read");
        serde_json::from_str::<serde_json::Value>(line.trim()).expect("json")
    };

    let rejected = round(1, 2);
    assert_eq!(rejected["ok"], false, "{rejected}");
    assert_eq!(rejected["error"]["code"], "unsupported");
    let accepted = round(2, 1);
    assert_eq!(accepted["ok"], true, "{accepted}");
    assert_eq!(accepted["result"]["protocol"], 1);
}
