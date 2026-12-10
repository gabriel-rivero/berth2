//! Session persistence: a versioned snapshot plus an append-only journal.
//!
//! Snapshot is authoritative; the journal exists so a crash loses at most the
//! last structural change, not the whole layout.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ids;
use crate::model::{
    AgentEvent, AgentSurface, Group, Orientation, Pane, PaneNode, Resume, Surface, Window,
    WindowKind, Workspace,
};
use crate::state::AppState;
use crate::time;
use crate::{CoreError, ErrorCode, SpawnRequest, SurfaceOps};

pub const SESSION_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceSnapshot {
    pub workspace: Workspace,
    pub panes: Vec<Pane>,
    pub surfaces: Vec<Surface>,
    #[serde(default)]
    pub agents: Vec<AgentSurface>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct Snapshot {
    pub version: u32,
    pub saved_ms: u64,
    /// The agent inbox, oldest first and capped at `INBOX_LIMIT` entries.
    #[serde(default)]
    pub inbox: Vec<AgentEvent>,
    #[serde(default)]
    pub windows: Vec<Window>,
    #[serde(default)]
    pub selected_window: Option<String>,
    #[serde(default)]
    pub selected_workspace: Option<String>,
    #[serde(default)]
    pub selected_surface: Option<String>,
    #[serde(default)]
    pub groups: Vec<Group>,
    pub workspaces: Vec<WorkspaceSnapshot>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct JournalLine {
    pub ts_ms: u64,
    pub op: String,
    #[serde(default)]
    pub data: Value,
}

pub fn snapshot_path() -> String {
    // The shell supplies the real path; this is the documented default.
    crate::paths::display(&crate::paths::snapshot_path())
}

impl AppState {
    pub fn snapshot(&self) -> Snapshot {
        // The quick terminal is transient: it is recreated on the next press
        // and its geometry is a placement, not a window the user arranged. A
        // restored dropdown would also pop up over everything at launch.
        let quick: std::collections::HashSet<String> = self
            .windows
            .iter()
            .filter(|window| window.kind == WindowKind::Quick)
            .map(|window| window.id.clone())
            .collect();
        let workspaces = self
            .workspaces
            .iter()
            .filter(|w| w.window_id.as_ref().is_none_or(|id| !quick.contains(id)))
            .map(|w| {
                let pane_ids = w.root.leaves();
                let panes: Vec<Pane> = pane_ids
                    .iter()
                    .filter_map(|p| self.panes.get(*p).cloned())
                    .collect();
                let surfaces: Vec<Surface> = self
                    .surfaces
                    .values()
                    .filter(|s| s.workspace_id == w.id)
                    .cloned()
                    .collect();
                let agents: Vec<AgentSurface> = self
                    .agents
                    .values()
                    .filter(|a| a.workspace_id == w.id)
                    .cloned()
                    .collect();
                WorkspaceSnapshot {
                    workspace: w.clone(),
                    panes,
                    surfaces,
                    agents,
                }
            })
            .collect();

        Snapshot {
            version: SESSION_VERSION,
            saved_ms: time::now_ms(),
            inbox: self.inbox.clone(),
            windows: self
                .windows
                .iter()
                .filter(|window| window.kind != WindowKind::Quick)
                .cloned()
                .collect(),
            selected_window: self.selected_window.clone(),
            selected_workspace: self.selected_workspace.clone(),
            selected_surface: self.selected_surface.clone(),
            groups: self.groups.clone(),
            workspaces,
        }
    }
}

/// Bring any accepted snapshot up to `SESSION_VERSION`. v1 had no window
/// type, so its flat workspace list moves into one default window instead of
/// being rejected.
pub fn migrate(mut snapshot: Snapshot) -> Result<Snapshot, CoreError> {
    match snapshot.version {
        SESSION_VERSION => Ok(snapshot),
        1 => {
            snapshot.version = SESSION_VERSION;
            let window = Window {
                id: ids::mint(ids::WINDOW),
                name: "main".to_string(),
                created_ms: time::now_ms(),
                bounds: None,
                monitor: None,
                sidebar_width: None,
                active_workspace: snapshot
                    .selected_workspace
                    .clone()
                    .or_else(|| snapshot.workspaces.first().map(|w| w.workspace.id.clone())),
                active_surface: snapshot.selected_surface.clone(),
                broadcast: false,
                kind: WindowKind::Main,
            };
            for wsnap in &mut snapshot.workspaces {
                if wsnap.workspace.window_id.is_none() {
                    wsnap.workspace.window_id = Some(window.id.clone());
                }
            }
            snapshot.selected_window = Some(window.id.clone());
            snapshot.windows.push(window);
            Ok(snapshot)
        }
        other => Err(CoreError::new(
            ErrorCode::Unsupported,
            format!("session version {other} is not supported (expected {SESSION_VERSION})"),
        )),
    }
}

/// Version check before any restore work happens. v1 is accepted because
/// [`migrate`] upgrades it.
pub fn check_version(snapshot: &Snapshot) -> Result<(), CoreError> {
    if snapshot.version != SESSION_VERSION && snapshot.version != 1 {
        return Err(CoreError::new(
            ErrorCode::Unsupported,
            format!(
                "session version {} is not supported (expected {})",
                snapshot.version, SESSION_VERSION
            ),
        ));
    }
    Ok(())
}

/// Reject a snapshot that cannot be rebuilt before mutating live state. A
/// corrupt journal line should fall back to an older snapshot, not leave the
/// app half-restored or panic on a missing pane.
pub fn validate(snapshot: &Snapshot) -> Result<(), CoreError> {
    check_version(snapshot)?;
    let invalid = |message: String| CoreError::new(ErrorCode::BadRequest, message);

    let mut workspace_ids = std::collections::HashSet::new();
    let mut pane_ids = std::collections::HashSet::new();
    let mut surface_ids = std::collections::HashSet::new();
    let mut agent_ids = std::collections::HashSet::new();

    let mut window_ids = std::collections::HashSet::new();
    for window in &snapshot.windows {
        if !window_ids.insert(window.id.as_str()) {
            return Err(invalid(format!("duplicate window id {}", window.id)));
        }
    }
    if let Some(id) = &snapshot.selected_window
        && !window_ids.contains(id.as_str())
    {
        return Err(invalid(format!("selected window {id} does not exist")));
    }

    for wsnap in &snapshot.workspaces {
        let workspace = &wsnap.workspace;
        if !workspace_ids.insert(workspace.id.as_str()) {
            return Err(invalid(format!("duplicate workspace id {}", workspace.id)));
        }
        if let Some(window_id) = &workspace.window_id
            && !window_ids.contains(window_id.as_str())
        {
            return Err(invalid(format!(
                "workspace {} belongs to missing window {}",
                workspace.id, window_id
            )));
        }
        if let Some(zoomed) = &workspace.zoomed_pane
            && !workspace.root.contains(zoomed)
        {
            return Err(invalid(format!(
                "workspace {} zooms missing pane {}",
                workspace.id, zoomed
            )));
        }

        let leaves = workspace.root.leaves();
        if leaves.is_empty() {
            return Err(invalid(format!(
                "workspace {} has an empty pane tree",
                workspace.id
            )));
        }
        let mut tree_panes = std::collections::HashSet::new();
        for leaf in leaves {
            if !tree_panes.insert(leaf) {
                return Err(invalid(format!(
                    "duplicate pane id {} in workspace {}",
                    leaf, workspace.id
                )));
            }
            if !wsnap.panes.iter().any(|p| p.id == leaf) {
                return Err(invalid(format!(
                    "pane {} is in the tree but has no record",
                    leaf
                )));
            }
        }

        for pane in &wsnap.panes {
            if !pane_ids.insert(pane.id.as_str()) {
                return Err(invalid(format!("duplicate pane id {}", pane.id)));
            }
            if pane.workspace_id != workspace.id {
                return Err(invalid(format!(
                    "pane {} belongs to workspace {}, not {}",
                    pane.id, pane.workspace_id, workspace.id
                )));
            }
            if !tree_panes.contains(pane.id.as_str()) {
                return Err(invalid(format!(
                    "pane {} is not in the workspace tree",
                    pane.id
                )));
            }
            let mut tabs = std::collections::HashSet::new();
            for surface_id in &pane.surfaces {
                if !tabs.insert(surface_id) {
                    return Err(invalid(format!(
                        "duplicate surface {} in pane {}",
                        surface_id, pane.id
                    )));
                }
                let surface = wsnap
                    .surfaces
                    .iter()
                    .find(|s| &s.id == surface_id)
                    .ok_or_else(|| {
                        invalid(format!(
                            "pane {} references missing surface {}",
                            pane.id, surface_id
                        ))
                    })?;
                if surface.pane_id != pane.id || surface.workspace_id != workspace.id {
                    return Err(invalid(format!(
                        "surface {} does not belong to pane {}",
                        surface.id, pane.id
                    )));
                }
            }
        }

        for surface in &wsnap.surfaces {
            if !surface_ids.insert(surface.id.as_str()) {
                return Err(invalid(format!("duplicate surface id {}", surface.id)));
            }
            if surface.workspace_id != workspace.id {
                return Err(invalid(format!(
                    "surface {} belongs to workspace {}, not {}",
                    surface.id, surface.workspace_id, workspace.id
                )));
            }
            let pane = wsnap
                .panes
                .iter()
                .find(|p| p.id == surface.pane_id)
                .ok_or_else(|| {
                    invalid(format!(
                        "surface {} references missing pane {}",
                        surface.id, surface.pane_id
                    ))
                })?;
            if !pane.surfaces.contains(&surface.id) {
                return Err(invalid(format!(
                    "pane {} does not list surface {}",
                    pane.id, surface.id
                )));
            }
        }

        for agent in &wsnap.agents {
            if !agent_ids.insert(agent.id.as_str()) {
                return Err(invalid(format!("duplicate agent id {}", agent.id)));
            }
            if agent.workspace_id != workspace.id {
                return Err(invalid(format!(
                    "agent {} belongs to workspace {}, not {}",
                    agent.id, agent.workspace_id, workspace.id
                )));
            }
            if !surface_ids.contains(agent.surface_id.as_str()) {
                return Err(invalid(format!(
                    "agent {} references missing surface {}",
                    agent.id, agent.surface_id
                )));
            }
        }
    }
    Ok(())
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            version: SESSION_VERSION,
            saved_ms: 0,
            inbox: Vec::new(),
            windows: Vec::new(),
            selected_window: None,
            selected_workspace: None,
            selected_surface: None,
            groups: Vec::new(),
            workspaces: Vec::new(),
        }
    }
}

