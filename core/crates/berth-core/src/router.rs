//! The request router: a pure function over `AppState` + a [`SurfaceOps`]
//! implementation. No socket, no threads, no AppKit — which is why it is
//! fuzzable and testable on any platform.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::agent::AgentState;
use crate::model::{NotifLevel, Orientation, Pane, PaneNode, Resume, Surface, WindowBounds};
use crate::protocol::{
    APP_NAME, APP_VERSION, ErrorCode, PROTOCOL_SUPPORTED, PROTOCOL_VERSION, Request, Response,
    names,
};
use crate::providers;
use crate::state::{AgentRegistration, AppState};
use crate::{CoreError, ReadScope, SpawnRequest, SurfaceOps};

/// Handle one request. Emits events into `state.pending`; the caller is
/// responsible for draining and broadcasting them.
pub fn dispatch(state: &mut AppState, ops: &dyn SurfaceOps, req: &Request) -> Response {
    match handle(state, ops, &req.method, &req.params) {
        Ok(v) => Response::ok(req.id.clone(), v),
        Err(e) => Response::err(req.id.clone(), e),
    }
}

fn params<T: DeserializeOwned>(v: &Value) -> Result<T, CoreError> {
    let v = if v.is_null() {
        Value::Object(Default::default())
    } else {
        v.clone()
    };
    serde_json::from_value(v).map_err(|e| CoreError::new(ErrorCode::BadRequest, e.to_string()))
}

