//! Accessibility tree for the portable window.
//!
//! A window node with a sidebar list and a terminal node. The sidebar rows let
//! a screen reader name the workspaces and their agent state; the terminal node
//! carries the visible text of the focused pane, which is what a screen reader
//! needs to read it and type into it. Per-cell structure would add nothing over
//! that text.

use accesskit::{Node, NodeId, Role, TreeId, TreeInfo, TreeUpdate};

pub const WINDOW_ID: NodeId = NodeId(0);
pub const TERMINAL_ID: NodeId = NodeId(1);
pub const SIDEBAR_ID: NodeId = NodeId(2);
/// Row ids start past the fixed nodes; the offsets keep the two lists from
/// colliding when both are present.
const SIDEBAR_ROW_BASE: u64 = 100;
const TAB_ROW_BASE: u64 = 1000;
/// The active modal panel, when one is open.
pub const PANEL_ID: NodeId = NodeId(3);
const PANEL_QUERY_ID: NodeId = NodeId(4);
const PANEL_LIST_ID: NodeId = NodeId(5);
const PANEL_ROW_BASE: u64 = 2000;

/// The active modal panel as a screen reader sees it: its title, optional
/// query line, visible rows and selected row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelView {
    pub title: String,
    pub query: Option<String>,
    pub rows: Vec<String>,
    pub selected: usize,
}

/// One workspace as the sidebar shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarRow {
    pub name: String,
    pub selected: bool,
    /// The agent state word (`thinking`, `waiting`), when an agent is bound.
    pub state_label: Option<String>,
}

/// One tab of the focused pane's workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabRow {
    pub title: String,
    pub active: bool,
}

