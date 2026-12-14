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

fn start(path: &Path) -> Daemon {
    Daemon {
        child: Command::new(env!("CARGO_BIN_EXE_berthd"))
            .arg("--socket")
            .arg(path)
            .arg("--mode")
            .arg("trusted")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start berthd"),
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
    let mut last = String::new();
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(50));
        let remote = client.attach(surface_id).expect("attach");
        let daemon = client.digest(surface_id).expect("digest");
        if remote.digest() == daemon {
            return;
        }
        let local = remote.digest();
        let mut at = 0usize;
        for (index, (left, right)) in local.chars().zip(daemon.chars()).enumerate() {
            if left != right {
                at = index;
                break;
            }
        }
        let window =
            |text: &str| -> String { text.chars().skip(at.saturating_sub(80)).take(200).collect() };
        last = format!(
            "first difference at {at}; len {} vs {};\nlocal:  {}\ndaemon: {}",
            local.chars().count(),
            daemon.chars().count(),
            window(&local),
            window(&daemon)
        );
    }
    panic!("attached view differs from the daemon:\n{last}");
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
    let _daemon = start(&path);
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

    // A restore adopts instead of respawning: the close is a no-op once, and
    // the spawn finds the same pid with the same screen.
    client.adopt_existing();
    assert!(client.adopted().contains(&surface_id.to_string()));
    client.close_surface(surface_id).expect("restore close");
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
    assert!(
        client
            .view(surface_id)
            .map(|view| view_text(&view).contains("line60"))
            .unwrap_or(false),
        "the adopted screen lost its content"
    );
    client.close_surface(surface_id).expect("final close");
}
