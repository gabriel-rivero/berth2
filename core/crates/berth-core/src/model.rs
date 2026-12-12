//! Persisted entities and the split tree.
//!
//! The split tree is a first-class value, not a view artifact: it is what gets
//! persisted, restored, and addressed by the protocol.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::agent::{AgentState, Attention};
use crate::ids;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub unread: u32,
    pub created_ms: u64,
    pub root: PaneNode,
    #[serde(default)]
    pub active_surface: Option<String>,
    #[serde(default)]
    pub window_id: Option<String>,
    /// A pane maximised over this workspace's tree. `None` is the normal layout.
    #[serde(default)]
    pub zoomed_pane: Option<String>,
}

/// One native window. Workspaces are grouped by `window_id`; selection is
/// per-window so each shell can render an independent sidebar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Window {
    pub id: String,
    pub name: String,
    pub created_ms: u64,
    #[serde(default)]
    pub bounds: Option<WindowBounds>,
    #[serde(default)]
    pub monitor: Option<String>,
    #[serde(default)]
    pub sidebar_width: Option<f64>,
    #[serde(default)]
    pub active_workspace: Option<String>,
    #[serde(default)]
    pub active_surface: Option<String>,
    /// Type into every pane of the active workspace.
    #[serde(default)]
    pub broadcast: bool,
    /// What the window is for. A quick terminal is a dropdown over the other
    /// windows, opened by a global hotkey rather than created by the user.
    #[serde(default)]
    pub kind: WindowKind,
}

/// What a window is for. Only the quick terminal changes how a shell builds
/// and shows the window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WindowKind {
    /// An ordinary window with a sidebar.
    #[default]
    Main,
    /// The dropdown quick terminal: no sidebar, above other windows, hidden
    /// instead of closed when it loses focus.
    Quick,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default = "default_scale")]
    pub scale: f64,
}

fn default_scale() -> f64 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub collapsed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    /// Children side by side (split vertically down the middle).
    Horizontal,
    /// Children stacked (split horizontally across the middle).
    Vertical,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PaneNode {
    Split {
        id: String,
        orientation: Orientation,
        children: Vec<PaneNode>,
        weights: Vec<f32>,
    },
    Leaf {
        pane_id: String,
    },
}

impl PaneNode {
    pub fn leaf(pane_id: impl Into<String>) -> Self {
        Self::Leaf {
            pane_id: pane_id.into(),
        }
    }

    pub fn leaves(&self) -> Vec<&str> {
        match self {
            Self::Leaf { pane_id } => vec![pane_id.as_str()],
            Self::Split { children, .. } => children.iter().flat_map(|c| c.leaves()).collect(),
        }
    }

    pub fn contains(&self, pane_id: &str) -> bool {
        self.leaves().contains(&pane_id)
    }

    /// Split `target` in place, inserting `new_pane` on the trailing side.
    pub fn split(&mut self, target: &str, new_pane: &str, orientation: Orientation) -> bool {
        self.split_side(target, new_pane, orientation, false)
    }

