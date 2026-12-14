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
    Daemon {
        child: command.spawn().expect("start berthd"),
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
        .write(surface_id, b"echo attach-marker\n")
        .expect("type");
    wait_text(&client, surface_id, "attach-marker");

    // The attached view is the daemon's: text, styles, cursor, modes, marks.
    assert_parity(&client, surface_id);

    // Live bytes reach the client after attach.
    let remote = client.attach(surface_id).expect("attach");
    client
        .write(surface_id, b"echo live-marker\n")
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
        "for /L %i in (1,1,60) do @echo line%i\n"
    } else {
        "for i in $(seq 1 60); do echo line$i; done\n"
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
    client.write(surface_id, b"exit\n").expect("type exit");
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