/// Build the tree for a window showing `text` in the focused pane, with the
/// sidebar rows and tabs a sighted user can see, and the open panel if any.
pub fn tree(
    title: &str,
    text: &str,
    sidebar: &[SidebarRow],
    tabs: &[TabRow],
    panel: Option<&PanelView>,
) -> TreeUpdate {
    let mut nodes: Vec<(NodeId, Node)> = Vec::new();

    let mut window = Node::new(Role::Window);
    window.set_label(title);

    let mut children: Vec<NodeId> = Vec::new();
    if !sidebar.is_empty() {
        children.push(SIDEBAR_ID);
    }
    children.push(TERMINAL_ID);
    if panel.is_some() {
        children.push(PANEL_ID);
    }
    window.set_children(children);
    nodes.push((WINDOW_ID, window));

    if !sidebar.is_empty() {
        let mut list = Node::new(Role::List);
        list.set_label("Workspaces");
        let rows: Vec<NodeId> = sidebar
            .iter()
            .enumerate()
            .map(|(index, _)| NodeId(SIDEBAR_ROW_BASE + index as u64))
            .collect();
        list.set_children(rows);
        nodes.push((SIDEBAR_ID, list));
        for (index, row) in sidebar.iter().enumerate() {
            let mut node = Node::new(Role::ListItem);
            let label = match &row.state_label {
                Some(state) => format!("{} · {state}", row.name),
                None => row.name.clone(),
            };
            node.set_label(label);
            node.set_selected(row.selected);
            node.add_action(accesskit::Action::Focus);
            node.add_action(accesskit::Action::Click);
            nodes.push((NodeId(SIDEBAR_ROW_BASE + index as u64), node));
        }
    }

    let mut terminal = Node::new(Role::Terminal);
    terminal.set_label("Terminal");
    terminal.set_value(text);
    if tabs.is_empty() {
        terminal.set_children(vec![]);
    } else {
        // The tabs belong to the pane the terminal lives in, so they hang off
        // it rather than the window: a screen reader hears "tab 2 of 3" inside
        // the terminal it switches.
        let ids: Vec<NodeId> = (0..tabs.len())
            .map(|index| NodeId(TAB_ROW_BASE + index as u64))
            .collect();
        terminal.set_children(ids);
        for (index, tab) in tabs.iter().enumerate() {
            let mut node = Node::new(Role::Tab);
            node.set_label(tab.title.clone());
            node.set_selected(tab.active);
            node.add_action(accesskit::Action::Focus);
            node.add_action(accesskit::Action::Click);
            nodes.push((NodeId(TAB_ROW_BASE + index as u64), node));
        }
    }
    terminal.add_action(accesskit::Action::Focus);
    terminal.add_action(accesskit::Action::Click);
    terminal.add_action(accesskit::Action::ReplaceSelectedText);
    nodes.push((TERMINAL_ID, terminal));

    if let Some(panel) = panel {
        let mut dialog = Node::new(Role::Dialog);
        dialog.set_label(panel.title.clone());
        let mut panel_children = Vec::new();
        if let Some(query) = &panel.query {
            let mut input = Node::new(Role::TextInput);
            input.set_label("Query");
            input.set_value(query.clone());
            panel_children.push(PANEL_QUERY_ID);
            nodes.push((PANEL_QUERY_ID, input));
        }
        panel_children.push(PANEL_LIST_ID);
        dialog.set_children(panel_children);
        let mut list = Node::new(Role::List);
        list.set_label(panel.title.clone());
        let row_ids: Vec<NodeId> = (0..panel.rows.len())
            .map(|index| NodeId(PANEL_ROW_BASE + index as u64))
            .collect();
        list.set_children(row_ids);
        for (index, row) in panel.rows.iter().enumerate() {
            let mut node = Node::new(Role::ListItem);
            node.set_label(row.clone());
            node.set_selected(index == panel.selected);
            node.add_action(accesskit::Action::Focus);
            node.add_action(accesskit::Action::Click);
            nodes.push((NodeId(PANEL_ROW_BASE + index as u64), node));
        }
        nodes.push((PANEL_LIST_ID, list));
        nodes.push((PANEL_ID, dialog));
    }

    TreeUpdate {
        nodes,
        tree: Some(TreeInfo::new(WINDOW_ID)),
        tree_id: TreeId::ROOT,
        focus: TERMINAL_ID,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(update: &TreeUpdate, id: NodeId) -> &Node {
        update
            .nodes
            .iter()
            .find(|(node_id, _)| *node_id == id)
            .map(|(_, node)| node)
            .expect("node present")
    }

    #[test]
    fn given_a_screen_when_built_then_the_window_owns_one_terminal_with_its_text() {
        let update = tree("Berth — work", "hello\nworld", &[], &[], None);
        assert_eq!(node(&update, WINDOW_ID).role(), Role::Window);
        assert_eq!(node(&update, WINDOW_ID).label(), Some("Berth — work"));
        assert_eq!(node(&update, TERMINAL_ID).role(), Role::Terminal);
        assert_eq!(node(&update, TERMINAL_ID).value(), Some("hello\nworld"));
        assert_eq!(update.focus, TERMINAL_ID);
        assert_eq!(update.tree.as_ref().map(|tree| tree.root), Some(WINDOW_ID));
        assert_eq!(update.tree_id, TreeId::ROOT);
    }

    #[test]
    fn given_workspaces_then_the_sidebar_lists_each_row_with_its_state() {
        let sidebar = vec![
            SidebarRow {
                name: "shell".into(),
                selected: true,
                state_label: Some("thinking".into()),
            },
            SidebarRow {
                name: "docs".into(),
                selected: false,
                state_label: None,
            },
        ];
        let update = tree("Berth", "text", &sidebar, &[], None);
        let list = node(&update, SIDEBAR_ID);
        assert_eq!(list.role(), Role::List);
        assert_eq!(list.children().len(), 2);
        let first = node(&update, NodeId(SIDEBAR_ROW_BASE));
        assert_eq!(first.label(), Some("shell · thinking"));
        assert_eq!(first.is_selected(), Some(true));
        let second = node(&update, NodeId(SIDEBAR_ROW_BASE + 1));
        assert_eq!(second.label(), Some("docs"));
    }

    #[test]
    fn given_tabs_then_each_is_a_tab_of_the_terminal_and_one_is_selected() {
        let tabs = vec![
            TabRow {
                title: "shell".into(),
                active: true,
            },
            TabRow {
                title: "tests".into(),
                active: false,
            },
        ];
        let update = tree("Berth", "text", &[], &tabs, None);
        assert_eq!(node(&update, TERMINAL_ID).children().len(), 2);
        let first = node(&update, NodeId(TAB_ROW_BASE));
        assert_eq!(first.role(), Role::Tab);
        assert_eq!(first.is_selected(), Some(true));
        assert_eq!(
            node(&update, NodeId(TAB_ROW_BASE + 1)).is_selected(),
            Some(false)
        );
    }
    #[test]
    fn given_a_panel_when_built_then_its_title_rows_and_selection_are_in_the_tree() {
        let panel = PanelView {
            title: "Command Palette".into(),
            query: Some("sp".into()),
            rows: vec!["Split Right".into(), "Split Down".into()],
            selected: 1,
        };
        let update = tree("Berth", "text", &[], &[], Some(&panel));
        let dialog = node(&update, PANEL_ID);
        assert_eq!(dialog.role(), Role::Dialog);
        assert_eq!(dialog.label(), Some("Command Palette"));
        let query = node(&update, PANEL_QUERY_ID);
        assert_eq!(query.role(), Role::TextInput);
        assert_eq!(query.value(), Some("sp"));
        let second = node(&update, NodeId(PANEL_ROW_BASE + 1));
        assert_eq!(second.label(), Some("Split Down"));
        assert_eq!(second.is_selected(), Some(true));
        assert_eq!(node(&update, WINDOW_ID).children().len(), 2);
    }
}