    /// Split `target`, inserting `new_pane` before or after it. `left`/`up`
    /// need the leading side so the new terminal lands where the user asked.
    pub fn split_side(
        &mut self,
        target: &str,
        new_pane: &str,
        orientation: Orientation,
        before: bool,
    ) -> bool {
        match self {
            Self::Leaf { pane_id } if pane_id == target => {
                let existing = Self::leaf(target);
                let new = Self::leaf(new_pane);
                let children = if before {
                    vec![new, existing]
                } else {
                    vec![existing, new]
                };
                *self = Self::Split {
                    id: ids::mint(ids::PANE),
                    orientation,
                    children,
                    weights: vec![0.5, 0.5],
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { children, .. } => children
                .iter_mut()
                .any(|c| c.split_side(target, new_pane, orientation, before)),
        }
    }

    /// Remove a leaf. Returns true when the target was found somewhere in
    /// this subtree (the caller prunes empty children itself).
    pub fn remove(&mut self, target: &str) -> bool {
        match self {
            Self::Leaf { pane_id } => pane_id == target,
            Self::Split {
                children, weights, ..
            } => {
                let mut removed = false;
                let mut i = 0;
                while i < children.len() {
                    let hit = children[i].remove(target);
                    let is_target_leaf = matches!(
                        &children[i],
                        Self::Leaf { pane_id } if pane_id.as_str() == target
                    );
                    if hit && (is_target_leaf || children[i].is_empty()) {
                        removed = true;
                        children.remove(i);
                        if i < weights.len() {
                            weights.remove(i);
                        }
                    } else {
                        removed |= hit;
                        i += 1;
                    }
                }
                if removed {
                    self.normalize();
                }
                removed
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.leaves().is_empty()
    }

    /// Collapse one-child splits and renormalize weights. Call after mutation.
    pub fn normalize(&mut self) {
        if let Self::Split {
            children, weights, ..
        } = self
        {
            for c in children.iter_mut() {
                c.normalize();
            }
            if children.len() == 1 {
                let only = children.remove(0);
                *self = only;
                return;
            }
            while weights.len() < children.len() {
                weights.push(1.0);
            }
            weights.truncate(children.len());
            let sum: f32 = weights.iter().sum();
            if sum > 0.0 {
                for w in weights.iter_mut() {
                    *w /= sum;
                }
            } else if !weights.is_empty() {
                let even = 1.0 / weights.len() as f32;
                for w in weights.iter_mut() {
                    *w = even;
                }
            }
        }
    }

    /// Set one child's share of an existing split. Unlike `set_weight`, this
    /// addresses a split directly, so a nested split's own weight can be
    /// persisted (a leaf-only API silently loses those divider positions).
    pub fn set_child_weight(&mut self, split_id: &str, index: usize, weight: f32) -> bool {
        match self {
            Self::Leaf { .. } => false,
            Self::Split {
                id,
                children,
                weights,
                ..
            } => {
                if id == split_id {
                    if index < weights.len() && index < children.len() {
                        weights[index] = weight.clamp(0.05, 0.95);
                        self.normalize();
                        return true;
                    }
                    return false;
                }
                children
                    .iter_mut()
                    .any(|c| c.set_child_weight(split_id, index, weight))
            }
        }
    }

    pub fn set_weight(&mut self, pane_id: &str, weight: f32) -> bool {
        match self {
            Self::Leaf { .. } => false,
            Self::Split {
                orientation: _,
                children,
                weights,
                id: _,
            } => {
                for (i, child) in children.iter_mut().enumerate() {
                    if child.contains(pane_id) {
                        if let Self::Leaf { pane_id: p } = child
                            && p == pane_id
                            && i < weights.len()
                        {
                            weights[i] = weight.clamp(0.05, 0.95);
                            self.normalize();
                            return true;
                        }
                        return child.set_weight(pane_id, weight);
                    }
                }
                false
            }
        }
    }

    /// Orientation of the nearest split that holds `pane_id`.
    pub fn orientation_of(&self, pane_id: &str) -> Option<Orientation> {
        match self {
            Self::Leaf { .. } => None,
            Self::Split {
                orientation,
                children,
                ..
            } => {
                for child in children {
                    if child.contains(pane_id) {
                        return child.orientation_of(pane_id).or(Some(*orientation));
                    }
                }
                None
            }
        }
    }

    /// Exchange the positions of two leaves without changing the tree shape.
    pub fn swap(&mut self, a: &str, b: &str) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        fn replace(node: &mut PaneNode, from: &str, to: String) -> bool {
            match node {
                PaneNode::Leaf { pane_id } if pane_id == from => {
                    *pane_id = to;
                    true
                }
                PaneNode::Leaf { .. } => false,
                PaneNode::Split { children, .. } => {
                    children.iter_mut().any(|c| replace(c, from, to.clone()))
                }
            }
        }
        let temp = "__berth_swap__".to_string();
        replace(self, a, temp.clone())
            && replace(self, b, a.to_string())
            && replace(self, &temp, b.to_string())
    }

    /// Move the leaf `from` next to `to`, in the same orientation as the target.
    pub fn move_leaf(&mut self, from: &str, to: &str, before: bool) -> bool {
        if from == to || !self.contains(from) || !self.contains(to) {
            return false;
        }
        let orientation = self.orientation_of(to).unwrap_or(Orientation::Horizontal);
        if !self.remove(from) {
            return false;
        }
        self.split_side(to, from, orientation, before)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Pane {
    pub id: String,
    pub workspace_id: String,
    pub surfaces: Vec<String>,
    #[serde(default)]
    pub active: usize,
}

impl Pane {
    pub fn active_surface(&self) -> Option<&str> {
        self.surfaces.get(self.active).map(String::as_str)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKind {
    #[default]
    Terminal,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Surface {
    pub id: String,
    pub pane_id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub kind: SurfaceKind,
    #[serde(default)]
    pub title: String,
    /// A name the user set with `surface.rename`. OSC titles never overwrite it.
    #[serde(default)]
    pub user_title: Option<String>,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub tty: Option<String>,
    #[serde(default)]
    pub cols: u16,
    #[serde(default)]
    pub rows: u16,
    /// OSC 9;4 progress, 0..=1.
    #[serde(default)]
    pub progress: Option<f32>,
    #[serde(default)]
    pub bell_count: u32,
    #[serde(default)]
    pub agent_id: Option<String>,
    /// The last screen as plain text, kept when scrollback restore is on so a
    /// relaunch can replay it. Capped and opt-in; empty otherwise.
    #[serde(default)]
    pub restore_text: Option<String>,
    /// The command this surface was launched with, replayed by
    /// `surface.restart`/`surface.duplicate` and by restore.
    #[serde(default)]
    pub argv: Vec<String>,
    #[serde(default)]
    pub env: Vec<(String, String)>,
    pub created_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Resume {
    pub argv: Vec<String>,
    pub cwd: String,
    #[serde(default)]
    pub session_ref: Option<String>,
    /// Environment captured when the agent was launched. Ghostty runs the
    /// command through a login shell with a minimal environment, so PATH (and
    /// interpreter locations) must survive a restore.
    #[serde(default)]
    pub env: Vec<(String, String)>,
}

/// A typed agent session bound to exactly one surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentSurface {
    pub id: String,
    pub surface_id: String,
    pub workspace_id: String,
    pub provider: String,
    pub name: String,
    pub state: AgentState,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub progress: Option<f32>,
    pub attention: Attention,
    pub since_ms: u64,
    pub last_seen_ms: u64,
    #[serde(default)]
    pub tokens_in: u64,
    #[serde(default)]
    pub tokens_out: u64,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default)]
    pub resume: Option<Resume>,
    #[serde(default)]
    pub meta: serde_json::Value,
    /// The agent that started this one, when a terminal launched it. Used to
    /// route a child's report back into the parent's pane.
    #[serde(default)]
    pub parent: Option<String>,
}

/// What an inbox entry records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentEventKind {
    Created,
    State,
    /// The user acknowledged the agent's attention.
    Attention,
    Notification,
    Usage,
    /// The agent reported a message to its parent.
    Report,
    Removed,
}

/// One entry in the agent inbox. Entries are append-only: each carries the
/// agent's name and surface, so it still reads after the agent is gone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AgentEvent {
    pub ts_ms: u64,
    pub agent_id: String,
    pub agent_name: String,
    pub workspace_id: String,
    pub surface_id: String,
    pub kind: AgentEventKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<AgentState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<AgentState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attention: Option<Attention>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<NotifLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_in: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_out: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}

/// Token and cost totals for the agents of one workspace, or every workspace
/// when `workspace_id` is absent. Agents that reported nothing still count, so
/// the meter can say "3 agents, 0 reported" rather than showing zero silently.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct WorkspaceUsage {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub tokens_in: u64,
    #[serde(default)]
    pub tokens_out: u64,
    #[serde(default)]
    pub cost_usd: f64,
    /// Agents in scope, including those with no usage yet.
    #[serde(default)]
    pub agents: usize,
    /// Agents that reported at least one number.
    #[serde(default)]
    pub reporting: usize,
}

/// How many harnesses are busy, and how many need the user.
///
/// `thinking` and `tool` are the working states, so a harness running its own
/// sub-agents counts for as long as they run: the parent reports a tool call.
/// The attention count is what tells the user a terminal is safe to restart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkingCounts {
    pub working: usize,
    pub attention: usize,
}

/// Count agents in one workspace, or across every workspace with `None`.
pub fn working_counts<'a>(
    agents: impl Iterator<Item = &'a AgentSurface>,
    workspace_id: Option<&str>,
) -> WorkingCounts {
    let mut counts = WorkingCounts::default();
    for agent in agents {
        if workspace_id.is_some_and(|id| agent.workspace_id != id) {
            continue;
        }
        if agent.state.is_active() {
            counts.working += 1;
        } else if agent.state.needs_attention() {
            counts.attention += 1;
        }
    }
    counts
}

impl WorkingCounts {
    /// The status-bar chip, or `None` when nothing is working or waiting.
    pub fn label(self) -> Option<String> {
        match (self.working, self.attention) {
            (0, 0) => None,
            (working, 0) => Some(format!("{working} working")),
            (0, attention) => Some(format!("{attention} needs you")),
            (working, attention) => Some(format!("{working} working · {attention} needs you")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotifLevel {
    Info,
    NeedsInput,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Notification {
    pub id: String,
    pub level: NotifLevel,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub surface_id: Option<String>,
    #[serde(default)]
    pub agent_id: Option<String>,
    pub created_ms: u64,
    #[serde(default)]
    pub acked: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: &str, workspace: &str, state: AgentState) -> AgentSurface {
        AgentSurface {
            id: id.into(),
            surface_id: format!("srf_{id}"),
            workspace_id: workspace.into(),
            provider: "claude-code".into(),
            name: id.into(),
            state,
            detail: String::new(),
            progress: None,
            attention: crate::agent::derive_attention(state),
            since_ms: 0,
            last_seen_ms: 0,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.0,
            resume: None,
            meta: serde_json::Value::Null,
            parent: None,
        }
    }

    #[test]
    fn given_only_active_agents_then_only_working_is_counted() {
        let agents = [
            agent("a", "ws_1", AgentState::Thinking),
            agent("b", "ws_1", AgentState::Tool),
            agent("c", "ws_1", AgentState::Idle),
            agent("d", "ws_1", AgentState::Done),
        ];
        let counts = working_counts(agents.iter(), Some("ws_1"));
        assert_eq!(
            counts.working, 2,
            "thinking and tool are the working states"
        );
        assert_eq!(counts.attention, 0, "idle and done need nothing");
    }

    #[test]
    fn given_agents_needing_the_user_then_they_are_counted_apart_from_working() {
        let agents = [
            agent("a", "ws_1", AgentState::Tool),
            agent("b", "ws_1", AgentState::WaitingInput),
            agent("c", "ws_1", AgentState::Blocked),
            agent("d", "ws_1", AgentState::Errored),
            agent("e", "ws_1", AgentState::Unknown),
        ];
        let counts = working_counts(agents.iter(), Some("ws_1"));
        assert_eq!(counts.working, 1);
        assert_eq!(counts.attention, 3, "waiting, blocked and errored");
    }

    #[test]
    fn given_a_workspace_filter_then_other_workspaces_are_not_counted() {
        let agents = [
            agent("a", "ws_1", AgentState::Tool),
            agent("b", "ws_2", AgentState::Tool),
            agent("c", "ws_2", AgentState::Blocked),
        ];
        let counts = working_counts(agents.iter(), Some("ws_1"));
        assert_eq!(counts.working, 1);
        assert_eq!(counts.attention, 0);

        let all = working_counts(agents.iter(), None);
        assert_eq!(all.working, 2);
        assert_eq!(all.attention, 1);
    }

    #[test]
    fn given_nothing_running_then_the_label_is_absent() {
        let agents = [agent("a", "ws_1", AgentState::Idle)];
        let counts = working_counts(agents.iter(), Some("ws_1"));
        assert_eq!(counts.label(), None, "an idle agent is not a chip");
        assert_eq!(WorkingCounts::default().label(), None);
    }

    #[test]
    fn given_counts_then_the_label_reads_the_way_the_status_bar_shows_it() {
        let only_working = WorkingCounts {
            working: 3,
            attention: 0,
        };
        assert_eq!(only_working.label().unwrap(), "3 working");

        let only_attention = WorkingCounts {
            working: 0,
            attention: 1,
        };
        assert_eq!(only_attention.label().unwrap(), "1 needs you");

        let both = WorkingCounts {
            working: 2,
            attention: 2,
        };
        assert_eq!(both.label().unwrap(), "2 working · 2 needs you");
    }

    fn tree() -> PaneNode {
        let mut root = PaneNode::leaf("p1");
        assert!(root.split("p1", "p2", Orientation::Horizontal));
        assert!(root.split("p2", "p3", Orientation::Vertical));
        root
    }

    #[test]
    fn nested_split_and_leaves() {
        let root = tree();
        assert_eq!(root.leaves(), vec!["p1", "p2", "p3"]);
        assert!(root.contains("p3"));
        assert!(!root.contains("p9"));
    }

    #[test]
    fn remove_collapses_single_child_splits() {
        let mut root = tree();
        assert!(root.remove("p2"));
        assert_eq!(root.leaves(), vec!["p1", "p3"]);
        // p1 and the (split) p3 now must be children of one split, not nested
        match &root {
            PaneNode::Split { children, .. } => assert_eq!(children.len(), 2),
            PaneNode::Leaf { .. } => panic!("expected split"),
        }
    }

    #[test]
    fn removing_the_only_leaf_is_reported() {
        let mut root = PaneNode::leaf("solo");
        assert!(!root.remove("other"));
        assert!(root.remove("solo"));
        assert_eq!(root.leaves(), vec!["solo"]);
    }

    #[test]
    fn weights_renormalize() {
        let mut root = tree();
        root.normalize();
        if let PaneNode::Split { weights, .. } = &root {
            let sum: f32 = weights.iter().sum();
            assert!((sum - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn split_side_controls_leaf_order() {
        let mut leading = PaneNode::leaf("p1");
        assert!(leading.split_side("p1", "new", Orientation::Horizontal, true));
        assert_eq!(leading.leaves(), vec!["new", "p1"]);

        let mut trailing = PaneNode::leaf("p1");
        assert!(trailing.split_side("p1", "new", Orientation::Vertical, false));
        assert_eq!(trailing.leaves(), vec!["p1", "new"]);
    }
}