/// Keep the visible screen of a surface for the next launch. A shell reads the
/// text from its terminal and hands it here; the core only trims and caps it,
/// so both shells persist the same shape.
pub fn remember_screen(
    state: &mut AppState,
    surface_id: &str,
    screen: &str,
) -> Result<(), CoreError> {
    let text = crate::scrollback::capture(screen, crate::scrollback::MAX_BYTES);
    let surface = state
        .surfaces
        .get_mut(surface_id)
        .ok_or_else(|| CoreError::not_found(format!("no surface {surface_id}")))?;
    surface.restore_text = (!text.is_empty()).then_some(text);
    Ok(())
}

/// Rebuild a session with the default resume policy: replay saved launch
/// flags, no extra provider arguments.
pub fn restore(
    state: &mut AppState,
    snapshot: Snapshot,
    ops: &dyn SurfaceOps,
) -> Result<usize, CoreError> {
    restore_with(state, snapshot, ops, true, &|_| Vec::new())
}

/// Rebuild a session. Terminals are respawned; a pane whose screen was saved
/// with `remember_screen` replays it. Agents are re-registered with their
/// resume payload so the shell can offer
/// or perform a resume. `keep_launch_flags` replays the saved command's extra
/// flags, and `extra_args` supplies shell policy such as Claude's bypass mode.
pub fn restore_with(
    state: &mut AppState,
    snapshot: Snapshot,
    ops: &dyn SurfaceOps,
    keep_launch_flags: bool,
    extra_args: &dyn Fn(&str) -> Vec<String>,
) -> Result<usize, CoreError> {
    let snapshot = migrate(snapshot)?;
    validate(&snapshot)?;
    // Restoring over a live session must replace it, not append to it. The
    // old PTYs are closed first so a protocol-driven restore cannot leak
    // processes or leave stale surface ids for the new snapshot to collide
    // with.
    state.reset(ops);
    let Snapshot {
        inbox,
        windows,
        selected_window,
        selected_workspace,
        selected_surface,
        groups,
        workspaces,
        ..
    } = snapshot;
    // The inbox is append-only: it comes back as it was left. Only the cap
    // applies, and an entry for an agent that is gone still explains the history.
    let skip = inbox.len().saturating_sub(crate::state::INBOX_LIMIT);
    state.inbox = inbox[skip..].to_vec();
    state.windows = windows;
    let default_window = state.windows.first().map(|w| w.id.clone());
    let mut restored = 0;

    for wsnap in workspaces {
        let crate::store::WorkspaceSnapshot {
            workspace: ws,
            panes,
            surfaces,
            agents,
        } = wsnap;
        let ws_id = ws.id.clone();
        let saved_active = ws.active_surface.clone();

        // Ensure every pane exists even if a surface failed to spawn. The
        // active tab index is part of the saved layout, so keep it.
        for pane in panes {
            let mut pane = pane.clone();
            if pane.active >= pane.surfaces.len() {
                pane.active = 0;
            }
            state.panes.insert(pane.id.clone(), pane);
        }
        state.workspaces.push(Workspace {
            active_surface: None,
            window_id: ws.window_id.clone().or_else(|| default_window.clone()),
            root: ws.root.clone(),
            ..ws.clone()
        });

        let resume_by_surface: std::collections::HashMap<String, Resume> = agents
            .iter()
            .filter_map(|a| a.resume.clone().map(|r| (a.surface_id.clone(), r)))
            .collect();
        let agent_by_surface: std::collections::HashMap<String, String> = agents
            .iter()
            .map(|a| (a.surface_id.clone(), a.id.clone()))
            .collect();
        let mut failed_resumes = std::collections::HashSet::new();

        for mut surface in surfaces {
            let resume = resume_by_surface.get(&surface.id);
            let (argv, cwd) = match resume {
                Some(r) => {
                    let provider = agent_by_surface
                        .get(&surface.id)
                        .and_then(|id| agents.iter().find(|a| &a.id == id))
                        .and_then(|a| crate::providers::by_id(&a.provider));
                    let argv = match provider {
                        Some(p) if r.session_ref.is_some() && !p.resume.is_empty() => {
                            let mut extras = if keep_launch_flags {
                                crate::providers::launch_args(p, &r.argv)
                            } else {
                                Vec::new()
                            };
                            extras.extend(extra_args(p.id));
                            let mut seen = std::collections::HashSet::new();
                            extras.retain(|arg| seen.insert(arg.clone()));
                            crate::providers::resume_argv(p, r.session_ref.as_deref(), &extras)
                        }
                        _ => r.argv.clone(),
                    };
                    let cwd = if r.cwd.is_empty() {
                        surface.cwd.clone()
                    } else {
                        r.cwd.clone()
                    };
                    (argv, cwd)
                }
                None => (surface.argv.clone(), surface.cwd.clone()),
            };
            let mut env: Vec<(String, String)> = Vec::new();
            match resume {
                Some(resume) => {
                    for (key, value) in &resume.env {
                        // Identity variables belong to the new generation, not
                        // the saved process.
                        if !key.starts_with("BERTH_") {
                            env.push((key.clone(), value.clone()));
                        }
                    }
                }
                None => {
                    for (key, value) in &surface.env {
                        if !key.starts_with("BERTH_") {
                            env.push((key.clone(), value.clone()));
                        }
                    }
                }
            }
            env.push(("BERTH_SURFACE_ID".into(), surface.id.clone()));
            env.push(("BERTH_WORKSPACE_ID".into(), ws_id.clone()));
            env.push((
                "BERTH_PROTOCOL".into(),
                crate::protocol::PROTOCOL_VERSION.to_string(),
            ));
            if let Some(agent_id) = agent_by_surface.get(&surface.id) {
                env.push(("BERTH_AGENT_ID".into(), agent_id.clone()));
            }
            let spawn_req = SpawnRequest {
                cwd: Some(cwd).filter(|c| !c.is_empty()),
                argv,
                env,
                cols: surface.cols.max(80),
                rows: surface.rows.max(24),
                // Replay the saved screen so the pane comes back as it was
                // left; the shell's first prompt pushes it into scrollback.
                restore_text: surface.restore_text.clone(),
            };
            match ops.spawn(spawn_req) {
                Ok(spawned) => {
                    // Consume the saved screen: it has been replayed, and a
                    // stale copy would be replayed again after `clear`, a
                    // restart, or a crash.
                    surface.restore_text = None;
                    surface.pid = if spawned.pid == 0 {
                        None
                    } else {
                        Some(spawned.pid)
                    };
                    surface.tty = if spawned.tty.is_empty() {
                        None
                    } else {
                        Some(spawned.tty)
                    };
                    restored += 1;
                }
                Err(_) => {
                    // Keep the pane in the tree; the surface becomes a dead tab
                    // the user can close, rather than silently losing layout.
                    surface.pid = None;
                    surface.tty = None;
                    if resume.is_some() {
                        failed_resumes.insert(surface.id.clone());
                    }
                }
            }
            state.surfaces.insert(surface.id.clone(), surface);
        }

        for mut agent in agents {
            let has_failed = failed_resumes.contains(&agent.surface_id);
            let is_resumable = agent.resume.is_some();
            let now = time::now_ms();
            if has_failed {
                agent.state = crate::agent::AgentState::Errored;
                agent.detail = "resume failed".to_string();
                agent.since_ms = now;
            } else if !is_resumable {
                // A plain shell replaced the harness, so the saved state and
                // its attention no longer describe anything running.
                agent.state = crate::agent::AgentState::Unknown;
                agent.detail = "not resumed".to_string();
                agent.since_ms = now;
            }
            if !has_failed {
                agent.last_seen_ms = now;
            }
            agent.attention = if has_failed {
                crate::agent::Attention::Error
            } else if is_resumable {
                crate::agent::derive_attention(agent.state)
            } else {
                crate::agent::Attention::None
            };
            state.agents.insert(agent.id.clone(), agent.clone());
            if let Some(s) = state.surface_mut(&agent.surface_id) {
                s.agent_id = Some(agent.id);
            }
        }

        let fallback = state
            .workspace(&ws_id)
            .and_then(|w| w.root.leaves().first().map(|p| p.to_string()))
            .and_then(|p| {
                state
                    .panes
                    .get(&p)
                    .and_then(|pane| pane.active_surface().map(str::to_string))
            });
        let active = saved_active
            .filter(|id| state.surfaces.contains_key(id))
            .or(fallback);
        if let Some(w) = state.workspace_mut(&ws_id) {
            w.active_surface = active;
        }
    }

    state.groups = groups;

    let window_id = selected_window
        .filter(|id| state.window(id).is_some())
        .or_else(|| state.windows.first().map(|w| w.id.clone()));
    state.selected_window = window_id.clone();
    if let Some(id) = &window_id {
        state.sync_selection_from_window(id);
    }
    if state.selected_workspace.is_none() {
        state.selected_workspace = selected_workspace
            .filter(|id| state.workspace(id).is_some())
            .or_else(|| state.workspaces.first().map(|w| w.id.clone()));
    }

    let selected_ws = state.selected_workspace.clone();
    state.selected_surface = selected_surface
        .filter(|id| {
            state
                .surface(id)
                .is_some_and(|s| selected_ws.as_deref().is_none_or(|w| s.workspace_id == w))
        })
        .or_else(|| {
            selected_ws
                .as_deref()
                .and_then(|w| state.active_surface_of_workspace(w))
        });
    let mirrored_surface = state.selected_surface.clone();
    if let (Some(window_id), Some(workspace_id)) = (window_id, selected_ws)
        && let Some(win) = state.window_mut(&window_id)
    {
        win.active_workspace = Some(workspace_id);
        win.active_surface = mirrored_surface;
    }
    Ok(restored)
}