fn handle(
    state: &mut AppState,
    ops: &dyn SurfaceOps,
    method: &str,
    raw: &Value,
) -> Result<Value, CoreError> {
    match method {
        // ---- system ----------------------------------------------------
        "system.hello" => {
            let hello: crate::protocol::HelloParams = params(raw)?;
            if let Some(protocol) = hello.protocol
                && protocol != PROTOCOL_VERSION
            {
                return Err(CoreError::new(
                    ErrorCode::Unsupported,
                    format!(
                        "protocol {protocol} is not supported; this server speaks {PROTOCOL_VERSION}"
                    ),
                )
                .with_data(json!({"supported": PROTOCOL_SUPPORTED})));
            }
            let instance = state.instance();
            Ok(json!({
                "protocol": PROTOCOL_VERSION,
                "app": APP_NAME,
                "version": APP_VERSION,
                "instance": instance,
                "auth": "local",
            }))
        }
        "system.ping" => {
            let _ = state.instance();
            Ok(json!({"pong": true, "uptime_ms": state.uptime_ms()}))
        }
        "system.capabilities" => Ok(json!({
            "protocol": PROTOCOL_VERSION,
            "methods": METHODS,
            "events": names::ALL,
            "features": ["agents", "notifications", "events", "session"],
        })),

        // ---- window ----------------------------------------------------
        "window.list" => Ok(json!({
            "windows": state.windows,
            "selected_window": state.selected_window,
            "selected_workspace": state.selected_workspace,
            "selected_surface": state.selected_surface,
        })),
        "window.create" => {
            let p: WindowCreate = params(raw)?;
            // `window.quick` is the only way to make a quick window: it also
            // gives it a spawned workspace, and one drop-down is all a hotkey
            // can reveal.
            if p.kind == Some(crate::model::WindowKind::Quick) {
                return Err(CoreError::new(
                    ErrorCode::BadRequest,
                    "use window.quick to create the quick terminal",
                ));
            }
            let window = state.create_window(p.name.as_deref());
            if let Some(workspace_id) = p.workspace_id {
                state.assign_workspace_to_window(&workspace_id, &window.id)?;
            }
            if p.focus.unwrap_or(true) {
                state.select_window(&window.id)?;
                if let Some(s) = state
                    .window(&window.id)
                    .and_then(|w| w.active_surface.clone())
                {
                    let _ = ops.focus(&s);
                }
            }
            let window = state.window(&window.id).cloned().unwrap_or(window);
            Ok(json!({"window": window}))
        }
        // Open the dropdown quick terminal, creating it on first use. The shell
        // owns placement and show/hide; this only guarantees the window exists
        // and asks the shell to reveal it.
        "window.quick" => {
            // Deliberately leaves `selected_window` alone: the drop-down is
            // revealed over the window the user is working in, so selecting it
            // would repoint every "selected" operation at the drop-down.
            let window_id = state.ensure_quick_window(ops);
            let window = state
                .window(&window_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found("quick window could not be created"))?;
            Ok(json!({"window": window}))
        }
        "window.get" => {
            let p: WindowIdParam = params(raw)?;
            let window = state
                .window(&p.window_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no window {}", p.window_id)))?;
            Ok(json!({"window": window}))
        }
        "window.select" => {
            let p: WindowIdParam = params(raw)?;
            state.select_window(&p.window_id)?;
            if let Some(s) = state
                .window(&p.window_id)
                .and_then(|w| w.active_surface.clone())
            {
                let _ = ops.focus(&s);
            }
            Ok(json!({}))
        }
        "window.update" => {
            let p: WindowUpdate = params(raw)?;
            if let Some(workspace_id) = &p.active_workspace
                && state.workspace(workspace_id).is_none()
            {
                return Err(CoreError::not_found(format!("no workspace {workspace_id}")));
            }
            let window = state
                .window_mut(&p.window_id)
                .ok_or_else(|| CoreError::not_found(format!("no window {}", p.window_id)))?;
            if let Some(name) = p.name {
                window.name = name;
            }
            if p.clear_bounds.unwrap_or(false) {
                window.bounds = None;
            } else if let Some(bounds) = p.bounds {
                window.bounds = Some(bounds);
            }
            if p.monitor.is_some() {
                window.monitor = p.monitor;
            }
            if let Some(width) = p.sidebar_width {
                window.sidebar_width = Some(width.clamp(0.0, 5000.0));
            }
            if let Some(broadcast) = p.broadcast {
                window.broadcast = broadcast;
            }
            if let Some(workspace_id) = p.active_workspace {
                window.active_workspace = Some(workspace_id);
            }
            let snapshot = window.clone();
            state.emit(names::WINDOW_CHANGED, json!(snapshot));
            Ok(json!({"window": snapshot}))
        }
        "window.close" => {
            let p: WindowIdParam = params(raw)?;
            let was_selected = state.selected_window.as_deref() == Some(p.window_id.as_str());
            state.close_window(&p.window_id, ops)?;
            if was_selected
                && let Some(s) = state
                    .selected_window
                    .as_deref()
                    .and_then(|id| state.window(id))
                    .and_then(|w| w.active_surface.clone())
            {
                let _ = ops.focus(&s);
            }
            Ok(json!({}))
        }

        // ---- workspace -------------------------------------------------
        "workspace.list" => Ok(json!({
            "workspaces": state.workspaces,
            "groups": state.groups,
            "windows": state.windows,
            "selected_window": state.selected_window,
            "selected_workspace": state.selected_workspace,
            "selected_surface": state.selected_surface,
        })),
        "workspace.create" => {
            let p: WorkspaceCreate = params(raw)?;
            let ws = state.create_workspace_in(
                p.window_id.as_deref(),
                p.name.as_deref(),
                p.cwd.as_deref(),
                p.group_id,
                ops,
            )?;
            if p.focus.unwrap_or(true) {
                state.select_workspace(&ws.id)?;
                if let Some(s) = state.active_surface_of_workspace(&ws.id) {
                    let _ = ops.focus(&s);
                }
            }
            Ok(json!({"workspace": ws}))
        }
        // The shell pushes the user's launches in; these read them back and
        // resolve one by name, so the CLI and the palette share one definition.
        "launch.configure" => {
            let launches: crate::launch::Launches = params(raw)?;
            launches.validate()?;
            state.launches = launches;
            Ok(json!({"profiles": state.launches.profiles.len(),
                      "commands": state.launches.commands.len()}))
        }
        "launch.list" => {
            let launches = &state.launches;
            let profiles: Vec<_> = state
                .recent_launches
                .rank(&launches.profiles)
                .into_iter()
                .map(|launch| {
                    json!({
                        "name": launch.name,
                        "label": launch.tab_label(),
                        "argv": launch.spawn_argv(),
                        "cwd": launch.cwd,
                        "has_command": launch.has_command(),
                    })
                })
                .collect();
            let commands: Vec<_> = state
                .recent_launches
                .rank(&launches.commands)
                .into_iter()
                .map(|launch| {
                    json!({
                        "name": launch.name,
                        "label": launch.tab_label(),
                        "argv": launch.spawn_argv(),
                        "cwd": launch.cwd,
                        "has_command": launch.has_command(),
                    })
                })
                .collect();
            Ok(json!({"profiles": profiles, "commands": commands}))
        }
        // Open a new workspace or tab from a named profile. The spawn fields
        // come from the config the shell pushed in, so both shells launch the
        // same way and the CLI needs no copy of the file.
        "launch.open" => {
            let p: LaunchOpen = params(raw)?;
            let launch = state
                .launches
                .find(&p.name)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no launch {:?}", p.name)))?;
            let argv = launch.spawn_argv();
            let cwd = p.cwd.or_else(|| launch.cwd.clone());
            // An unknown kind is a mistake, not a request for a tab: a typo in
            // a script would otherwise open the wrong thing silently.
            match p.kind.as_deref().unwrap_or("tab") {
                "workspace" => {
                    let workspace = state.create_workspace_with(
                        p.name.as_str(),
                        launch.label.as_deref(),
                        cwd.as_deref(),
                        argv,
                        launch.env_pairs(),
                        ops,
                    )?;
                    Ok(json!({"workspace_id": workspace.id}))
                }
                "tab" => {
                    let pane_id = match p.pane_id {
                        Some(pane_id) => pane_id,
                        None => default_pane(state).ok_or_else(|| {
                            CoreError::new(ErrorCode::InvalidState, "no workspace is open")
                        })?,
                    };
                    let surface = state.add_surface(
                        &pane_id,
                        SpawnRequest {
                            cwd,
                            argv,
                            env: launch.env_pairs(),
                            cols: 80,
                            rows: 24,
                            restore_text: None,
                        },
                        ops,
                        p.focus.unwrap_or(true),
                    )?;
                    set_user_title(state, &surface.id, launch.tab_label());
                    Ok(json!({"surface_id": surface.id}))
                }
                other => Err(CoreError::new(
                    ErrorCode::BadRequest,
                    format!("unknown launch kind {other:?}: expected tab or workspace"),
                )),
            }
            .inspect(|_| state.recent_launches.record(&launch.name))
        }
        // A shell reads back a pane's screen text and hands it here before a
        // session save, so a relaunch can replay it. Off by default: the shell
        // only calls this when `scrollbackRestore` is on.
        "surface.remember_screen" => {
            let p: RememberScreen = params(raw)?;
            crate::store::remember_screen(state, &p.surface_id, &p.text)?;
            Ok(json!({}))
        }
        // Save the selected workspace's tree under a name, and open it again.
        "layout.save" => {
            let p: LayoutSave = params(raw)?;
            let name = p.name.trim().to_string();
            if name.is_empty() {
                return Err(CoreError::new(
                    ErrorCode::BadRequest,
                    "layout.save needs a name",
                ));
            }
            let workspace_id = p
                .workspace_id
                .or_else(|| state.selected_workspace.clone())
                .ok_or_else(|| {
                    CoreError::new(ErrorCode::InvalidState, "no workspace is selected")
                })?;
            let layout = state.save_layout(&workspace_id, &name)?;
            state.layouts.insert(name.clone(), layout);
            Ok(json!({"name": name}))
        }
        "layout.list" => {
            let names: Vec<&String> = state.layouts.keys().collect();
            Ok(json!({"layouts": names}))
        }
        "layout.open" => {
            let p: LayoutOpen = params(raw)?;
            // `layout.save` trims its name, so `open` must too or a name with
            // surrounding spaces lists but never opens.
            let name = p.name.trim();
            let layout = state
                .layouts
                .get(name)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no layout {name:?}")))?;
            let workspace = state.open_layout(&layout, ops)?;
            Ok(json!({"workspace_id": workspace.id}))
        }
        "workspace.get" => {
            let p: IdParam = params(raw)?;
            let ws = state
                .workspace(&p.workspace_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no workspace {}", p.workspace_id)))?;
            Ok(json!({"workspace": ws}))
        }
        "workspace.layout" => {
            let p: IdParam = params(raw)?;
            let snap = state
                .snapshot()
                .workspaces
                .into_iter()
                .find(|w| w.workspace.id == p.workspace_id)
                .ok_or_else(|| CoreError::not_found(format!("no workspace {}", p.workspace_id)))?;
            // `Pane::active` is an index into `Pane::surfaces`. That is an
            // implementation detail, not something a UI should have to mirror
            // (the first Swift port read it as an id and rendered gray panes),
            // so each pane also carries the resolved id.
            let panes: Vec<Value> = snap
                .panes
                .iter()
                .map(|pane| {
                    let mut value = serde_json::to_value(pane).unwrap_or(Value::Null);
                    if let (Some(id), Some(object)) = (pane.active_surface(), value.as_object_mut())
                    {
                        object.insert("active_surface".into(), json!(id));
                    }
                    value
                })
                .collect();
            Ok(json!({
                "workspace": snap.workspace,
                "panes": panes,
                "surfaces": snap.surfaces,
                "agents": snap.agents,
            }))
        }
        "workspace.select" => {
            let p: IdParam = params(raw)?;
            state.select_workspace(&p.workspace_id)?;
            if let Some(s) = state
                .workspace(&p.workspace_id)
                .and_then(|w| w.active_surface.clone())
            {
                let _ = ops.focus(&s);
            }
            Ok(json!({}))
        }
        "workspace.update" => {
            let p: WorkspaceUpdate = params(raw)?;
            let ws = state
                .workspace_mut(&p.workspace_id)
                .ok_or_else(|| CoreError::not_found(format!("no workspace {}", p.workspace_id)))?;
            if let Some(n) = p.name {
                ws.name = n;
            }
            if p.icon.is_some() {
                ws.icon = p.icon;
            }
            if p.color.is_some() {
                ws.color = p.color;
            }
            if p.clear_group_id.unwrap_or(false) {
                ws.group_id = None;
            } else if p.group_id.is_some() {
                ws.group_id = p.group_id;
            }
            if let Some(pinned) = p.pinned {
                ws.pinned = pinned;
            }
            let snapshot = ws.clone();
            state.emit(names::WORKSPACE_CHANGED, json!(snapshot));
            Ok(json!({"workspace": snapshot}))
        }
        "workspace.close" => {
            let p: IdParam = params(raw)?;
            close_workspace(state, ops, &p.workspace_id)?;
            Ok(json!({}))
        }
        "workspace.move" => {
            let p: WorkspaceMove = params(raw)?;
            move_workspace(state, &p.workspace_id, p.index)?;
            state.emit(
                names::WORKSPACE_MOVED,
                json!({"workspace_id": p.workspace_id, "index": p.index}),
            );
            Ok(json!({}))
        }

        // ---- group -----------------------------------------------------
        "group.list" => Ok(json!({"groups": state.groups})),
        "group.create" => {
            let p: GroupCreate = params(raw)?;
            let group = state.create_group(&p.name, p.color);
            Ok(json!({"group": group}))
        }
        "group.update" => {
            let p: GroupUpdate = params(raw)?;
            let color = if p.clear_color.unwrap_or(false) {
                Some(None)
            } else {
                p.color.map(Some)
            };
            let group = state.update_group(&p.group_id, p.name, color, p.collapsed)?;
            Ok(json!({"group": group}))
        }
        "group.delete" => {
            let p: GroupIdParam = params(raw)?;
            state.delete_group(&p.group_id)?;
            Ok(json!({}))
        }

        // ---- pane ------------------------------------------------------
        "pane.list" => {
            let p: OptionalWorkspace = params(raw)?;
            let panes: Vec<&Pane> = state
                .panes
                .values()
                .filter(|pane| {
                    p.workspace_id
                        .as_deref()
                        .map(|w| pane.workspace_id == w)
                        .unwrap_or(true)
                })
                .collect();
            Ok(json!({"panes": panes}))
        }
        "pane.focus" => {
            let p: PaneIdParam = params(raw)?;
            let pane = state
                .panes
                .get(&p.pane_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no pane {}", p.pane_id)))?;
            if let Some(s) = pane.active_surface() {
                let s = s.to_string();
                state.activate_surface(&s, ops)?;
            }
            Ok(json!({}))
        }
        "pane.resize" => {
            let p: PaneResize = params(raw)?;
            let pane = state
                .panes
                .get(&p.pane_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no pane {}", p.pane_id)))?;
            if !state_set_weight(state, &pane, p.weight) {
                return Err(CoreError::not_found("pane not in tree"));
            }
            let snapshot = state.workspace(&pane.workspace_id).cloned();
            state.emit(names::WORKSPACE_CHANGED, json!(snapshot));
            Ok(json!({}))
        }
        "split.resize" => {
            let p: SplitResize = params(raw)?;
            let mut changed = None;
            for ws in &mut state.workspaces {
                if ws.root.set_child_weight(&p.split_id, p.index, p.weight) {
                    changed = Some(ws.clone());
                    break;
                }
            }
            let Some(ws) = changed else {
                return Err(CoreError::not_found(format!("no split {}", p.split_id)));
            };
            state.emit(names::WORKSPACE_CHANGED, json!(ws));
            Ok(json!({}))
        }
        "pane.close" => {
            let p: PaneIdParam = params(raw)?;
            let pane = state
                .panes
                .get(&p.pane_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no pane {}", p.pane_id)))?;
            for surface_id in pane.surfaces {
                state.close_surface(&surface_id, ops)?;
            }
            Ok(json!({}))
        }
        "pane.zoom" => {
            let p: PaneZoom = params(raw)?;
            let pane = state
                .panes
                .get(&p.pane_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no pane {}", p.pane_id)))?;
            let current = state
                .workspace(&pane.workspace_id)
                .and_then(|w| w.zoomed_pane.clone());
            let zoomed = p
                .zoomed
                .unwrap_or(current.as_deref() != Some(p.pane_id.as_str()));
            let zoomed_pane = state.set_zoomed_pane(&p.pane_id, zoomed)?;
            Ok(json!({"zoomed_pane": zoomed_pane}))
        }
        "pane.swap" => {
            let p: PaneSwap = params(raw)?;
            let a = state
                .panes
                .get(&p.pane_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no pane {}", p.pane_id)))?;
            let b = state
                .panes
                .get(&p.target_pane_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no pane {}", p.target_pane_id)))?;
            if a.workspace_id != b.workspace_id {
                return Err(CoreError::new(
                    ErrorCode::InvalidState,
                    "panes are in different workspaces",
                ));
            }
            let ws = state
                .workspace_mut(&a.workspace_id)
                .ok_or_else(|| CoreError::not_found("workspace for pane"))?;
            if !ws.root.swap(&p.pane_id, &p.target_pane_id) {
                return Err(CoreError::not_found("pane not in tree"));
            }
            let snapshot = ws.clone();
            state.emit(
                names::PANE_SWAPPED,
                json!({
                    "workspace_id": a.workspace_id,
                    "pane_id": p.pane_id,
                    "target_pane_id": p.target_pane_id,
                    "workspace": snapshot,
                }),
            );
            Ok(json!({}))
        }
        "pane.move" => {
            let p: PaneSwap = params(raw)?;
            let a = state
                .panes
                .get(&p.pane_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no pane {}", p.pane_id)))?;
            let b = state
                .panes
                .get(&p.target_pane_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no pane {}", p.target_pane_id)))?;
            if a.workspace_id != b.workspace_id {
                return Err(CoreError::new(
                    ErrorCode::InvalidState,
                    "panes are in different workspaces",
                ));
            }
            let ws = state
                .workspace_mut(&a.workspace_id)
                .ok_or_else(|| CoreError::not_found("workspace for pane"))?;
            if !ws
                .root
                .move_leaf(&p.pane_id, &p.target_pane_id, p.before.unwrap_or(false))
            {
                return Err(CoreError::not_found("pane not in tree"));
            }
            let snapshot = ws.clone();
            state.emit(
                names::PANE_MOVED,
                json!({
                    "workspace_id": a.workspace_id,
                    "pane_id": p.pane_id,
                    "target_pane_id": p.target_pane_id,
                    "workspace": snapshot,
                }),
            );
            Ok(json!({}))
        }

        // ---- surface ---------------------------------------------------
        "surface.list" => {
            let p: SurfaceList = params(raw)?;
            let surfaces: Vec<&Surface> = state
                .surfaces
                .values()
                .filter(|s| {
                    p.workspace_id
                        .as_deref()
                        .is_none_or(|w| s.workspace_id == w)
                })
                .filter(|s| p.pane_id.as_deref().is_none_or(|pid| s.pane_id == pid))
                .collect();
            Ok(json!({"surfaces": surfaces}))
        }
        "surface.create" => {
            let p: SurfaceCreate = params(raw)?;
            let pane_id = match p.pane_id {
                Some(pid) => pid,
                None => default_pane(state).ok_or_else(|| {
                    CoreError::new(ErrorCode::InvalidState, "no workspace is open")
                })?,
            };
            let surface = state.add_surface(
                &pane_id,
                SpawnRequest {
                    cwd: p.cwd,
                    argv: p.argv.unwrap_or_default(),
                    env: p.env.unwrap_or_default(),
                    cols: 80,
                    rows: 24,
                    restore_text: None,
                },
                ops,
                p.focus.unwrap_or(true),
            )?;
            // A launch profile names its tab; the core stores it as a user
            // title, so an OSC title from the program cannot overwrite it.
            if let Some(label) = p.label.filter(|label| !label.trim().is_empty()) {
                set_user_title(state, &surface.id, &label);
            }
            Ok(json!({"surface_id": surface.id}))
        }
        "surface.split" => {
            let p: SurfaceSplit = params(raw)?;
            let surface = state
                .surface(&p.surface_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no surface {}", p.surface_id)))?;
            let (orientation, before) = match p.direction.as_str() {
                "right" | "horizontal" => (Orientation::Horizontal, false),
                "left" => (Orientation::Horizontal, true),
                "down" | "vertical" => (Orientation::Vertical, false),
                "up" => (Orientation::Vertical, true),
                other => {
                    return Err(CoreError::new(
                        ErrorCode::BadRequest,
                        format!("unknown direction {other}"),
                    ));
                }
            };
            let cwd = p.cwd.or(Some(surface.cwd.clone()));
            let (s, pane) = state.split_surface(
                &p.surface_id,
                orientation,
                before,
                SpawnRequest {
                    cwd,
                    argv: p.argv.unwrap_or_default(),
                    env: vec![],
                    cols: 80,
                    rows: 24,
                    restore_text: None,
                },
                p.focus.unwrap_or(true),
                ops,
            )?;
            Ok(json!({"surface_id": s.id, "pane_id": pane.id}))
        }
        "surface.focus" => {
            let p: SurfaceIdParam = params(raw)?;
            let s = state.activate_surface(&p.surface_id, ops)?;
            Ok(json!({"surface_id": s.id}))
        }
        "surface.activate" => {
            let p: SurfaceIdParam = params(raw)?;
            let s = state.activate_surface(&p.surface_id, ops)?;
            Ok(json!({"surface_id": s.id}))
        }
        "surface.cycle" => {
            let p: SurfaceCycle = params(raw)?;
            let delta = match p.direction.as_str() {
                "next" => 1,
                "prev" | "previous" => -1,
                other => {
                    return Err(CoreError::new(
                        ErrorCode::BadRequest,
                        format!("unknown direction {other}"),
                    ));
                }
            };
            let s = state.cycle_surface(&p.surface_id, delta, ops)?;
            Ok(json!({"surface_id": s.id}))
        }
        "surface.close" => {
            let p: SurfaceIdParam = params(raw)?;
            state.close_surface(&p.surface_id, ops)?;
            Ok(json!({}))
        }
        "surface.update" => {
            let p: SurfaceUpdate = params(raw)?;
            let mut title = None;
            let mut pwd = None;
            let mut progress = None;
            let mut bells = None;
            let mut bell_workspace = None;
            {
                let s = state
                    .surface_mut(&p.surface_id)
                    .ok_or_else(|| CoreError::not_found(format!("no surface {}", p.surface_id)))?;
                if let Some(t) = p.title {
                    s.title = t.clone();
                    title = Some(t);
                }
                if let Some(c) = p.cwd {
                    s.cwd = c.clone();
                    pwd = Some(c);
                }
                if p.clear_progress.unwrap_or(false) {
                    s.progress = None;
                    progress = Some(None);
                } else if let Some(v) = p.progress {
                    let v = v.clamp(0.0, 1.0) as f32;
                    s.progress = Some(v);
                    progress = Some(Some(v));
                }
                if p.bell.unwrap_or(false) {
                    s.bell_count = s.bell_count.saturating_add(1);
                    bells = Some(s.bell_count);
                    bell_workspace = Some(s.workspace_id.clone());
                }
            }
            let id = p.surface_id;
            if let Some(ws_id) = bell_workspace
                && state.selected_workspace.as_deref() != Some(ws_id.as_str())
                && let Some(ws) = state.workspace_mut(&ws_id)
            {
                ws.unread = ws.unread.saturating_add(1);
                let snapshot = ws.clone();
                state.emit(names::WORKSPACE_CHANGED, json!(snapshot));
            }
            if let Some(t) = title {
                state.emit(
                    names::SURFACE_TITLE_CHANGED,
                    json!({"surface_id": id, "title": t}),
                );
            }
            if let Some(c) = pwd {
                state.emit(
                    names::SURFACE_PWD_CHANGED,
                    json!({"surface_id": id, "cwd": c}),
                );
            }
            if let Some(v) = progress {
                state.emit(
                    names::SURFACE_PROGRESS,
                    json!({"surface_id": id, "progress": v}),
                );
            }
            if let Some(n) = bells {
                state.emit(names::SURFACE_BELL, json!({"surface_id": id, "count": n}));
            }
            if p.exited.unwrap_or(false) {
                state.mark_agent_exited(&id, ops);
                state.emit(names::SURFACE_EXITED, json!({"surface_id": id}));
            }
            Ok(json!({"surface": state.surface(&id)}))
        }
        "surface.rename" => {
            let p: SurfaceRename = params(raw)?;
            let title = p.title.trim().to_string();
            let surface = state
                .surface_mut(&p.surface_id)
                .ok_or_else(|| CoreError::not_found(format!("no surface {}", p.surface_id)))?;
            surface.user_title = if title.is_empty() { None } else { Some(title) };
            let surface_id = surface.id.clone();
            let user_title = surface.user_title.clone();
            state.emit(
                names::SURFACE_RENAMED,
                json!({"surface_id": surface_id, "user_title": user_title}),
            );
            Ok(json!({}))
        }
        "surface.move" => {
            let p: SurfaceMove = params(raw)?;
            let surface = state
                .surface(&p.surface_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no surface {}", p.surface_id)))?;

            let target_pane = match (&p.pane_id, &p.window_id) {
                (Some(pane_id), _) => pane_id.clone(),
                (None, Some(window_id)) => target_pane_for_window(state, window_id)?,
                (None, None) => {
                    let index = p.index.unwrap_or(usize::MAX);
                    reorder_surface(state, &surface.id, index)?;
                    return Ok(json!({}));
                }
            };
            move_surface_to_pane(state, surface, &target_pane, p.index)?;
            Ok(json!({}))
        }
        "surface.restart" => {
            let p: SurfaceIdParam = params(raw)?;
            let surface = state
                .surface(&p.surface_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no surface {}", p.surface_id)))?;
            let (argv, cwd, env) = launch_for_surface(state, &surface);
            respawn_surface(state, &surface, cwd, argv, env, ops)?;
            Ok(json!({"surface_id": surface.id}))
        }
        "surface.duplicate" => {
            let p: SurfaceDuplicate = params(raw)?;
            let surface = state
                .surface(&p.surface_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no surface {}", p.surface_id)))?;
            let (argv, cwd, env) = launch_for_surface(state, &surface);
            let duplicate = state.add_surface(
                &surface.pane_id,
                SpawnRequest {
                    cwd: Some(cwd).filter(|c| !c.is_empty()),
                    argv,
                    env,
                    cols: surface.cols.max(80),
                    rows: surface.rows.max(24),
                    restore_text: None,
                },
                ops,
                p.focus.unwrap_or(false),
            )?;
            Ok(json!({"surface_id": duplicate.id}))
        }
        "surface.send_text" => {
            let p: SendText = params(raw)?;
            state
                .surface(&p.surface_id)
                .ok_or_else(|| CoreError::not_found(format!("no surface {}", p.surface_id)))?;
            ops.send_text_held(&p.surface_id, &p.text, p.hold_ms)?;
            Ok(json!({}))
        }
        "surface.send_key" => {
            let p: SendKey = params(raw)?;
            state
                .surface(&p.surface_id)
                .ok_or_else(|| CoreError::not_found(format!("no surface {}", p.surface_id)))?;
            ops.send_key(&p.surface_id, &p.key, &p.mods.unwrap_or_default())?;
            Ok(json!({}))
        }
        "surface.read_text" => {
            let p: ReadText = params(raw)?;
            state
                .surface(&p.surface_id)
                .ok_or_else(|| CoreError::not_found(format!("no surface {}", p.surface_id)))?;
            let scope = match p.scope.as_deref() {
                None | Some("screen") => ReadScope::Screen,
                Some("scrollback") => ReadScope::Scrollback,
                Some(other) => {
                    return Err(CoreError::new(
                        ErrorCode::BadRequest,
                        format!("unknown scope {other}"),
                    ));
                }
            };
            let rb = ops.read_text(&p.surface_id, scope, p.max_bytes.unwrap_or(1 << 20))?;
            Ok(json!({"text": rb.text, "truncated": rb.truncated}))
        }
        "surface.resize" => {
            let p: SurfaceResize = params(raw)?;
            let pixels = match (p.pixel_width, p.pixel_height) {
                (Some(width), Some(height)) if width > 0 && height > 0 => Some((width, height)),
                _ => None,
            };
            ops.resize_pixels(&p.surface_id, p.cols, p.rows, pixels)?;
            if let Some(s) = state.surface_mut(&p.surface_id) {
                s.cols = p.cols;
                s.rows = p.rows;
            }
            Ok(json!({}))
        }

        // ---- agent -----------------------------------------------------
        "agent.register" => {
            let p: AgentRegister = params(raw)?;
            let agent = state.register_agent_with_id(
                AgentRegistration {
                    surface_id: &p.surface_id,
                    id: p.agent_id.as_deref(),
                    provider: p.provider.as_deref(),
                    name: p.name.as_deref(),
                    resume: p.resume,
                    meta: p.meta.unwrap_or(Value::Null),
                    parent: p.parent.as_deref(),
                },
                ops,
            )?;
            Ok(json!({"agent": agent}))
        }
        "agent.detect" => {
            let p: SurfaceIdParam = params(raw)?;
            let agent = state.detect_agent(&p.surface_id, ops)?;
            Ok(json!({"agent": agent}))
        }
        "agent.update" => {
            let p: AgentUpdate = params(raw)?;
            let progress = if p.clear_progress {
                Some(None)
            } else {
                p.progress.map(Some)
            };
            let mut agent =
                state.update_agent(&p.agent_id, p.state, p.detail, progress, p.meta, ops)?;
            if let Some(session_ref) = p.session_ref {
                agent = state.set_agent_session_ref(&p.agent_id, &session_ref, ops)?;
            }
            Ok(json!({"agent": agent}))
        }
        "agent.ack" => {
            let p: AgentIdParam = params(raw)?;
            let agent = state.ack_agent_attention(&p.agent_id)?;
            Ok(json!({"agent": agent}))
        }
        "agent.report" => {
            let p: AgentReport = params(raw)?;
            let agent = state.report_to_parent(&p.agent_id, &p.message, ops)?;
            Ok(json!({"agent": agent}))
        }
        "agent.get" => {
            let p: AgentIdParam = params(raw)?;
            let agent = state
                .agent(&p.agent_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no agent {}", p.agent_id)))?;
            Ok(json!({"agent": agent}))
        }
        "agent.list" => {
            let p: AgentList = params(raw)?;
            let agents: Vec<_> = state
                .agents
                .values()
                .filter(|a| {
                    p.workspace_id
                        .as_deref()
                        .is_none_or(|w| a.workspace_id == w)
                })
                .filter(|a| p.state.map(|s| a.state == s).unwrap_or(true))
                .filter(|a| {
                    p.parent
                        .as_deref()
                        .is_none_or(|parent| a.parent.as_deref() == Some(parent))
                })
                .collect();
            Ok(json!({"agents": agents}))
        }
        "agent.mute" => {
            let p: AgentMute = params(raw)?;
            state.set_muted_providers(p.providers);
            Ok(json!({}))
        }
        "agent.usage" => {
            let p: AgentUsage = params(raw)?;
            let agent =
                state.set_agent_usage(&p.agent_id, p.tokens_in, p.tokens_out, p.cost_usd)?;
            Ok(json!({"agent": agent}))
        }
        "agent.usage_summary" => {
            let p: WorkspaceUsageQuery = params(raw)?;
            let usage = state.workspace_usage(p.workspace_id.as_deref());
            Ok(json!({"usage": usage}))
        }
        "agent.clear" => {
            let p: AgentIdParam = params(raw)?;
            state.clear_agent(&p.agent_id)?;
            Ok(json!({}))
        }
        "agent.inbox" => {
            let p: AgentInbox = params(raw)?;
            let limit = p.limit.unwrap_or(200).min(crate::state::INBOX_LIMIT);
            let events =
                state.inbox_events(p.workspace_id.as_deref(), p.agent_id.as_deref(), limit);
            Ok(json!({"events": events}))
        }
        "agent.resume" => {
            let p: AgentIdParam = params(raw)?;
            let agent = state
                .agent(&p.agent_id)
                .cloned()
                .ok_or_else(|| CoreError::not_found(format!("no agent {}", p.agent_id)))?;
            let (argv, cwd) = match &agent.resume {
                Some(r) => {
                    let provider = providers::by_id(&agent.provider);
                    let argv = match provider {
                        Some(p) if r.session_ref.is_some() && !p.resume.is_empty() => {
                            let extras = providers::launch_args(p, &r.argv);
                            providers::resume_argv(p, r.session_ref.as_deref(), &extras)
                        }
                        _ => r.argv.clone(),
                    };
                    (argv, r.cwd.clone())
                }
                None => {
                    return Err(CoreError::new(
                        ErrorCode::Unsupported,
                        format!("agent {} has no resume payload", agent.id),
                    ));
                }
            };
            let surface = state.add_surface(
                &{
                    let s = state
                        .surface(&agent.surface_id)
                        .ok_or_else(|| CoreError::not_found("surface for agent"))?;
                    s.pane_id.clone()
                },
                SpawnRequest {
                    cwd: Some(cwd),
                    argv,
                    env: vec![],
                    cols: 80,
                    rows: 24,
                    restore_text: None,
                },
                ops,
                true,
            )?;
            let new_agent = state.register_agent(
                &surface.id,
                Some(&agent.provider),
                Some(&agent.name),
                agent.resume.clone(),
                agent.meta.clone(),
                ops,
            )?;
            Ok(json!({"surface_id": surface.id, "agent_id": new_agent.id}))
        }

        // ---- notification ----------------------------------------------
        "notification.create" => {
            let p: NotifCreate = params(raw)?;
            let level = match p.level.as_deref() {
                Some("needs_input") => NotifLevel::NeedsInput,
                Some("error") => NotifLevel::Error,
                None | Some("info") => NotifLevel::Info,
                Some(other) => {
                    return Err(CoreError::new(
                        ErrorCode::BadRequest,
                        format!("unknown level {other}"),
                    ));
                }
            };
            let n = state.add_notification(
                level,
                &p.title,
                p.body.as_deref(),
                p.workspace_id,
                p.surface_id,
                ops,
            );
            Ok(json!({"notification": n}))
        }
        "notification.list" => {
            let p: NotifList = params(raw)?;
            let list: Vec<_> = state
                .notifications
                .iter()
                .filter(|n| !p.unread_only || !n.acked)
                .collect();
            Ok(json!({"notifications": list}))
        }
        "notification.ack" => {
            let p: NotifAck = params(raw)?;
            state.ack_notification(&p.notification_id)?;
            Ok(json!({}))
        }
        "notification.clear" => {
            state.notifications.clear();
            Ok(json!({}))
        }

        // ---- events ----------------------------------------------------
        "events.subscribe" => {
            let p: Subscribe = params(raw)?;
            let types = p
                .types
                .unwrap_or_else(|| names::ALL.iter().map(|s| s.to_string()).collect());
            Ok(json!({"subscribed": types}))
        }
        "events.unsubscribe" => Ok(json!({"subscribed": []})),

        // ---- session ---------------------------------------------------
        "session.dump" => Ok(json!({"session": state.snapshot()})),
        "session.save" => Ok(json!({"path": crate::store::snapshot_path()})),
        "session.restore" => {
            let p: SessionRestore = params(raw)?;
            let restored = crate::store::restore(state, p.session, ops)?;
            Ok(json!({"restored": restored}))
        }

        other => Err(CoreError::new(
            ErrorCode::MethodNotFound,
            format!("unknown method {other}"),
        )),
    }
}

// ---- helpers ----------------------------------------------------------

fn state_set_weight(state: &mut AppState, pane: &Pane, weight: f32) -> bool {
    state
        .workspace_mut(&pane.workspace_id)
        .map(|w| w.root.set_weight(&pane.id, weight))
        .unwrap_or(false)
}

/// Name a surface the way `surface.rename` would, including the event, so a
/// client that keys a tab label off the stream sees the name it was created
/// with rather than an untitled tab followed by silence.
fn set_user_title(state: &mut AppState, surface_id: &str, title: &str) {
    let title = title.trim();
    if title.is_empty() {
        return;
    }
    if let Some(surface) = state.surface_mut(surface_id) {
        surface.user_title = Some(title.to_string());
        let user_title = surface.user_title.clone();
        state.emit(
            names::SURFACE_RENAMED,
            json!({"surface_id": surface_id, "user_title": user_title}),
        );
    }
}

fn default_pane(state: &AppState) -> Option<String> {
    let workspace = state
        .selected_workspace
        .as_deref()
        .and_then(|id| state.workspace(id))
        .or_else(|| {
            state
                .selected_window
                .as_deref()
                .and_then(|id| state.window(id))
                .and_then(|w| w.active_workspace.as_deref())
                .and_then(|id| state.workspace(id))
        })
        .or_else(|| {
            state.workspaces.iter().find(|w| {
                w.window_id.as_deref() == state.selected_window.as_deref()
                    || state.selected_window.is_none()
            })
        })
        .or_else(|| state.workspaces.first())?;
    workspace
        .active_surface
        .as_deref()
        .and_then(|s| state.surface(s))
        .map(|s| s.pane_id.clone())
        .or_else(|| workspace.root.leaves().first().map(|s| s.to_string()))
}

fn close_workspace(state: &mut AppState, ops: &dyn SurfaceOps, id: &str) -> Result<(), CoreError> {
    let ws = state
        .workspace(id)
        .cloned()
        .ok_or_else(|| CoreError::not_found(format!("no workspace {id}")))?;
    let pane_ids: Vec<String> = ws.root.leaves().iter().map(|s| s.to_string()).collect();
    let mut surfaces: Vec<String> = Vec::new();
    for pid in pane_ids {
        if let Some(p) = state.panes.get(&pid) {
            surfaces.extend(p.surfaces.iter().cloned());
        }
    }
    for s in surfaces {
        let _ = state.close_surface(&s, ops);
    }
    if state.workspace(id).is_some() {
        state.workspaces.retain(|w| w.id != id);
        if state.selected_workspace.as_deref() == Some(id) {
            state.selected_workspace = state.workspaces.first().map(|w| w.id.clone());
        }
        state.emit(names::WORKSPACE_CLOSED, json!({"workspace_id": id}));
    }
    Ok(())
}

fn move_workspace(state: &mut AppState, id: &str, index: usize) -> Result<(), CoreError> {
    let pos = state
        .workspaces
        .iter()
        .position(|w| w.id == id)
        .ok_or_else(|| CoreError::not_found(format!("no workspace {id}")))?;
    let ws = state.workspaces.remove(pos);
    let idx = index.min(state.workspaces.len());
    state.workspaces.insert(idx, ws);
    Ok(())
}

// ---- surface movement helpers -----------------------------------------

/// Reorder a tab inside its own pane. `index` is clamped.
fn reorder_surface(state: &mut AppState, surface_id: &str, index: usize) -> Result<(), CoreError> {
    let surface = state
        .surface(surface_id)
        .cloned()
        .ok_or_else(|| CoreError::not_found(format!("no surface {surface_id}")))?;
    let pane = state
        .panes
        .get_mut(&surface.pane_id)
        .ok_or_else(|| CoreError::not_found("pane for surface"))?;
    let from = pane
        .surfaces
        .iter()
        .position(|id| id == surface_id)
        .ok_or_else(|| CoreError::not_found("surface not in its pane"))?;
    let active = pane.active_surface().map(str::to_string);
    let to = index.min(pane.surfaces.len().saturating_sub(1));
    if from != to {
        let id = pane.surfaces.remove(from);
        pane.surfaces.insert(to, id);
        if let Some(active) = active {
            pane.active = pane
                .surfaces
                .iter()
                .position(|id| *id == active)
                .unwrap_or(pane.active);
        }
    }
    state.emit(
        names::SURFACE_MOVED,
        json!({"surface_id": surface_id, "index": to}),
    );
    Ok(())
}

/// The pane a surface lands in when the caller names a window. Creates a
/// workspace in that window when it has none.
fn target_pane_for_window(state: &mut AppState, window_id: &str) -> Result<String, CoreError> {
    if state.window(window_id).is_none() {
        return Err(CoreError::not_found(format!("no window {window_id}")));
    }
    let workspace_id = state
        .window(window_id)
        .and_then(|w| w.active_workspace.clone())
        .filter(|id| state.workspace(id).is_some())
        .or_else(|| {
            state
                .workspaces
                .iter()
                .find(|w| w.window_id.as_deref() == Some(window_id))
                .map(|w| w.id.clone())
        });
    let workspace_id = match workspace_id {
        Some(id) => id,
        None => {
            let workspace = state.create_empty_workspace_in(window_id, None)?;
            return workspace
                .root
                .leaves()
                .first()
                .map(|pane| pane.to_string())
                .ok_or_else(|| {
                    CoreError::new(ErrorCode::InvalidState, "target workspace has no pane")
                });
        }
    };
    state
        .workspace(&workspace_id)
        .and_then(|w| w.root.leaves().first().map(|pane| pane.to_string()))
        .ok_or_else(|| CoreError::new(ErrorCode::InvalidState, "target workspace has no pane"))
}

/// Move a surface into another pane, reparenting it and pruning an emptied
/// source pane (and its workspace, if that was the last pane).
fn move_surface_to_pane(
    state: &mut AppState,
    surface: Surface,
    target_pane_id: &str,
    index: Option<usize>,
) -> Result<(), CoreError> {
    let target = state
        .panes
        .get(target_pane_id)
        .cloned()
        .ok_or_else(|| CoreError::not_found(format!("no pane {target_pane_id}")))?;
    if target.id == surface.pane_id {
        let index = index.unwrap_or(target.surfaces.len().saturating_sub(1));
        return reorder_surface(state, &surface.id, index);
    }
    let target_workspace = target.workspace_id.clone();

    let mut source_empty = false;
    if let Some(pane) = state.panes.get_mut(&surface.pane_id) {
        pane.surfaces.retain(|id| id != &surface.id);
        if pane.active >= pane.surfaces.len() {
            pane.active = pane.surfaces.len().saturating_sub(1);
        }
        source_empty = pane.surfaces.is_empty();
    }
    if let Some(pane) = state.panes.get_mut(target_pane_id) {
        let at = index
            .unwrap_or(pane.surfaces.len())
            .min(pane.surfaces.len());
        pane.surfaces.insert(at, surface.id.clone());
        pane.active = at;
    }
    if let Some(s) = state.surface_mut(&surface.id) {
        s.pane_id = target_pane_id.to_string();
        s.workspace_id = target_workspace.clone();
    }

    if source_empty {
        state.panes.remove(&surface.pane_id);
        let source_workspace = surface.workspace_id.clone();
        let mut gone = false;
        if let Some(ws) = state.workspace_mut(&source_workspace) {
            let root_was_leaf = matches!(
                &ws.root,
                PaneNode::Leaf { pane_id } if pane_id == &surface.pane_id
            );
            ws.root.remove(&surface.pane_id);
            if ws.zoomed_pane.as_deref() == Some(surface.pane_id.as_str()) {
                ws.zoomed_pane = None;
            }
            if ws.active_surface.as_deref() == Some(surface.id.as_str()) {
                ws.active_surface = None;
            }
            gone = root_was_leaf || ws.root.is_empty();
        }
        if gone {
            let window_id = state
                .workspace(&source_workspace)
                .and_then(|w| w.window_id.clone());
            state.workspaces.retain(|w| w.id != source_workspace);
            if state.selected_workspace.as_deref() == Some(source_workspace.as_str()) {
                state.selected_workspace = None;
            }
            if let Some(window_id) = window_id
                && let Some(win) = state.window_mut(&window_id)
                && win.active_workspace.as_deref() == Some(source_workspace.as_str())
            {
                win.active_workspace = None;
                win.active_surface = None;
            }
            state.emit(
                names::WORKSPACE_CLOSED,
                json!({"workspace_id": source_workspace}),
            );
        }
    }

    if let Some(window_id) = state
        .workspace(&target_workspace)
        .and_then(|w| w.window_id.clone())
    {
        if let Some(win) = state.window_mut(&window_id) {
            win.active_workspace = Some(target_workspace.clone());
            win.active_surface = Some(surface.id.clone());
        }
        if state.selected_window.as_deref() == Some(window_id.as_str()) {
            state.selected_workspace = Some(target_workspace.clone());
            state.selected_surface = Some(surface.id.clone());
        }
    }
    state.emit(
        names::SURFACE_MOVED,
        json!({
            "surface_id": surface.id,
            "workspace_id": target_workspace,
            "pane_id": target_pane_id,
            "index": index,
        }),
    );
    Ok(())
}

/// The command to replay for a surface: its recorded launch, else an agent's
/// resume payload, else a bare shell in the saved cwd.
fn launch_for_surface(
    state: &AppState,
    surface: &Surface,
) -> (Vec<String>, String, Vec<(String, String)>) {
    if !surface.argv.is_empty() {
        return (
            surface.argv.clone(),
            surface.cwd.clone(),
            surface.env.clone(),
        );
    }
    if let Some(agent) = state.agent_for_surface(&surface.id)
        && let Some(resume) = &agent.resume
    {
        let cwd = if resume.cwd.is_empty() {
            surface.cwd.clone()
        } else {
            resume.cwd.clone()
        };
        let env = resume
            .env
            .iter()
            .filter(|(key, _)| !key.starts_with("BERTH_"))
            .cloned()
            .collect();
        return (resume.argv.clone(), cwd, env);
    }
    (Vec::new(), surface.cwd.clone(), surface.env.clone())
}

fn respawn_surface(
    state: &mut AppState,
    surface: &Surface,
    cwd: String,
    argv: Vec<String>,
    env: Vec<(String, String)>,
    ops: &dyn SurfaceOps,
) -> Result<(), CoreError> {
    let _ = ops.close(&surface.id);
    let mut env: Vec<(String, String)> = env
        .into_iter()
        .filter(|(key, _)| !key.starts_with("BERTH_"))
        .collect();
    env.push(("BERTH_SURFACE_ID".into(), surface.id.clone()));
    env.push(("BERTH_WORKSPACE_ID".into(), surface.workspace_id.clone()));
    env.push(("BERTH_PROTOCOL".into(), PROTOCOL_VERSION.to_string()));
    if let Some(agent_id) = &surface.agent_id {
        env.push(("BERTH_AGENT_ID".into(), agent_id.clone()));
    }
    let spawned = ops
        .spawn(SpawnRequest {
            cwd: Some(cwd).filter(|c| !c.is_empty()),
            argv,
            env,
            cols: surface.cols.max(80),
            rows: surface.rows.max(24),
            restore_text: None,
        })
        .map_err(|e| CoreError::new(e.code, format!("restart failed: {}", e.message)))?;
    if let Some(s) = state.surface_mut(&surface.id) {
        s.pid = if spawned.pid == 0 {
            None
        } else {
            Some(spawned.pid)
        };
        s.tty = if spawned.tty.is_empty() {
            None
        } else {
            Some(spawned.tty)
        };
    }
    if let Some(snapshot) = state.surface(&surface.id).cloned() {
        state.emit(names::SURFACE_RESTARTED, json!(snapshot));
    }
    Ok(())
}

// ---- params -----------------------------------------------------------

#[derive(Debug, Deserialize)]
struct WindowIdParam {
    window_id: String,
}
#[derive(Debug, Deserialize)]
struct WindowCreate {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kind: Option<crate::model::WindowKind>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    focus: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct WindowUpdate {
    window_id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    bounds: Option<WindowBounds>,
    #[serde(default)]
    clear_bounds: Option<bool>,
    #[serde(default)]
    monitor: Option<String>,
    #[serde(default)]
    sidebar_width: Option<f64>,
    #[serde(default)]
    broadcast: Option<bool>,
    #[serde(default)]
    active_workspace: Option<String>,
}
#[derive(Debug, Deserialize)]
struct IdParam {
    workspace_id: String,
}
#[derive(Debug, Deserialize)]
struct OptionalWorkspace {
    #[serde(default)]
    workspace_id: Option<String>,
}
#[derive(Debug, Deserialize)]
struct PaneIdParam {
    pane_id: String,
}
#[derive(Debug, Deserialize)]
struct PaneResize {
    pane_id: String,
    weight: f32,
}
#[derive(Debug, Deserialize)]
struct PaneZoom {
    pane_id: String,
    #[serde(default)]
    zoomed: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct PaneSwap {
    pane_id: String,
    target_pane_id: String,
    #[serde(default)]
    before: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct SplitResize {
    split_id: String,
    index: usize,
    weight: f32,
}
#[derive(Debug, Deserialize)]
struct WorkspaceCreate {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    window_id: Option<String>,
    #[serde(default)]
    focus: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct GroupCreate {
    name: String,
    #[serde(default)]
    color: Option<String>,
}
#[derive(Debug, Deserialize)]
struct GroupUpdate {
    group_id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    clear_color: Option<bool>,
    #[serde(default)]
    collapsed: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct GroupIdParam {
    group_id: String,
}
#[derive(Debug, Deserialize)]
struct WorkspaceUpdate {
    workspace_id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    color: Option<String>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    clear_group_id: Option<bool>,
    #[serde(default)]
    pinned: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct WorkspaceMove {
    workspace_id: String,
    index: usize,
}
#[derive(Debug, Deserialize)]
struct SurfaceList {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    pane_id: Option<String>,
}
#[derive(Debug, Deserialize)]
struct RememberScreen {
    surface_id: String,
    text: String,
}
#[derive(Debug, Deserialize)]
struct LaunchOpen {
    name: String,
    /// `tab` (default) or `workspace`.
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    pane_id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    focus: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct LayoutSave {
    name: String,
    #[serde(default)]
    workspace_id: Option<String>,
}
#[derive(Debug, Deserialize)]
struct LayoutOpen {
    name: String,
}
#[derive(Debug, Deserialize)]
struct SurfaceCreate {
    #[serde(default)]
    pane_id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    argv: Option<Vec<String>>,
    #[serde(default)]
    env: Option<Vec<(String, String)>>,
    /// A label for the new tab. A launch profile's label arrives this way, so
    /// the core needs no copy of the config to name the tab it started.
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    focus: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct SurfaceSplit {
    surface_id: String,
    direction: String,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    argv: Option<Vec<String>>,
    #[serde(default)]
    focus: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct SurfaceIdParam {
    surface_id: String,
}
#[derive(Debug, Deserialize)]
struct SurfaceCycle {
    surface_id: String,
    direction: String,
}
#[derive(Debug, Deserialize)]
struct SurfaceUpdate {
    surface_id: String,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    progress: Option<f64>,
    #[serde(default)]
    clear_progress: Option<bool>,
    #[serde(default)]
    bell: Option<bool>,
    #[serde(default)]
    exited: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct SurfaceRename {
    surface_id: String,
    title: String,
}
#[derive(Debug, Deserialize)]
struct SurfaceMove {
    surface_id: String,
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    pane_id: Option<String>,
    #[serde(default)]
    window_id: Option<String>,
}
#[derive(Debug, Deserialize)]
struct SurfaceDuplicate {
    surface_id: String,
    #[serde(default)]
    focus: Option<bool>,
}
#[derive(Debug, Deserialize)]
struct SendText {
    surface_id: String,
    text: String,
    /// Hold the text while the user has a draft in this surface, up to this
    /// many milliseconds. Zero sends at once.
    #[serde(default)]
    hold_ms: u64,
}
#[derive(Debug, Deserialize)]
struct SendKey {
    surface_id: String,
    key: String,
    #[serde(default)]
    mods: Option<Vec<String>>,
}
#[derive(Debug, Deserialize)]
struct ReadText {
    surface_id: String,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    max_bytes: Option<usize>,
}
#[derive(Debug, Deserialize)]
struct SurfaceResize {
    surface_id: String,
    cols: u16,
    rows: u16,
    #[serde(default)]
    pixel_width: Option<u32>,
    #[serde(default)]
    pixel_height: Option<u32>,
}
#[derive(Debug, Deserialize)]
struct AgentRegister {
    surface_id: String,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    resume: Option<Resume>,
    #[serde(default)]
    meta: Option<Value>,
    /// The agent that started this one, if any.
    #[serde(default)]
    parent: Option<String>,
}
#[derive(Debug, Deserialize)]
struct AgentUpdate {
    agent_id: String,
    #[serde(default)]
    state: Option<AgentState>,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    progress: Option<f32>,
    #[serde(default)]
    clear_progress: bool,
    #[serde(default)]
    meta: Option<Value>,
    #[serde(default)]
    session_ref: Option<String>,
}
#[derive(Debug, Deserialize)]
struct AgentIdParam {
    agent_id: String,
}
#[derive(Debug, Deserialize)]
struct AgentReport {
    agent_id: String,
    message: String,
}
#[derive(Debug, Deserialize)]
struct AgentMute {
    #[serde(default)]
    providers: Vec<String>,
}
#[derive(Debug, Deserialize)]
struct AgentUsage {
    agent_id: String,
    #[serde(default)]
    tokens_in: Option<u64>,
    #[serde(default)]
    tokens_out: Option<u64>,
    #[serde(default)]
    cost_usd: Option<f64>,
}
#[derive(Debug, Deserialize)]
struct WorkspaceUsageQuery {
    #[serde(default)]
    workspace_id: Option<String>,
}
#[derive(Debug, Deserialize)]
struct AgentInbox {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}
#[derive(Debug, Deserialize)]
struct AgentList {
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    state: Option<AgentState>,
    /// Only agents started by this agent.
    #[serde(default)]
    parent: Option<String>,
}
#[derive(Debug, Deserialize)]
struct NotifCreate {
    title: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    level: Option<String>,
    #[serde(default)]
    workspace_id: Option<String>,
    #[serde(default)]
    surface_id: Option<String>,
}
#[derive(Debug, Deserialize)]
struct NotifList {
    #[serde(default)]
    unread_only: bool,
}
#[derive(Debug, Deserialize)]
struct NotifAck {
    notification_id: String,
}
#[derive(Debug, Deserialize)]
struct Subscribe {
    #[serde(default)]
    types: Option<Vec<String>>,
}
#[derive(Debug, Deserialize)]
struct SessionRestore {
    session: crate::store::Snapshot,
}

/// Methods advertised by `system.capabilities`.
pub const METHODS: &[&str] = &[
    "system.hello",
    "system.ping",
    "system.capabilities",
    "system.clients",
    "window.list",
    "window.create",
    "window.quick",
    "window.get",
    "window.select",
    "window.update",
    "window.close",
    "surface.remember_screen",
    "launch.configure",
    "launch.list",
    "launch.open",
    "layout.save",
    "layout.list",
    "layout.open",
    "workspace.list",
    "workspace.create",
    "workspace.get",
    "workspace.layout",
    "workspace.update",
    "workspace.select",
    "workspace.close",
    "workspace.move",
    "group.list",
    "group.create",
    "group.update",
    "group.delete",
    "pane.list",
    "pane.focus",
    "pane.zoom",
    "pane.swap",
    "pane.move",
    "pane.resize",
    "split.resize",
    "pane.close",
    "surface.list",
    "surface.create",
    "surface.split",
    "surface.focus",
    "surface.activate",
    "surface.cycle",
    "surface.close",
    "surface.update",
    "surface.rename",
    "surface.move",
    "surface.restart",
    "surface.duplicate",
    "surface.send_text",
    "surface.send_key",
    "surface.read_text",
    "surface.resize",
    "agent.register",
    "agent.detect",
    "agent.update",
    "agent.get",
    "agent.list",
    "agent.inbox",
    "agent.clear",
    "agent.ack",
    "agent.report",
    "agent.mute",
    "agent.usage",
    "agent.usage_summary",
    "agent.resume",
    "notification.create",
    "notification.list",
    "notification.ack",
    "notification.clear",
    "events.subscribe",
    "events.unsubscribe",
    "session.dump",
    "session.save",
    "session.restore",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NullOps;

    fn req(method: &str, params: Value) -> Request {
        Request {
            id: json!(1),
            method: method.into(),
            params,
        }
    }

    fn call(state: &mut AppState, method: &str, params: Value) -> Value {
        let r = dispatch(state, &NullOps, &req(method, params));
        assert!(r.ok, "{} failed: {:?}", method, r.error);
        r.result.unwrap()
    }

    fn first_surface(state: &mut AppState) -> String {
        call(state, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn pane_of(state: &AppState, surface_id: &str) -> String {
        state.surface(surface_id).unwrap().pane_id.clone()
    }

    #[test]
    fn given_window_quick_twice_then_it_reuses_the_same_window_and_workspace() {
        let mut st = AppState::default();
        let first = call(&mut st, "window.quick", json!({}));
        let first_id = first["window"]["id"].as_str().unwrap().to_string();
        assert_eq!(first["window"]["kind"], json!("quick"));

        let second = call(&mut st, "window.quick", json!({}));
        assert_eq!(second["window"]["id"], json!(first_id));
        // The dropdown keeps one window, not one per press.
        let listed = call(&mut st, "window.list", json!({}));
        let quick: Vec<_> = listed["windows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["kind"] == json!("quick"))
            .collect();
        assert_eq!(quick.len(), 1);
    }

    #[test]
    fn given_a_quick_window_then_it_gets_its_own_workspace_and_keeps_the_selection() {
        let mut st = AppState::default();
        let main = call(&mut st, "window.create", json!({"name": "main"}));
        let main_id = main["window"]["id"].as_str().unwrap().to_string();
        let before = call(&mut st, "window.list", json!({}))["selected_window"].clone();

        call(&mut st, "window.quick", json!({}));

        let listed = call(&mut st, "window.list", json!({}));
        // Opening the drop-down must not repoint the selection: every
        // "selected" operation would otherwise act on the drop-down.
        assert_eq!(listed["selected_window"], before);
        let windows = listed["windows"].as_array().unwrap();
        let main_window = windows.iter().find(|w| w["id"] == json!(main_id)).unwrap();
        let quick = windows
            .iter()
            .find(|w| w["kind"] == json!("quick"))
            .unwrap();
        assert_ne!(main_window["active_workspace"], quick["active_workspace"]);
        assert!(quick["active_surface"].is_string());
    }

    #[test]
    fn given_window_create_with_the_quick_kind_then_it_is_refused() {
        let mut st = AppState::default();
        // Only `window.quick` can make one: it spawns the workspace a plain
        // `window.create` would leave empty, and one dropdown is all a hotkey
        // can reveal.
        let r = dispatch(
            &mut st,
            &NullOps,
            &req("window.create", json!({"kind": "quick"})),
        );
        assert!(!r.ok, "window.create accepted the quick kind");
        let plain = call(&mut st, "window.create", json!({"name": "plain"}));
        assert_eq!(plain["window"]["kind"], json!("main"));
    }

    #[test]
    fn given_a_configured_profile_then_launch_open_starts_a_tab_with_its_fields() {
        use crate::launch::{Launch, Program};
        let mut st = AppState::default();
        st.launches.profiles.push(Launch {
            name: "build".into(),
            command: Some(Program::One("/bin/sh".into())),
            args: vec!["-c".into(), "true".into()],
            env: Default::default(),
            cwd: Some("/tmp/berth-launch-test".into()),
            shell: None,
            label: Some("Build".into()),
        });
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        let opened = call(&mut st, "launch.open", json!({"name": "build"}));
        let surface_id = opened["surface_id"].as_str().unwrap();
        let surface = st.surface(surface_id).expect("the launched surface");
        assert_eq!(surface.argv, vec!["/bin/sh", "-c", "true"]);
        assert_eq!(surface.user_title.as_deref(), Some("Build"));
        assert_eq!(surface.cwd, "/tmp/berth-launch-test");
    }

    #[test]
    fn given_opened_profiles_then_launch_list_puts_the_most_recent_first() {
        use crate::launch::{Launch, Program};
        let profile = |name: &str| Launch {
            name: name.into(),
            command: Some(Program::One("/bin/sh".into())),
            args: Vec::new(),
            env: Default::default(),
            cwd: None,
            shell: None,
            label: None,
        };
        let mut st = AppState::default();
        st.launches.profiles = vec![profile("a"), profile("b"), profile("c")];
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        call(&mut st, "launch.open", json!({"name": "c"}));
        call(&mut st, "launch.open", json!({"name": "a"}));
        let listed = call(&mut st, "launch.list", json!({}));
        let names: Vec<&str> = listed["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|launch| launch["name"].as_str())
            .collect();
        // Newest pick first, then the configured order for the ones never opened.
        assert_eq!(names, vec!["a", "c", "b"]);
    }

    #[test]
    fn given_opened_commands_then_launch_list_ranks_them_too() {
        use crate::launch::{Launch, Program};
        let command = |name: &str| Launch {
            name: name.into(),
            command: Some(Program::One("/bin/true".into())),
            args: Vec::new(),
            env: Default::default(),
            cwd: None,
            shell: None,
            label: None,
        };
        let mut st = AppState::default();
        st.launches.commands = vec![command("one"), command("two"), command("three")];
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        call(&mut st, "launch.open", json!({"name": "three"}));
        let listed = call(&mut st, "launch.list", json!({}));
        let names: Vec<&str> = listed["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|launch| launch["name"].as_str())
            .collect();
        assert_eq!(names, vec!["three", "one", "two"]);
    }

    #[test]
    fn given_a_failed_launch_then_nothing_is_recorded_as_recent() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        let r = dispatch(
            &mut st,
            &NullOps,
            &req("launch.open", json!({"name": "nope"})),
        );
        assert!(!r.ok);
        assert_eq!(st.recent_launches.names(), &[] as &[String]);
    }

    #[test]
    fn given_an_unknown_launch_then_opening_it_is_a_not_found() {
        let mut st = AppState::default();
        let r = dispatch(
            &mut st,
            &NullOps,
            &req("launch.open", json!({"name": "nope"})),
        );
        assert!(!r.ok);
    }

    #[test]
    fn given_a_split_workspace_then_the_layout_round_trips_its_shape() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        let surface = first_surface(&mut st);
        call(
            &mut st,
            "surface.split",
            json!({"surface_id": surface, "direction": "down"}),
        );
        let before = st.workspaces[0].root.leaves().len();
        assert_eq!(before, 2);

        call(&mut st, "layout.save", json!({"name": "two-up"}));
        assert_eq!(
            call(&mut st, "layout.list", json!({}))["layouts"],
            json!(["two-up"])
        );

        let opened = call(&mut st, "layout.open", json!({"name": "two-up"}));
        let workspace_id = opened["workspace_id"].as_str().unwrap();
        let ws = st.workspace(workspace_id).expect("the opened workspace");
        assert_eq!(ws.root.leaves().len(), 2, "the split did not survive");
        // Fresh pane ids: a layout must not reuse the pane it was saved from.
        let saved: Vec<&str> = st.workspaces[0].root.leaves();
        let opened_leaves: Vec<&str> = ws.root.leaves();
        assert!(opened_leaves.iter().all(|id| !saved.contains(id)));
    }

    #[test]
    fn given_a_pane_with_multiple_tabs_then_the_layout_saves_and_reopens_all_of_them() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        let first = first_surface(&mut st);
        let pane = pane_of(&st, &first);
        let second = call(&mut st, "surface.create", json!({"pane_id": pane}))["surface_id"]
            .as_str()
            .unwrap()
            .to_string();
        let third = call(&mut st, "surface.create", json!({"pane_id": pane}))["surface_id"]
            .as_str()
            .unwrap()
            .to_string();
        assert_ne!(second, third);
        let pane_before = &st.panes[&pane];
        assert_eq!(pane_before.surfaces.len(), 3);
        let active_before = pane_before.active;

        call(&mut st, "layout.save", json!({"name": "tabs"}));
        let opened = call(&mut st, "layout.open", json!({"name": "tabs"}));
        let workspace_id = opened["workspace_id"].as_str().unwrap();
        let ws = st.workspace(workspace_id).expect("opened workspace");
        let leaf = ws.root.leaves()[0].to_string();
        let pane_after = &st.panes[&leaf];
        assert_eq!(
            pane_after.surfaces.len(),
            3,
            "only the active tab came back"
        );
        assert_eq!(pane_after.active, active_before, "active tab index changed");
        assert_eq!(
            ws.active_surface.as_deref(),
            Some(pane_after.surfaces[pane_after.active].as_str()),
            "the workspace selected the first tab instead of the saved active tab"
        );
    }

    #[test]
    fn given_a_split_layout_then_each_pane_keeps_its_own_cwd_in_tree_order() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        let surface = first_surface(&mut st);
        call(
            &mut st,
            "surface.split",
            json!({"surface_id": surface, "direction": "down", "cwd": "/tmp/second"}),
        );
        call(&mut st, "layout.save", json!({"name": "cwds"}));

        let opened = call(&mut st, "layout.open", json!({"name": "cwds"}));
        let workspace_id = opened["workspace_id"].as_str().unwrap();
        let ws = st.workspace(workspace_id).unwrap();
        // Leaf order is what makes `open_layout` correct: a breadth-first walk
        // would still produce the right count but the wrong cwds.
        let cwds: Vec<&str> = ws
            .root
            .leaves()
            .iter()
            .map(|pane| {
                st.panes[*pane]
                    .active_surface()
                    .and_then(|id| st.surface(id))
                    .map(|s| s.cwd.as_str())
                    .unwrap_or("")
            })
            .collect();
        // The exact order depends on which side the split inserted on; what
        // matters is that each saved cwd landed in its own pane, in the order
        // the saved tree lists them.
        assert_eq!(cwds.len(), 2);
        assert!(
            cwds.contains(&"/tmp/second"),
            "the split pane lost its cwd: {cwds:?}"
        );
        let saved: Vec<&str> = {
            let saved_layout = st.layouts.get("cwds").unwrap();
            saved_layout
                .root
                .leaves()
                .iter()
                .map(|pane| {
                    saved_layout
                        .cwd
                        .get(*pane)
                        .map(String::as_str)
                        .unwrap_or("")
                })
                .collect()
        };
        assert_eq!(cwds, saved, "leaf order or cwd mapping broke");
    }

    #[test]
    fn given_a_saved_pane_env_then_opening_the_layout_keeps_it() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        // A pane that carries an environment, the way a launch profile does.
        call(&mut st, "surface.create", json!({"env": [["BER", "1"]]}));
        call(&mut st, "layout.save", json!({"name": "env"}));
        let saved = st.layouts.get("env").unwrap();
        assert!(
            saved
                .env
                .values()
                .any(|pairs| pairs.iter().any(|(k, v)| k == "BER" && v == "1")),
            "the layout dropped a pane's env: {:?}",
            saved.env
        );

        let opened = call(&mut st, "layout.open", json!({"name": "env"}));
        let workspace_id = opened["workspace_id"].as_str().unwrap();
        let ws = st.workspace(workspace_id).unwrap();
        let restored = ws.root.leaves().iter().any(|pane| {
            st.panes[*pane]
                .active_surface()
                .and_then(|id| st.surface(id))
                .is_some_and(|s| s.env.iter().any(|(k, v)| k == "BER" && v == "1"))
        });
        assert!(restored, "the opened layout lost its pane env");
    }

    #[test]
    fn given_a_saved_layout_with_unnormalised_weights_then_opening_normalises_them() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        let surface = first_surface(&mut st);
        call(
            &mut st,
            "surface.split",
            json!({"surface_id": surface, "direction": "right"}),
        );
        call(&mut st, "layout.save", json!({"name": "weights"}));
        // A hand-edited layout: weights that do not sum to one.
        let layout = st.layouts.get_mut("weights").unwrap();
        if let crate::model::PaneNode::Split { weights, .. } = &mut layout.root {
            *weights = vec![3.0, 3.0];
        }
        let opened = call(&mut st, "layout.open", json!({"name": "weights"}));
        let workspace_id = opened["workspace_id"].as_str().unwrap();
        let ws = st.workspace(workspace_id).unwrap();
        if let crate::model::PaneNode::Split { weights, .. } = &ws.root {
            let sum: f32 = weights.iter().sum();
            assert!(
                (sum - 1.0).abs() < 1e-5,
                "open left weights summing to {sum}"
            );
        } else {
            panic!("the saved split did not survive");
        }
    }

    #[test]
    fn given_a_layout_whose_pane_cannot_spawn_then_nothing_is_left_behind() {
        struct FailingOps;
        impl crate::SurfaceOps for FailingOps {
            fn spawn(&self, _: crate::SpawnRequest) -> Result<crate::Spawned, CoreError> {
                Err(CoreError::internal("boom"))
            }
            fn send_text(&self, _: &str, _: &str) -> Result<(), CoreError> {
                Ok(())
            }
            fn send_key(&self, _: &str, _: &str, _: &[String]) -> Result<(), CoreError> {
                Ok(())
            }
            fn read_text(
                &self,
                _: &str,
                _: crate::ReadScope,
                _: usize,
            ) -> Result<crate::Readback, CoreError> {
                Ok(crate::Readback::default())
            }
            fn close(&self, _: &str) -> Result<(), CoreError> {
                Ok(())
            }
            fn focus(&self, _: &str) -> Result<(), CoreError> {
                Ok(())
            }
            fn resize(&self, _: &str, _: u16, _: u16) -> Result<(), CoreError> {
                Ok(())
            }
            fn pid_info(&self, _: &str) -> Result<crate::PidInfo, CoreError> {
                Ok(crate::PidInfo::default())
            }
            fn notify_os(&self, _: &crate::Notification) -> Result<(), CoreError> {
                Ok(())
            }
        }

        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        let surface = first_surface(&mut st);
        call(
            &mut st,
            "surface.split",
            json!({"surface_id": surface, "direction": "down"}),
        );
        call(&mut st, "layout.save", json!({"name": "doomed"}));
        let layout = st.layouts.get("doomed").cloned().unwrap();

        let before = (st.panes.len(), st.surfaces.len(), st.workspaces.len());
        assert!(st.open_layout(&layout, &FailingOps).is_err());
        // A half-open layout would strand panes and PTYs outside any tree.
        assert_eq!(
            (st.panes.len(), st.surfaces.len(), st.workspaces.len()),
            before
        );
    }

    #[test]
    fn given_launch_args_without_a_command_then_validation_reports_it() {
        use crate::launch::{Launch, Launches};
        let set = Launches {
            profiles: vec![Launch {
                name: "broken".into(),
                command: None,
                args: vec!["--login".into()],
                env: Default::default(),
                cwd: None,
                shell: None,
                label: None,
            }],
            commands: Vec::new(),
        };
        assert!(set.validate().is_err());
    }

    #[test]
    fn given_a_remembered_screen_then_a_restart_does_not_replay_it() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        let surface_id = first_surface(&mut st);
        crate::store::remember_screen(&mut st, &surface_id, "stale screen")
            .expect("a known surface");

        // A restart is a clean slate: it must not flash the previous screen.
        st.surface_mut(&surface_id).unwrap().restore_text = None;
        call(
            &mut st,
            "surface.restart",
            json!({"surface_id": surface_id}),
        );
        assert!(
            st.surface(&surface_id).unwrap().restore_text.is_none(),
            "a restart kept the old screen"
        );
    }

    #[test]
    fn given_an_unknown_surface_then_remembering_a_screen_is_not_found() {
        let mut st = AppState::default();
        let r = dispatch(
            &mut st,
            &NullOps,
            &req(
                "surface.remember_screen",
                json!({"surface_id": "srf_nope", "text": "x"}),
            ),
        );
        assert!(!r.ok);
    }

    #[test]
    fn given_a_layout_save_without_a_name_then_it_is_refused() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({"name": "shell"}));
        let r = dispatch(
            &mut st,
            &NullOps,
            &req("layout.save", json!({"name": "  "})),
        );
        assert!(!r.ok);
    }

    #[test]
    fn windows_scope_workspaces_and_selection() {
        let mut st = AppState::default();
        let w1 = call(&mut st, "window.create", json!({"name": "one"}));
        let w1id = w1["window"]["id"].as_str().unwrap().to_string();
        let ws1 = call(&mut st, "workspace.create", json!({"name": "a"}))["workspace"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let w2 = call(&mut st, "window.create", json!({"name": "two"}));
        let w2id = w2["window"]["id"].as_str().unwrap().to_string();
        let ws2 = call(&mut st, "workspace.create", json!({"name": "b"}))["workspace"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let listed = call(&mut st, "window.list", json!({}));
        assert_eq!(listed["windows"].as_array().unwrap().len(), 2);
        assert_eq!(listed["selected_window"], json!(w2id));

        let workspaces = call(&mut st, "workspace.list", json!({}));
        let find = |id: &str| {
            workspaces["workspaces"]
                .as_array()
                .unwrap()
                .iter()
                .find(|w| w["id"] == id)
                .cloned()
                .unwrap()
        };
        assert_eq!(find(&ws1)["window_id"], json!(w1id));
        assert_eq!(find(&ws2)["window_id"], json!(w2id));

        call(&mut st, "window.select", json!({"window_id": w1id}));
        let after = call(&mut st, "window.list", json!({}));
        assert_eq!(after["selected_window"], json!(w1id));
        assert_eq!(after["selected_workspace"], json!(ws1));

        call(&mut st, "window.close", json!({"window_id": w2id}));
        let listed = call(&mut st, "window.list", json!({}));
        assert_eq!(listed["windows"].as_array().unwrap().len(), 1);
        let workspaces = call(&mut st, "workspace.list", json!({}));
        assert_eq!(workspaces["workspaces"].as_array().unwrap().len(), 1);

        let refused = dispatch(
            &mut st,
            &NullOps,
            &req("window.close", json!({"window_id": w1id})),
        );
        assert!(!refused.ok, "the last window must not close");
    }

    #[test]
    fn pane_zoom_swap_and_move_keep_the_tree_valid() {
        let mut st = AppState::default();
        let wsid = call(&mut st, "workspace.create", json!({"name": "main"}))["workspace"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let sid = first_surface(&mut st);
        let p1 = pane_of(&st, &sid);
        let split = call(
            &mut st,
            "surface.split",
            json!({"surface_id": sid, "direction": "right"}),
        );
        let p2 = split["pane_id"].as_str().unwrap().to_string();

        let zoomed = call(&mut st, "pane.zoom", json!({"pane_id": p1}));
        assert_eq!(zoomed["zoomed_pane"], json!(p1));
        let restored = call(
            &mut st,
            "pane.zoom",
            json!({"pane_id": p1, "zoomed": false}),
        );
        assert!(restored["zoomed_pane"].is_null());

        call(
            &mut st,
            "pane.swap",
            json!({"pane_id": p1, "target_pane_id": p2}),
        );
        assert!(st.panes.contains_key(&p1) && st.panes.contains_key(&p2));

        call(
            &mut st,
            "pane.move",
            json!({"pane_id": p1, "target_pane_id": p2}),
        );
        let workspace = st.workspace(&wsid).unwrap();
        assert_eq!(workspace.root.leaves().len(), 2);
    }

    #[test]
    fn surface_move_duplicate_and_restart_keep_identity() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({"name": "main"}));
        let sid = first_surface(&mut st);
        let split = call(
            &mut st,
            "surface.split",
            json!({"surface_id": sid, "direction": "right"}),
        );
        let p2 = split["pane_id"].as_str().unwrap().to_string();

        let duplicate = call(&mut st, "surface.duplicate", json!({"surface_id": sid}));
        let dup_id = duplicate["surface_id"].as_str().unwrap().to_string();
        assert_ne!(dup_id, sid);

        call(
            &mut st,
            "surface.move",
            json!({"surface_id": dup_id, "pane_id": p2}),
        );
        assert_eq!(st.surface(&dup_id).unwrap().pane_id, p2);

        let restarted = call(&mut st, "surface.restart", json!({"surface_id": sid}));
        assert_eq!(restarted["surface_id"], json!(sid));

        let w2 = call(&mut st, "window.create", json!({"name": "other"}));
        let w2id = w2["window"]["id"].as_str().unwrap().to_string();
        call(
            &mut st,
            "surface.move",
            json!({"surface_id": dup_id, "window_id": w2id}),
        );
        let moved = st.surface(&dup_id).unwrap();
        let workspace = st.workspace(&moved.workspace_id).unwrap();
        assert_eq!(workspace.window_id.as_deref(), Some(w2id.as_str()));
    }

    #[test]
    fn surface_update_reports_osc_state_and_events() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({"name":"main"}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        st.drain_events();

        let v = call(
            &mut st,
            "surface.update",
            json!({
                "surface_id": sid,
                "title": "vim README.md",
                "cwd": "/tmp/project",
                "progress": 0.42,
                "bell": true,
            }),
        );
        assert_eq!(v["surface"]["title"], "vim README.md");
        assert_eq!(v["surface"]["cwd"], "/tmp/project");
        assert_eq!(v["surface"]["bell_count"], 1);

        let events: Vec<String> = st.drain_events().into_iter().map(|e| e.event).collect();
        assert!(events.contains(&names::SURFACE_TITLE_CHANGED.to_string()));
        assert!(events.contains(&names::SURFACE_PWD_CHANGED.to_string()));
        assert!(events.contains(&names::SURFACE_PROGRESS.to_string()));
        assert!(events.contains(&names::SURFACE_BELL.to_string()));

        // Clearing is explicit so 0% is not confused with "no progress".
        call(
            &mut st,
            "surface.update",
            json!({"surface_id": sid, "clear_progress": true}),
        );
        assert!(call(&mut st, "surface.list", json!({}))["surfaces"][0]["progress"].is_null());
    }

    #[test]
    fn workspace_layout_describes_tree_and_surfaces() {
        let mut st = AppState::default();
        let ws = call(&mut st, "workspace.create", json!({"name":"main"}));
        let wsid = ws["workspace"]["id"].as_str().unwrap().to_string();
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            &mut st,
            "surface.split",
            json!({"surface_id": sid, "direction": "right"}),
        );

        let layout = call(&mut st, "workspace.layout", json!({"workspace_id": wsid}));
        assert_eq!(layout["workspace"]["root"]["type"], "split");
        assert_eq!(layout["panes"].as_array().unwrap().len(), 2);
        for pane in layout["panes"].as_array().unwrap() {
            let active = pane["active_surface"].as_str().expect("active_surface id");
            let surfaces = pane["surfaces"].as_array().unwrap();
            assert!(surfaces.iter().any(|s| s.as_str() == Some(active)));
        }
        assert_eq!(layout["surfaces"].as_array().unwrap().len(), 2);
        assert!(layout["workspace"]["active_surface"].is_string());
    }

    #[test]
    fn tabs_activate_cycle_and_keep_workspace_pointer_in_sync() {
        let mut st = AppState::default();
        let ws = call(&mut st, "workspace.create", json!({"name":"main"}));
        let wsid = ws["workspace"]["id"].as_str().unwrap().to_string();
        let layout = call(&mut st, "workspace.layout", json!({"workspace_id": wsid}));
        let pane_id = layout["panes"][0]["id"].as_str().unwrap().to_string();
        let first = layout["panes"][0]["active_surface"]
            .as_str()
            .unwrap()
            .to_string();
        let second = call(
            &mut st,
            "surface.create",
            json!({"pane_id": pane_id, "focus": true}),
        )["surface_id"]
            .as_str()
            .unwrap()
            .to_string();
        st.drain_events();

        // Cycling from the newest tab wraps back to the first.
        let cycled = call(
            &mut st,
            "surface.cycle",
            json!({"surface_id": second, "direction": "next"}),
        );
        assert_eq!(cycled["surface_id"], first);
        let list = call(&mut st, "workspace.list", json!({}));
        assert_eq!(list["selected_surface"], first);
        assert_eq!(list["workspaces"][0]["active_surface"], first);
        let events: Vec<String> = st.drain_events().into_iter().map(|e| e.event).collect();
        assert!(events.contains(&names::PANE_FOCUS_CHANGED.to_string()));
        assert!(events.contains(&names::WORKSPACE_CHANGED.to_string()));

        // Closing the visible tab promotes the surviving one.
        call(&mut st, "surface.close", json!({"surface_id": first}));
        let list = call(&mut st, "workspace.list", json!({}));
        assert_eq!(list["workspaces"][0]["active_surface"], second);
        assert_eq!(list["selected_surface"], second);
        let layout = call(&mut st, "workspace.layout", json!({"workspace_id": wsid}));
        assert_eq!(layout["panes"].as_array().unwrap().len(), 1);
        assert_eq!(layout["panes"][0]["surfaces"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn bells_in_background_workspaces_increment_unread() {
        let mut st = AppState::default();
        let first = call(&mut st, "workspace.create", json!({"name":"one"}));
        let first_ws = first["workspace"]["id"].as_str().unwrap().to_string();
        let first_sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let second = call(&mut st, "workspace.create", json!({"name":"two"}));
        assert_eq!(
            second["workspace"]["id"],
            call(&mut st, "workspace.list", json!({}))["selected_workspace"]
        );

        call(
            &mut st,
            "surface.update",
            json!({"surface_id": first_sid, "bell": true}),
        );
        let list = call(&mut st, "workspace.list", json!({}));
        let one = list["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["id"] == first_ws)
            .unwrap();
        assert_eq!(one["unread"], 1);

        // Selecting the workspace clears the dot.
        call(
            &mut st,
            "workspace.select",
            json!({"workspace_id": first_ws}),
        );
        let list = call(&mut st, "workspace.list", json!({}));
        assert_eq!(list["workspaces"][0]["unread"], 0);
    }

    #[test]
    fn groups_can_be_created_and_deleted() {
        let mut st = AppState::default();
        let ws = call(&mut st, "workspace.create", json!({"name":"main"}));
        let wsid = ws["workspace"]["id"].as_str().unwrap().to_string();
        let group = call(
            &mut st,
            "group.create",
            json!({"name":"work", "color":"blue"}),
        );
        let gid = group["group"]["id"].as_str().unwrap().to_string();
        call(
            &mut st,
            "workspace.update",
            json!({"workspace_id": wsid, "group_id": gid}),
        );
        call(
            &mut st,
            "group.update",
            json!({"group_id": gid, "name":"client", "collapsed":true}),
        );
        let list = call(&mut st, "workspace.list", json!({}));
        assert_eq!(list["groups"][0]["name"], "client");
        assert_eq!(list["groups"][0]["collapsed"], true);
        assert_eq!(list["workspaces"][0]["group_id"], gid);

        call(&mut st, "group.delete", json!({"group_id": gid}));
        let list = call(&mut st, "workspace.list", json!({}));
        assert!(list["groups"].as_array().unwrap().is_empty());
        assert!(list["workspaces"][0]["group_id"].is_null());
    }

    #[test]
    fn workspace_create_returns_default_pane_and_surface() {
        let mut st = AppState::default();
        let v = call(
            &mut st,
            "workspace.create",
            json!({"name":"eng","cwd":"/tmp"}),
        );
        let ws = &v["workspace"];
        assert_eq!(ws["name"], "eng");
        assert_eq!(ws["root"]["type"], "leaf");
        let surfaces = call(&mut st, "surface.list", json!({}));
        assert_eq!(surfaces["surfaces"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn split_creates_nested_tree_and_events() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let split = call(
            &mut st,
            "surface.split",
            json!({"surface_id": sid, "direction":"right"}),
        );
        assert!(split["surface_id"].is_string());
        let events = st.drain_events();
        assert!(events.iter().any(|e| e.event == names::SURFACE_CREATED));
        assert!(events.windows(2).all(|w| w[1].seq == w[0].seq + 1));
    }

    #[test]
    fn closing_last_surface_closes_workspace() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(&mut st, "surface.close", json!({"surface_id": sid}));
        assert!(st.workspaces.is_empty());
    }

    #[test]
    fn agent_lifecycle_and_illegal_transition() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let agent = call(
            &mut st,
            "agent.register",
            json!({"surface_id": sid, "provider":"claude-code", "name":"fix-auth"}),
        )["agent"]
            .clone();
        let aid = agent["id"].as_str().unwrap().to_string();

        call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state":"thinking"}),
        );
        call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state":"tool", "detail":"pnpm test"}),
        );
        let v = call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state":"waiting_input"}),
        );
        assert_eq!(v["agent"]["attention"], "needs_input");

        // blocked -> tool is not a legal transition
        call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state":"blocked"}),
        );
        let r = dispatch(
            &mut st,
            &NullOps,
            &req("agent.update", json!({"agent_id": aid, "state":"tool"})),
        );
        assert!(!r.ok);
        assert_eq!(r.error.unwrap().code, ErrorCode::InvalidState);
    }

    #[test]
    fn agent_inbox_returns_newest_first_and_filters_by_agent() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let aid = call(
            &mut st,
            "agent.register",
            json!({"surface_id": sid, "provider": "claude-code"}),
        )["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state": "thinking"}),
        );
        call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state": "tool", "detail": "pnpm test"}),
        );

        let recent = call(&mut st, "agent.inbox", json!({"limit": 2}));
        let events = recent["events"].as_array().unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["kind"], "state");
        assert_eq!(events[0]["to"], "tool");
        assert_eq!(events[0]["detail"], "pnpm test");
        assert_eq!(events[1]["to"], "thinking");

        let filtered = call(&mut st, "agent.inbox", json!({"agent_id": aid}));
        assert_eq!(filtered["events"].as_array().unwrap().len(), 3);
        assert_eq!(
            filtered["events"][2]["kind"], "created",
            "the oldest entry is the registration"
        );

        let none = call(&mut st, "agent.inbox", json!({"agent_id": "agt_missing"}));
        assert!(none["events"].as_array().unwrap().is_empty());
    }

    #[test]
    fn agent_inbox_defaults_to_200_and_clamps_to_the_stored_cap() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let aid = call(
            &mut st,
            "agent.register",
            json!({"surface_id": sid, "provider": "claude-code"}),
        )["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        for tokens in 0..1005 {
            call(
                &mut st,
                "agent.usage",
                json!({"agent_id": aid, "tokens_in": tokens}),
            );
        }

        let default = call(&mut st, "agent.inbox", json!({}));
        assert_eq!(default["events"].as_array().unwrap().len(), 200);
        let clamped = call(&mut st, "agent.inbox", json!({"limit": 5000}));
        assert_eq!(
            clamped["events"].as_array().unwrap().len(),
            crate::state::INBOX_LIMIT
        );
    }

    #[test]
    fn agent_update_records_a_session_ref_for_resume() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let aid = call(
            &mut st,
            "agent.register",
            json!({
                "surface_id": sid,
                "provider": "claude-code",
                "resume": {"argv":["/bin/claude"], "cwd":"/tmp", "session_ref": null}
            }),
        )["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();

        let updated = call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state":"thinking", "session_ref":"sess-123"}),
        );
        assert_eq!(updated["agent"]["resume"]["session_ref"], "sess-123");
        assert_eq!(updated["agent"]["resume"]["argv"][0], "/bin/claude");
    }

    #[test]
    fn a_detected_agent_gets_a_resume_payload_from_its_first_session_ref() {
        let mut st = AppState::default();
        call(
            &mut st,
            "workspace.create",
            json!({"name":"main","cwd":"/work/project"}),
        );
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        // Passive detection registers the provider without a launch payload.
        let aid = call(
            &mut st,
            "agent.register",
            json!({"surface_id": sid, "provider": "claude-code"}),
        )["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(call(&mut st, "agent.get", json!({"agent_id": aid}))["agent"]["resume"].is_null());

        let updated = call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "session_ref": "sess-9"}),
        );
        assert_eq!(updated["agent"]["resume"]["session_ref"], "sess-9");
        assert_eq!(updated["agent"]["resume"]["cwd"], "/work/project");
        assert_eq!(updated["agent"]["resume"]["argv"], json!([]));
    }

    #[test]
    fn given_a_user_title_when_an_osc_title_arrives_then_the_user_title_wins() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            &mut st,
            "surface.rename",
            json!({"surface_id": sid, "title": "build"}),
        );
        call(
            &mut st,
            "surface.update",
            json!({"surface_id": sid, "title": "vim README.md"}),
        );
        let surface = call(&mut st, "surface.list", json!({}))["surfaces"][0].clone();
        assert_eq!(surface["title"], "vim README.md");
        assert_eq!(surface["user_title"], "build");

        call(
            &mut st,
            "surface.rename",
            json!({"surface_id": sid, "title": "  "}),
        );
        let surface = call(&mut st, "surface.list", json!({}))["surfaces"][0].clone();
        assert!(surface["user_title"].is_null());
    }

    #[test]
    fn given_three_tabs_when_one_moves_then_the_pane_order_and_active_tab_follow() {
        let mut st = AppState::default();
        let ws = call(&mut st, "workspace.create", json!({}));
        let wsid = ws["workspace"]["id"].as_str().unwrap().to_string();
        let first = call(&mut st, "surface.list", json!({}))["surfaces"][0].clone();
        let pane = first["pane_id"].as_str().unwrap().to_string();
        let first = first["id"].as_str().unwrap().to_string();
        let second = call(
            &mut st,
            "surface.create",
            json!({"pane_id": pane, "focus": true}),
        )["surface_id"]
            .as_str()
            .unwrap()
            .to_string();
        let third = call(
            &mut st,
            "surface.create",
            json!({"pane_id": pane, "focus": true}),
        )["surface_id"]
            .as_str()
            .unwrap()
            .to_string();
        // second was active before third was created; move the first tab last.
        call(&mut st, "surface.activate", json!({"surface_id": second}));
        call(
            &mut st,
            "surface.move",
            json!({"surface_id": first, "index": 2}),
        );
        let layout = call(&mut st, "workspace.layout", json!({"workspace_id": wsid}));
        let surfaces: Vec<&str> = layout["panes"][0]["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap())
            .collect();
        assert_eq!(
            surfaces,
            vec![second.as_str(), third.as_str(), first.as_str()]
        );
        assert_eq!(
            layout["panes"][0]["active_surface"].as_str(),
            Some(second.as_str())
        );
    }

    #[test]
    fn given_usage_when_reported_then_the_agent_carries_it() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let aid = call(&mut st, "agent.register", json!({"surface_id": sid}))["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let updated = call(
            &mut st,
            "agent.usage",
            json!({"agent_id": aid, "tokens_in": 1200, "tokens_out": 300, "cost_usd": 0.42}),
        );
        assert_eq!(updated["agent"]["tokens_in"], 1200);
        assert_eq!(updated["agent"]["tokens_out"], 300);
        assert_eq!(updated["agent"]["cost_usd"], 0.42);
    }

    #[test]
    fn given_two_agents_in_a_workspace_then_the_summary_adds_their_usage() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let surfaces = call(&mut st, "surface.list", json!({}))["surfaces"]
            .as_array()
            .cloned()
            .unwrap();
        let sid = surfaces[0]["id"].as_str().unwrap().to_string();
        let first = call(&mut st, "agent.register", json!({"surface_id": sid}))["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        // A second surface in the same workspace.
        let second_surface = call(
            &mut st,
            "surface.split",
            json!({"surface_id": sid, "direction": "right"}),
        )["surface_id"]
            .as_str()
            .unwrap()
            .to_string();
        let second = call(
            &mut st,
            "agent.register",
            json!({"surface_id": second_surface}),
        )["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            &mut st,
            "agent.usage",
            json!({"agent_id": first, "tokens_in": 1000, "tokens_out": 200, "cost_usd": 0.25}),
        );
        call(
            &mut st,
            "agent.usage",
            json!({"agent_id": second, "tokens_in": 500, "tokens_out": 100, "cost_usd": 0.05}),
        );
        let workspace_id = call(&mut st, "workspace.list", json!({}))["selected_workspace"]
            .as_str()
            .unwrap()
            .to_string();
        let summary = call(
            &mut st,
            "agent.usage_summary",
            json!({"workspace_id": workspace_id}),
        )["usage"]
            .clone();
        assert_eq!(summary["tokens_in"], 1500);
        assert_eq!(summary["tokens_out"], 300);
        assert_eq!(summary["agents"], 2);
        assert_eq!(summary["reporting"], 2);
        assert!((summary["cost_usd"].as_f64().unwrap() - 0.30).abs() < 1e-9);
    }

    #[test]
    fn given_no_agents_then_the_summary_is_zero_and_a_readout() {
        let mut st = AppState::default();
        let summary = call(&mut st, "agent.usage_summary", json!({}))["usage"].clone();
        assert_eq!(summary["agents"], 0);
        assert_eq!(summary["reporting"], 0);
        assert_eq!(summary["tokens_in"], 0);
    }

    #[test]
    fn attention_creates_exactly_one_notification() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let aid = call(&mut st, "agent.register", json!({"surface_id": sid}))["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state":"waiting_input"}),
        );
        call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state":"thinking"}),
        );
        call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state":"waiting_input"}),
        );
        let v = call(&mut st, "notification.list", json!({"unread_only": true}));
        assert_eq!(v["notifications"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn process_exit_marks_agent_errored_immediately() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let aid = call(
            &mut st,
            "agent.register",
            json!({"surface_id": sid, "provider": "claude-code"}),
        )["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state":"thinking"}),
        );

        call(
            &mut st,
            "surface.update",
            json!({"surface_id": sid, "exited": true}),
        );

        let agent = call(&mut st, "agent.get", json!({"agent_id": aid}))["agent"].clone();
        assert_eq!(agent["state"], "errored");
        assert_eq!(agent["attention"], "error");
        assert_eq!(agent["detail"], "process exited");
        let unread = call(&mut st, "notification.list", json!({"unread_only": true}));
        assert_eq!(unread["notifications"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn acknowledging_attention_clears_it_and_its_notifications() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let aid = call(&mut st, "agent.register", json!({"surface_id": sid}))["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state":"waiting_input"}),
        );
        let before = call(&mut st, "agent.get", json!({"agent_id": aid}));
        assert_eq!(before["agent"]["attention"], "needs_input");

        let after = call(&mut st, "agent.ack", json!({"agent_id": aid}));
        assert_eq!(after["agent"]["attention"], "none");
        let unread = call(&mut st, "notification.list", json!({"unread_only": true}));
        assert!(unread["notifications"].as_array().unwrap().is_empty());
    }

    #[test]
    fn stale_agent_escalates_to_blocked() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let aid = call(&mut st, "agent.register", json!({"surface_id": sid}))["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            &mut st,
            "agent.update",
            json!({"agent_id": aid, "state":"thinking"}),
        );
        let now = crate::time::now_ms() + 200_000;
        let changed = st.sweep_stale(now, 180_000, &NullOps);
        assert_eq!(changed.len(), 1);
        assert_eq!(st.agent(&aid).unwrap().state, AgentState::Blocked);
    }

    #[test]
    fn unknown_method_is_reported_not_panicked() {
        let mut st = AppState::default();
        let r = dispatch(&mut st, &NullOps, &req("nope.nope", json!({})));
        assert!(!r.ok);
        assert_eq!(r.error.unwrap().code, ErrorCode::MethodNotFound);
    }

    #[test]
    fn bad_params_are_bad_request() {
        let mut st = AppState::default();
        let r = dispatch(
            &mut st,
            &NullOps,
            &req("workspace.get", json!({"workspace_id": 5})),
        );
        assert!(!r.ok);
        assert_eq!(r.error.unwrap().code, ErrorCode::BadRequest);
    }

    #[test]
    fn surface_ids_are_opaque_and_prefixed() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let v = call(&mut st, "surface.list", json!({}));
        let id = v["surfaces"][0]["id"].as_str().unwrap();
        assert!(id.starts_with("srf_"));
        assert!(crate::ids::looks_valid(id));
    }

    /// An unfocused spawn is a background tab: it must not move the tab the
    /// user is reading, in the pane or the workspace.
    fn active_tab(st: &mut AppState, workspace_id: &str) -> String {
        call(st, "workspace.list", json!({}))["workspaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["id"].as_str() == Some(workspace_id))
            .and_then(|w| w["active_surface"].as_str())
            .unwrap()
            .to_string()
    }

    #[test]
    fn given_an_unfocused_create_then_the_visible_tab_stays() {
        let mut st = AppState::default();
        let ws = call(&mut st, "workspace.create", json!({"name":"main"}));
        let wsid = ws["workspace"]["id"].as_str().unwrap().to_string();
        let first = first_surface(&mut st);
        let pane = pane_of(&st, &first);

        call(
            &mut st,
            "surface.create",
            json!({"pane_id": pane, "focus": false}),
        );

        assert_eq!(active_tab(&mut st, &wsid), first);
        let panes = call(&mut st, "pane.list", json!({}));
        let listed = panes["panes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"].as_str() == Some(pane.as_str()))
            .unwrap();
        assert_eq!(
            listed["surfaces"][listed["active"].as_u64().unwrap() as usize],
            json!(first)
        );
    }

    #[test]
    fn given_an_unfocused_split_then_the_visible_tab_stays() {
        let mut st = AppState::default();
        let ws = call(&mut st, "workspace.create", json!({"name":"main"}));
        let wsid = ws["workspace"]["id"].as_str().unwrap().to_string();
        let first = first_surface(&mut st);

        call(
            &mut st,
            "surface.split",
            json!({"surface_id": first, "direction": "right", "focus": false}),
        );

        assert_eq!(active_tab(&mut st, &wsid), first);
    }

    #[test]
    fn given_an_unfocused_duplicate_then_the_visible_tab_stays() {
        let mut st = AppState::default();
        let ws = call(&mut st, "workspace.create", json!({"name":"main"}));
        let wsid = ws["workspace"]["id"].as_str().unwrap().to_string();
        let first = first_surface(&mut st);

        // `surface.duplicate` defaults focus to false.
        call(&mut st, "surface.duplicate", json!({"surface_id": first}));

        assert_eq!(active_tab(&mut st, &wsid), first);
    }

    #[test]
    fn given_a_workspace_with_no_visible_tab_then_an_unfocused_spawn_fills_it() {
        // Nothing to preserve is not the same as "do not touch": a workspace
        // must not be left with no tab showing.
        let mut st = AppState::default();
        let ws = call(&mut st, "workspace.create", json!({"name":"main"}));
        let wsid = ws["workspace"]["id"].as_str().unwrap().to_string();
        let first = first_surface(&mut st);
        let pane = pane_of(&st, &first);
        if let Some(workspace) = st.workspace_mut(&wsid) {
            workspace.active_surface = None;
        }

        let created = call(
            &mut st,
            "surface.create",
            json!({"pane_id": pane, "focus": false}),
        );

        assert_eq!(
            active_tab(&mut st, &wsid),
            created["surface_id"].as_str().unwrap()
        );
    }

    #[test]
    fn given_a_focused_create_then_the_new_tab_is_visible() {
        let mut st = AppState::default();
        let ws = call(&mut st, "workspace.create", json!({"name":"main"}));
        let wsid = ws["workspace"]["id"].as_str().unwrap().to_string();
        let first = first_surface(&mut st);
        let pane = pane_of(&st, &first);

        let created = call(
            &mut st,
            "surface.create",
            json!({"pane_id": pane, "focus": true}),
        );
        let second = created["surface_id"].as_str().unwrap();

        assert_eq!(active_tab(&mut st, &wsid), second);
    }

    #[test]
    fn directional_splits_insert_on_the_requested_side() {
        let mut st = AppState::default();
        let ws = call(&mut st, "workspace.create", json!({"name":"main"}));
        let wsid = ws["workspace"]["id"].as_str().unwrap().to_string();
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();

        call(
            &mut st,
            "surface.split",
            json!({"surface_id": sid, "direction": "left", "focus": false}),
        );
        let layout = call(&mut st, "workspace.layout", json!({"workspace_id": wsid}));
        let children = layout["workspace"]["root"]["children"].as_array().unwrap();
        let first_pane = children[0]["pane_id"].as_str().unwrap();
        let surface_pane = call(&mut st, "surface.list", json!({}))["surfaces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"].as_str() == Some(sid.as_str()))
            .and_then(|s| s["pane_id"].as_str())
            .unwrap()
            .to_string();
        assert_ne!(first_pane, surface_pane, "left split must lead the tree");
    }

    #[test]
    fn pane_close_removes_every_tab_in_that_pane() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            &mut st,
            "surface.split",
            json!({"surface_id": sid, "direction": "right", "focus": false}),
        );
        let panes = call(&mut st, "pane.list", json!({}));
        let pane_id = panes["panes"][0]["id"].as_str().unwrap().to_string();
        call(&mut st, "pane.close", json!({"pane_id": pane_id}));
        let after = call(&mut st, "pane.list", json!({}));
        assert_eq!(after["panes"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn session_restore_accepts_a_dumped_snapshot() {
        let mut source = AppState::default();
        call(&mut source, "workspace.create", json!({"name":"saved"}));
        let snapshot = call(&mut source, "session.dump", json!({}))["session"].clone();

        let mut target = AppState::default();
        let restored = call(&mut target, "session.restore", json!({"session": snapshot}));
        assert_eq!(restored["restored"], 1);
        assert_eq!(
            call(&mut target, "workspace.list", json!({}))["workspaces"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    struct ClaudeOps;

    impl SurfaceOps for ClaudeOps {
        fn spawn(&self, req: crate::SpawnRequest) -> Result<crate::Spawned, CoreError> {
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
        fn pid_info(&self, _: &str) -> Result<crate::PidInfo, CoreError> {
            Ok(crate::PidInfo {
                pid: Some(4242),
                comm: Some("claude".into()),
                argv: vec!["claude".into()],
            })
        }
        fn notify_os(&self, n: &crate::Notification) -> Result<(), CoreError> {
            NullOps.notify_os(n)
        }
    }

    #[test]
    fn agent_register_accepts_an_explicit_id() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let v = call(
            &mut st,
            "agent.register",
            json!({"surface_id": sid, "agent_id": "agt_wrapper", "provider": "custom", "name": "wrapped"}),
        );
        assert_eq!(v["agent"]["id"], "agt_wrapper");
        assert_eq!(v["agent"]["state"], "idle");
    }

    #[test]
    fn agent_detect_is_passive_and_idempotent() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = call(&mut st, "surface.list", json!({}))["surfaces"][0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let ops = ClaudeOps;
        let first = dispatch(
            &mut st,
            &ops,
            &req("agent.detect", json!({"surface_id": sid})),
        );
        assert!(first.ok);
        let agent = first.result.unwrap()["agent"].clone();
        assert_eq!(agent["provider"], "claude-code");
        assert_eq!(agent["state"], "unknown");

        let again = dispatch(
            &mut st,
            &ops,
            &req("agent.detect", json!({"surface_id": sid})),
        );
        assert!(again.ok);
        assert!(again.result.unwrap()["agent"].is_null());
        assert_eq!(st.agents.len(), 1);
    }

    /// Records what a report types into the parent, and where.
    struct ReportOps {
        sent: std::sync::Mutex<Vec<(String, String)>>,
    }

    impl ReportOps {
        fn new() -> Self {
            Self {
                sent: std::sync::Mutex::new(Vec::new()),
            }
        }
        fn taken(&self) -> Vec<(String, String)> {
            self.sent.lock().unwrap().clone()
        }
    }

    impl SurfaceOps for ReportOps {
        fn spawn(&self, _req: SpawnRequest) -> Result<crate::Spawned, CoreError> {
            Ok(crate::Spawned {
                pid: 1,
                tty: String::new(),
                cols: 80,
                rows: 24,
            })
        }
        fn send_text(&self, surface_id: &str, text: &str) -> Result<(), CoreError> {
            self.sent
                .lock()
                .unwrap()
                .push((surface_id.to_string(), text.to_string()));
            Ok(())
        }
        fn send_key(&self, surface_id: &str, key: &str, _mods: &[String]) -> Result<(), CoreError> {
            self.sent
                .lock()
                .unwrap()
                .push((surface_id.to_string(), key.to_string()));
            Ok(())
        }
        fn read_text(
            &self,
            _surface_id: &str,
            _scope: ReadScope,
            _max_bytes: usize,
        ) -> Result<crate::Readback, CoreError> {
            Ok(crate::Readback::default())
        }
        fn close(&self, _surface_id: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn focus(&self, _surface_id: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn resize(&self, _: &str, _: u16, _: u16) -> Result<(), CoreError> {
            Ok(())
        }
        fn pid_info(&self, _surface_id: &str) -> Result<crate::PidInfo, CoreError> {
            Err(CoreError::not_found("no pid"))
        }
        fn notify_os(&self, _notification: &crate::Notification) -> Result<(), CoreError> {
            Ok(())
        }
    }

    fn two_agents(st: &mut AppState) -> (String, String, String, String) {
        call(st, "workspace.create", json!({}));
        let parent_surface = first_surface(st);
        let parent = call(
            st,
            "agent.register",
            json!({"surface_id": parent_surface, "name": "parent"}),
        )["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let child_surface = call(
            st,
            "surface.create",
            json!({"workspace_id": st.workspaces[0].id}),
        )["surface_id"]
            .as_str()
            .unwrap()
            .to_string();
        let child = call(
            st,
            "agent.register",
            json!({"surface_id": child_surface, "name": "child", "parent": parent}),
        )["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        (parent, parent_surface, child, child_surface)
    }

    #[test]
    fn given_a_parent_then_the_agent_records_it() {
        let mut st = AppState::default();
        let (parent, _, _, _) = two_agents(&mut st);
        let listed = call(&mut st, "agent.list", json!({"parent": parent}));
        let children = listed["agents"].as_array().unwrap();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0]["parent"], parent);
    }

    #[test]
    fn given_an_unknown_parent_then_registration_is_refused() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = first_surface(&mut st);
        let r = dispatch(
            &mut st,
            &NullOps,
            &req(
                "agent.register",
                json!({"surface_id": sid, "parent": "agt_missing"}),
            ),
        );
        assert!(!r.ok);
        assert_eq!(r.error.unwrap().code, ErrorCode::BadRequest);
    }

    #[test]
    fn given_a_child_then_a_report_is_typed_into_the_parent_pane() {
        let mut st = AppState::default();
        let (_, parent_surface, child, _) = two_agents(&mut st);
        let ops = ReportOps::new();
        let r = dispatch(
            &mut st,
            &ops,
            &req(
                "agent.report",
                json!({"agent_id": child, "message": "tests pass"}),
            ),
        );
        assert!(r.ok, "{:?}", r.error);
        let sent = ops.taken();
        assert_eq!(sent.len(), 2, "text then enter");
        assert_eq!(sent[0].0, parent_surface);
        assert_eq!(sent[0].1, "[child] tests pass");
        assert_eq!(sent[1].1, "enter");
    }

    #[test]
    fn given_an_agent_without_a_parent_then_reporting_is_a_bad_request() {
        let mut st = AppState::default();
        call(&mut st, "workspace.create", json!({}));
        let sid = first_surface(&mut st);
        let aid = call(&mut st, "agent.register", json!({"surface_id": sid}))["agent"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let r = dispatch(
            &mut st,
            &ReportOps::new(),
            &req("agent.report", json!({"agent_id": aid, "message": "hi"})),
        );
        assert!(!r.ok);
        assert_eq!(r.error.unwrap().code, ErrorCode::BadRequest);
    }

    #[test]
    fn a_report_collapses_newlines_so_it_cannot_submit_a_draft() {
        let mut st = AppState::default();
        let (_, _, child, _) = two_agents(&mut st);
        let ops = ReportOps::new();
        dispatch(
            &mut st,
            &ops,
            &req(
                "agent.report",
                json!({"agent_id": child, "message": "line one\nline two"}),
            ),
        );
        let sent = ops.taken();
        assert_eq!(sent[0].1, "[child] line one line two");
    }
}