/// An empty workspace, used by `berth new` and first launch.
pub fn ensure_default_workspace(
    state: &mut AppState,
    ops: &dyn SurfaceOps,
) -> Result<(), CoreError> {
    if !state.workspaces.is_empty() {
        return Ok(());
    }
    state.ensure_window();
    state.create_workspace(Some("main"), dirs_fallback().as_deref(), None, ops)?;
    Ok(())
}

fn dirs_fallback() -> Option<String> {
    crate::paths::home_dir().map(|p| crate::paths::display(&p))
}

/// A fresh tree with a single pane, for tests and restore-of-empty.
pub fn single_pane_tree() -> PaneNode {
    PaneNode::Split {
        id: ids::mint(ids::PANE),
        orientation: Orientation::Horizontal,
        children: vec![PaneNode::leaf(ids::mint(ids::PANE))],
        weights: vec![1.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NullOps;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[test]
    fn given_a_remembered_screen_then_it_survives_into_the_spawn_request() {
        let ops = RecordingOps::default();
        let mut state = AppState::default();
        let ws = state
            .create_workspace_in(None, Some("shell"), None, None, &ops)
            .expect("a workspace");
        let surface_id = ws.active_surface.clone().expect("a surface");

        // A screen with a blank tail: the capture drops it and keeps a final
        // newline so the shell's prompt lands below the restored text.
        crate::store::remember_screen(&mut state, &surface_id, "one\ntwo\n\n\n")
            .expect("a known surface");
        assert_eq!(
            state.surface(&surface_id).unwrap().restore_text.as_deref(),
            Some("one\r\ntwo\r\n")
        );

        let snapshot = state.snapshot();
        let mut fresh = AppState::default();
        let restore_ops = RecordingOps::default();
        restore_with(&mut fresh, snapshot, &restore_ops, true, &|_| Vec::new()).expect("restore");
        let spawns = restore_ops.spawns.lock().unwrap();
        let request = spawns
            .iter()
            .find(|req| {
                req.env
                    .iter()
                    .any(|(key, value)| key == "BERTH_SURFACE_ID" && value == &surface_id)
            })
            .expect("the restored surface spawned");
        assert_eq!(request.restore_text.as_deref(), Some("one\r\ntwo\r\n"));
        // The screen was replayed, so the saved copy is dropped: keeping it
        // would replay a stale screen after `clear` or a crash.
        assert!(
            fresh.surface(&surface_id).unwrap().restore_text.is_none(),
            "the restore text was not consumed"
        );
    }

    #[test]
    fn given_a_blank_screen_then_nothing_is_remembered() {
        let ops = RecordingOps::default();
        let mut state = AppState::default();
        let ws = state
            .create_workspace_in(None, Some("shell"), None, None, &ops)
            .expect("a workspace");
        let surface_id = ws.active_surface.unwrap();
        crate::store::remember_screen(&mut state, &surface_id, "   \n\n").expect("a known surface");
        assert!(state.surface(&surface_id).unwrap().restore_text.is_none());
    }

    #[test]
    fn given_a_quick_window_then_the_snapshot_leaves_it_out() {
        let mut state = AppState::default();
        let ops = RecordingOps::default();
        let main = state.create_window(Some("main"));
        state
            .create_workspace_in(Some(&main.id), Some("shell"), None, None, &ops)
            .expect("the main workspace spawns");
        state.ensure_quick_window(&ops);

        let snapshot = state.snapshot();
        // A restored dropdown would pop up over everything at launch, and its
        // frame is a placement rather than a window the user arranged.
        assert!(
            snapshot
                .windows
                .iter()
                .all(|window| window.kind != WindowKind::Quick),
            "the quick window reached the session file"
        );
        assert!(
            !snapshot.workspaces.is_empty(),
            "the ordinary window's workspace was dropped with it"
        );
        assert!(
            snapshot
                .workspaces
                .iter()
                .all(|w| w.workspace.name != "quick"),
            "the quick workspace reached the session file"
        );
    }

    #[derive(Default)]
    struct RecordingOps {
        spawns: Arc<Mutex<Vec<SpawnRequest>>>,
        fail: bool,
    }

    impl SurfaceOps for RecordingOps {
        fn spawn(&self, req: SpawnRequest) -> Result<crate::Spawned, CoreError> {
            if self.fail {
                return Err(CoreError::internal("spawn failed"));
            }
            self.spawns.lock().unwrap().push(req.clone());
            NullOps.spawn(req)
        }
        fn send_text(&self, a: &str, b: &str) -> Result<(), CoreError> {
            NullOps.send_text(a, b)
        }
        fn send_key(&self, a: &str, b: &str, c: &[String]) -> Result<(), CoreError> {
            NullOps.send_key(a, b, c)
        }
        fn read_text(
            &self,
            a: &str,
            b: crate::ReadScope,
            c: usize,
        ) -> Result<crate::Readback, CoreError> {
            NullOps.read_text(a, b, c)
        }
        fn close(&self, a: &str) -> Result<(), CoreError> {
            NullOps.close(a)
        }
        fn focus(&self, a: &str) -> Result<(), CoreError> {
            NullOps.focus(a)
        }
        fn resize(&self, a: &str, b: u16, c: u16) -> Result<(), CoreError> {
            NullOps.resize(a, b, c)
        }
        fn pid_info(&self, a: &str) -> Result<crate::PidInfo, CoreError> {
            NullOps.pid_info(a)
        }
        fn notify_os(&self, n: &crate::Notification) -> Result<(), CoreError> {
            NullOps.notify_os(n)
        }
    }

    fn seeded() -> AppState {
        let mut st = AppState::default();
        st.create_workspace(Some("one"), Some("/tmp"), None, &NullOps)
            .unwrap();
        st.create_workspace(Some("two"), Some("/tmp"), None, &NullOps)
            .unwrap();
        let sid = st.surfaces.keys().next().unwrap().clone();
        st.split_surface(
            &sid,
            Orientation::Horizontal,
            false,
            SpawnRequest {
                cwd: Some("/tmp".into()),
                ..Default::default()
            },
            false,
            &NullOps,
        )
        .unwrap();
        st.register_agent(
            &sid,
            Some("claude-code"),
            Some("a"),
            None,
            json!({}),
            &NullOps,
        )
        .unwrap();
        st
    }

    #[test]
    fn snapshot_roundtrips_through_json() {
        let st = seeded();
        let snap = st.snapshot();
        let text = serde_json::to_string_pretty(&snap).unwrap();
        let back: Snapshot = serde_json::from_str(&text).unwrap();
        assert_eq!(back.version, SESSION_VERSION);
        assert_eq!(back.workspaces.len(), 2);
        assert_eq!(back.workspaces[1].workspace.name, "two");
        assert!(back.workspaces.iter().any(|w| !w.agents.is_empty()));
    }

    #[test]
    fn inbox_survives_a_snapshot_round_trip() {
        let mut st = seeded();
        let aid = st.agents.keys().next().unwrap().clone();
        st.update_agent(
            &aid,
            Some(crate::agent::AgentState::Thinking),
            None,
            None,
            None,
            &NullOps,
        )
        .unwrap();
        let snap = st.snapshot();
        assert_eq!(snap.inbox.len(), 2);

        let mut fresh = AppState::default();
        restore(&mut fresh, snap, &NullOps).unwrap();
        assert_eq!(fresh.inbox, st.inbox);
        assert_eq!(
            fresh.inbox.last().unwrap().to,
            Some(crate::agent::AgentState::Thinking)
        );
    }

    #[test]
    fn a_restored_inbox_keeps_only_the_stored_cap() {
        let st = seeded();
        let mut snap = st.snapshot();
        let extra = snap.inbox[0].clone();
        for _ in 0..crate::state::INBOX_LIMIT + 5 {
            snap.inbox.push(extra.clone());
        }

        let mut fresh = AppState::default();
        restore(&mut fresh, snap, &NullOps).unwrap();
        assert_eq!(fresh.inbox.len(), crate::state::INBOX_LIMIT);
    }

    #[test]
    fn a_snapshot_without_an_inbox_key_loads_with_an_empty_one() {
        let snap: Snapshot =
            serde_json::from_str(r#"{"version":2,"saved_ms":0,"workspaces":[]}"#).unwrap();
        assert!(snap.inbox.is_empty());
    }

    #[test]
    fn snapshot_roundtrips_windows_zoom_and_broadcast() {
        let mut st = seeded();
        let window_id = st.windows[0].id.clone();
        let pane_id = st.panes.keys().next().unwrap().clone();
        st.set_zoomed_pane(&pane_id, true).unwrap();
        st.window_mut(&window_id).unwrap().broadcast = true;
        st.window_mut(&window_id).unwrap().bounds = Some(crate::model::WindowBounds {
            x: 10,
            y: 20,
            width: 900,
            height: 700,
            maximized: false,
            scale: 2.0,
        });

        let snap = st.snapshot();
        let mut fresh = AppState::default();
        restore(&mut fresh, snap, &NullOps).unwrap();

        assert_eq!(fresh.windows.len(), 1);
        assert!(fresh.windows[0].broadcast);
        assert_eq!(fresh.windows[0].bounds.unwrap().width, 900);
        assert!(
            fresh
                .workspaces
                .iter()
                .any(|w| w.zoomed_pane.as_deref() == Some(pane_id.as_str()))
        );
    }

    #[test]
    fn v1_snapshot_migrates_into_one_window() {
        let st = seeded();
        let mut snap = st.snapshot();
        snap.version = 1;
        snap.windows.clear();
        snap.selected_window = None;
        for wsnap in &mut snap.workspaces {
            wsnap.workspace.window_id = None;
        }

        let migrated = migrate(snap).unwrap();
        assert_eq!(migrated.version, SESSION_VERSION);
        assert_eq!(migrated.windows.len(), 1);
        let window_id = migrated.windows[0].id.clone();
        assert!(
            migrated
                .workspaces
                .iter()
                .all(|w| w.workspace.window_id.as_deref() == Some(window_id.as_str()))
        );
        assert_eq!(
            migrated.selected_window.as_deref(),
            Some(window_id.as_str())
        );
    }

    #[test]
    fn validate_rejects_a_dangling_window_id() {
        let st = seeded();
        let mut snap = st.snapshot();
        snap.workspaces[0].workspace.window_id = Some("wdw_dead".into());
        assert!(validate(&snap).is_err());
    }

    #[test]
    fn restore_rebuilds_layout_and_agents() {
        let st = seeded();
        let snap = st.snapshot();
        let surfaces_before = st.surfaces.len();

        let mut fresh = AppState::default();
        let n = restore(&mut fresh, snap, &NullOps).unwrap();
        assert_eq!(n, surfaces_before);
        assert_eq!(fresh.workspaces.len(), 2);
        assert_eq!(fresh.agents.len(), 1);
        assert_eq!(fresh.surfaces.len(), surfaces_before);
        // agents stay bound to their surface
        let agent = fresh.agents.values().next().unwrap();
        assert_eq!(
            fresh
                .surface(&agent.surface_id)
                .unwrap()
                .agent_id
                .as_deref(),
            Some(agent.id.as_str())
        );
    }

    #[test]
    fn restoring_replaces_existing_state_instead_of_appending() {
        let mut live = seeded();
        let old_surfaces = live.surfaces.len();
        let empty = Snapshot::default();
        let restored = restore(&mut live, empty, &NullOps).unwrap();
        assert_eq!(restored, 0);
        assert!(live.workspaces.is_empty());
        assert!(live.agents.is_empty());
        assert!(live.surfaces.is_empty());
        assert!(old_surfaces > 0);
    }

    #[test]
    fn corrupted_snapshots_never_panic_and_never_mutate_state() {
        // Deterministic fuzz: mutate a known-good snapshot a few hundred ways.
        // The contract is "reject before mutating", not "recover garbage".
        let good = serde_json::to_value(seeded().snapshot()).unwrap();
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..256 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let mut candidate = good.clone();
            let choice = (seed >> 33) as usize % 5;
            match choice {
                0 => {
                    // Drop a random top-level field.
                    if let Some(object) = candidate.as_object_mut()
                        && let Some(key) = object.keys().next().cloned()
                    {
                        object.remove(&key);
                    }
                }
                1 => {
                    // Corrupt the version.
                    candidate["version"] = json!(999);
                }
                2 => {
                    // Duplicate a workspace id.
                    if let Some(list) = candidate["workspaces"].as_array_mut()
                        && list.len() > 1
                    {
                        let first = list[0]["workspace"]["id"].clone();
                        list[1]["workspace"]["id"] = first;
                    }
                }
                3 => {
                    // Dangling surface reference.
                    candidate["workspaces"][0]["surfaces"][0]["id"] = json!("srf_garbage");
                }
                _ => {
                    // Truncate a random string value.
                    if let Some(text) = candidate["workspaces"][0]["workspace"]["name"].as_str() {
                        candidate["workspaces"][0]["workspace"]["name"] =
                            json!(text.chars().take(1).collect::<String>());
                    }
                }
            }
            let snap = match serde_json::from_value::<Snapshot>(candidate) {
                Ok(s) => s,
                Err(_) => continue,
            };
            let mut state = seeded();
            let before = serde_json::to_value(state.snapshot()).unwrap();
            // Some mutations remain structurally valid (a shorter name is not
            // corruption); the invariant we test is that a rejected snapshot
            // leaves the old session untouched. `saved_ms` is a clock value
            // and is expected to move on every snapshot call.
            if restore(&mut state, snap, &NullOps).is_err() {
                let after = serde_json::to_value(state.snapshot()).unwrap();
                assert_eq!(after["workspaces"], before["workspaces"]);
                assert_eq!(after["groups"], before["groups"]);
                assert_eq!(after["selected_workspace"], before["selected_workspace"]);
                assert_eq!(after["selected_surface"], before["selected_surface"]);
            }
        }
    }

    #[test]
    fn restore_keeps_active_tab_and_selection() {
        let mut st = AppState::default();
        let ws = st
            .create_workspace(Some("tabs"), Some("/tmp"), None, &NullOps)
            .unwrap();
        let pane_id = ws.root.leaves()[0].to_string();
        let first = st
            .panes
            .get(&pane_id)
            .and_then(|p| p.active_surface())
            .unwrap()
            .to_string();
        st.add_surface(
            &pane_id,
            SpawnRequest {
                cwd: Some("/tmp".into()),
                ..Default::default()
            },
            &NullOps,
            true,
        )
        .unwrap();
        st.activate_surface(&first, &NullOps).unwrap();
        let snap = st.snapshot();
        assert_eq!(snap.selected_surface.as_deref(), Some(first.as_str()));
        assert_eq!(
            snap.workspaces[0].panes[0].active,
            snap.workspaces[0].panes[0]
                .surfaces
                .iter()
                .position(|s| s == &first)
                .unwrap()
        );

        let mut fresh = AppState::default();
        restore(&mut fresh, snap, &NullOps).unwrap();
        assert_eq!(
            fresh.workspace(&ws.id).unwrap().active_surface.as_deref(),
            Some(first.as_str())
        );
        assert_eq!(fresh.selected_surface.as_deref(), Some(first.as_str()));
        assert_eq!(fresh.panes[&pane_id].active_surface(), Some(first.as_str()));
    }

    #[test]
    fn restore_resumes_agents_with_saved_argv_and_env() {
        let mut st = AppState::default();
        st.create_workspace(Some("agents"), Some("/tmp"), None, &NullOps)
            .unwrap();
        let sid = st.surfaces.keys().next().unwrap().clone();
        let agent = st
            .register_agent(
                &sid,
                Some("claude-code"),
                Some("worker"),
                Some(Resume {
                    argv: vec!["claude".into(), "--resume".into(), "abc".into()],
                    cwd: "/work/project".into(),
                    session_ref: None,
                    env: vec![("PATH".into(), "/opt/homebrew/bin:/usr/bin".into())],
                }),
                json!({}),
                &NullOps,
            )
            .unwrap();
        let snap = st.snapshot();

        let ops = RecordingOps::default();
        restore(&mut AppState::default(), snap, &ops).unwrap();
        let spawns = ops.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 1);
        let spawn = &spawns[0];
        assert_eq!(spawn.argv, vec!["claude", "--resume", "abc"]);
        assert_eq!(spawn.cwd.as_deref(), Some("/work/project"));
        let env: std::collections::HashMap<_, _> = spawn.env.iter().cloned().collect();
        assert_eq!(env.get("BERTH_AGENT_ID"), Some(&agent.id));
        assert!(env.contains_key("BERTH_SURFACE_ID"));
        assert_eq!(
            env.get("PATH").map(String::as_str),
            Some("/opt/homebrew/bin:/usr/bin")
        );
    }

    #[test]
    fn given_a_command_code_session_ref_when_restored_then_it_resumes_by_id() {
        let mut st = AppState::default();
        st.create_workspace(Some("agents"), Some("/work/project"), None, &NullOps)
            .unwrap();
        let sid = st.surfaces.keys().next().unwrap().clone();
        let agent = st
            .register_agent(
                &sid,
                Some("command-code"),
                Some("worker"),
                None,
                json!({}),
                &NullOps,
            )
            .unwrap();
        st.set_agent_session_ref(&agent.id, "sess-cmd-1", &NullOps)
            .unwrap();

        let ops = RecordingOps::default();
        restore(&mut AppState::default(), st.snapshot(), &ops).unwrap();
        let spawns = ops.spawns.lock().unwrap();
        assert_eq!(
            spawns[0].argv,
            vec!["command-code", "--resume", "sess-cmd-1"]
        );
        assert_eq!(spawns[0].cwd.as_deref(), Some("/work/project"));
    }

    #[test]
    fn a_session_ref_alone_is_enough_to_resume_after_restore() {
        let mut st = AppState::default();
        st.create_workspace(Some("agents"), Some("/work/project"), None, &NullOps)
            .unwrap();
        let sid = st.surfaces.keys().next().unwrap().clone();
        let agent = st
            .register_agent(
                &sid,
                Some("claude-code"),
                Some("worker"),
                None,
                json!({}),
                &NullOps,
            )
            .unwrap();
        assert!(agent.resume.is_none());
        st.set_agent_session_ref(&agent.id, "sess-9", &NullOps)
            .unwrap();
        let snap = st.snapshot();

        let ops = RecordingOps::default();
        let mut restored = AppState::default();
        restore(&mut restored, snap, &ops).unwrap();
        let spawns = ops.spawns.lock().unwrap();
        assert_eq!(spawns.len(), 1);
        assert_eq!(spawns[0].argv, vec!["claude", "--resume", "sess-9"]);
        assert_eq!(spawns[0].cwd.as_deref(), Some("/work/project"));
    }

    #[test]
    fn restore_keeps_launch_flags_when_the_session_is_resumed() {
        let mut st = AppState::default();
        st.create_workspace(Some("agents"), Some("/work"), None, &NullOps)
            .unwrap();
        let sid = st.surfaces.keys().next().unwrap().clone();
        st.register_agent(
            &sid,
            Some("claude-code"),
            None,
            Some(Resume {
                argv: vec![
                    "claude".into(),
                    "--allow-dangerously-skip-permissions".into(),
                    "--resume".into(),
                    "old".into(),
                ],
                cwd: "/work".into(),
                session_ref: Some("new".into()),
                env: Vec::new(),
            }),
            json!({}),
            &NullOps,
        )
        .unwrap();
        let snap = st.snapshot();

        let ops = RecordingOps::default();
        restore(&mut AppState::default(), snap, &ops).unwrap();
        let spawns = ops.spawns.lock().unwrap();
        assert_eq!(
            spawns[0].argv,
            vec![
                "claude",
                "--resume",
                "new",
                "--allow-dangerously-skip-permissions"
            ]
        );
    }

    #[test]
    fn restore_with_adds_extras_and_can_drop_the_saved_flags() {
        let mut st = AppState::default();
        st.create_workspace(Some("agents"), Some("/work"), None, &NullOps)
            .unwrap();
        let sid = st.surfaces.keys().next().unwrap().clone();
        st.register_agent(
            &sid,
            Some("claude-code"),
            None,
            Some(Resume {
                argv: vec![
                    "claude".into(),
                    "--allow-dangerously-skip-permissions".into(),
                ],
                cwd: "/work".into(),
                session_ref: Some("sess-1".into()),
                env: Vec::new(),
            }),
            json!({}),
            &NullOps,
        )
        .unwrap();
        let snap = st.snapshot();
        let extra = |provider: &str| -> Vec<String> {
            if provider == "claude-code" {
                vec!["--permission-mode".into(), "bypassPermissions".into()]
            } else {
                Vec::new()
            }
        };

        let ops = RecordingOps::default();
        restore_with(&mut AppState::default(), snap.clone(), &ops, true, &extra).unwrap();
        assert_eq!(
            ops.spawns.lock().unwrap()[0].argv,
            vec![
                "claude",
                "--resume",
                "sess-1",
                "--allow-dangerously-skip-permissions",
                "--permission-mode",
                "bypassPermissions"
            ]
        );

        let ops = RecordingOps::default();
        restore_with(&mut AppState::default(), snap, &ops, false, &extra).unwrap();
        assert_eq!(
            ops.spawns.lock().unwrap()[0].argv,
            vec![
                "claude",
                "--resume",
                "sess-1",
                "--permission-mode",
                "bypassPermissions"
            ]
        );
    }

    #[test]
    fn an_agent_without_a_resume_is_marked_not_resumed_on_restore() {
        let mut st = AppState::default();
        st.create_workspace(Some("agents"), Some("/tmp"), None, &NullOps)
            .unwrap();
        let sid = st.surfaces.keys().next().unwrap().clone();
        let agent = st
            .register_agent(
                &sid,
                Some("opencode"),
                Some("worker"),
                None,
                json!({}),
                &NullOps,
            )
            .unwrap();
        {
            let saved = st.agents.get_mut(&agent.id).unwrap();
            saved.state = crate::agent::AgentState::Blocked;
            saved.attention = crate::agent::Attention::Error;
        }
        let snap = st.snapshot();

        let mut restored = AppState::default();
        restore(&mut restored, snap, &RecordingOps::default()).unwrap();
        let agent = restored.agents.values().next().unwrap();
        assert_eq!(agent.state, crate::agent::AgentState::Unknown);
        assert_eq!(agent.attention, crate::agent::Attention::None);
        assert_eq!(agent.detail, "not resumed");
    }

    #[test]
    fn failed_agent_resume_is_reported_instead_of_silently_shelling() {
        let mut st = AppState::default();
        st.create_workspace(Some("agents"), Some("/tmp"), None, &NullOps)
            .unwrap();
        let sid = st.surfaces.keys().next().unwrap().clone();
        st.register_agent(
            &sid,
            Some("codex"),
            Some("worker"),
            Some(Resume {
                argv: vec!["codex".into(), "resume".into(), "abc".into()],
                cwd: "/work/project".into(),
                session_ref: None,
                env: Vec::new(),
            }),
            json!({}),
            &NullOps,
        )
        .unwrap();
        let snap = st.snapshot();

        let ops = RecordingOps {
            fail: true,
            ..Default::default()
        };
        let mut restored = AppState::default();
        restore(&mut restored, snap, &ops).unwrap();
        let agent = restored.agents.values().next().unwrap();
        assert_eq!(agent.state, crate::agent::AgentState::Errored);
        assert_eq!(agent.detail, "resume failed");
    }

    #[test]
    fn wrong_version_is_rejected() {
        let mut st = AppState::default();
        let mut snap = st.snapshot();
        snap.version = 99;
        let err = restore(&mut st, snap, &NullOps).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
    }

    #[test]
    fn corrupt_snapshots_are_rejected_before_mutating_state() {
        let base = seeded().snapshot();
        validate(&base).unwrap();

        let mut missing_pane = base.clone();
        missing_pane.workspaces[0].panes.pop();
        let mut state = AppState::default();
        let err = restore(&mut state, missing_pane, &NullOps).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadRequest);
        assert!(state.workspaces.is_empty(), "validation must not mutate");

        let mut duplicate_surface = base.clone();
        let surface = duplicate_surface.workspaces[0].surfaces[0].clone();
        duplicate_surface.workspaces[0].surfaces.push(surface);
        assert_eq!(
            restore(&mut AppState::default(), duplicate_surface, &NullOps)
                .unwrap_err()
                .code,
            ErrorCode::BadRequest
        );

        let mut dangling_agent = base.clone();
        dangling_agent
            .workspaces
            .iter_mut()
            .find(|w| !w.agents.is_empty())
            .unwrap()
            .agents[0]
            .surface_id = "srf_missing".into();
        assert_eq!(
            restore(&mut AppState::default(), dangling_agent, &NullOps)
                .unwrap_err()
                .code,
            ErrorCode::BadRequest
        );
    }
}
