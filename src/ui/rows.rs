//! The fleet turned into the lines a list is made of, and the numbers that
//! decide which of those lines are on the screen.
use crate::agent::Tool;
use crate::bar::TreeRow;
use crate::pane::Kind;
use crate::state::{self, Status, Subagent};
use crate::{bar, tmux};
use ratatui::style::Color;
use std::collections::HashMap;

pub(super) struct Item {
    pub(super) pane_id: String,
    pub(super) session: String,
    pub(super) window_index: u32,
    pub(super) address: String,
    pub(super) title: String,
    pub(super) kind: Kind,
    pub(super) status: Option<Status>,
    pub(super) stale: bool,
    pub(super) age: Option<u64>,
    pub(super) repo: Option<String>,
    pub(super) active: bool,
    pub(super) subagents: Vec<Subagent>,
    pub(super) tool: Option<Tool>,
}

impl Item {
    pub(super) fn urgency(&self) -> u8 {
        self.status.map(Status::urgency).unwrap_or(0)
    }

    /// Whether this session is one the fleet is waiting on you for, which is
    /// what the popup exists to find.
    ///
    /// The count in the title, where the cursor opens and what `n` walks all
    /// ask this, so they cannot come to different answers about how many
    /// sessions want you.
    pub(super) fn needs_you(&self) -> bool {
        self.kind.is_ai()
            && matches!(
                self.status,
                Some(Status::Waiting | Status::Blocked | Status::Error)
            )
    }

    pub(super) fn glyph(&self) -> &'static str {
        match self.status {
            Some(s) => s.glyph(),
            None => self.kind.glyph(),
        }
    }

    pub(super) fn colour(&self) -> Color {
        match self.status {
            Some(Status::Idle) => Color::Indexed(244),
            Some(Status::Working) => Color::Indexed(75),
            Some(Status::Waiting) => Color::Indexed(208),
            Some(Status::Blocked) => Color::Indexed(171),
            Some(Status::Error) => Color::Indexed(196),
            None => match self.kind {
                Kind::Unreported | Kind::Job => Color::Indexed(244),
                _ => Color::Indexed(240),
            },
        }
    }

    pub(super) fn state_label(&self) -> &'static str {
        match self.status {
            Some(s) => s.label(),
            None => self.kind.label(),
        }
    }

    pub(super) fn age_label(&self) -> String {
        match self.age {
            Some(secs) => state::fmt_age(secs),
            None => "-".to_string(),
        }
    }
}

/// Which of the two lists the popup is showing.
///
/// They answer different questions, which is why neither can be the other
/// with a filter on it: the tree is where a pane *is*, laid out the way tmux
/// holds it, and the agent list is what wants *you*, worst first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum View {
    Agents,
    Tree,
}

impl View {
    pub(super) fn other(self) -> Self {
        match self {
            View::Agents => View::Tree,
            View::Tree => View::Agents,
        }
    }
}

/// One drawn line. Only `Pane` can be selected — the rest are structure, and a
/// subagent is not a pane, so jumping to or killing one means nothing.
pub(super) enum Row {
    Session(String),
    Window { index: u32, name: String },
    Pane(usize),
    Subagent { parent: usize, agent: usize },
}

/// Turns the fleet into drawn lines, in whichever shape the popup is showing.
pub(super) fn build_rows(items: &[Item], order: &[TreeRow], view: View) -> Vec<Row> {
    match view {
        View::Agents => agent_rows(items),
        View::Tree => tree_rows(items, order),
    }
}

/// Every AI session, flat, worst first.
///
/// No headings and no subagents: this is the list you step through to clear
/// approvals, so every line has to be somewhere `n` can stop and `i` can
/// drive. The inventory is already sorted by how much each wants you, which
/// puts blocked at the top and working at the bottom.
fn agent_rows(items: &[Item]) -> Vec<Row> {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.kind.is_ai())
        .map(|(i, _)| Row::Pane(i))
        .collect()
}

fn tree_rows(items: &[Item], order: &[TreeRow]) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    for row in order {
        match row {
            TreeRow::Session(name) => out.push(Row::Session(name.clone())),
            TreeRow::Window { index, name } => {
                out.push(Row::Window {
                    index: *index,
                    name: name.clone(),
                });
            }
            TreeRow::Pane(i) => {
                let item = &items[*i];
                out.push(Row::Pane(*i));
                for agent in 0..item.subagents.len() {
                    out.push(Row::Subagent { parent: *i, agent });
                }
            }
        }
    }
    out
}

/// The item indices that can be selected, in the order they are drawn.
pub(super) fn selectable(rows: &[Row]) -> Vec<usize> {
    rows.iter()
        .filter_map(|r| match r {
            Row::Pane(i) => Some(*i),
            _ => None,
        })
        .collect()
}

/// Which drawn line the cursor is sitting on, so the viewport can keep it in
/// view regardless of how much structure is above it.
pub(super) fn row_of(rows: &[Row], item: Option<usize>) -> usize {
    let Some(item) = item else { return 0 };
    rows.iter()
        .position(|r| matches!(r, Row::Pane(i) if *i == item))
        .unwrap_or(0)
}

/// Scroll only when the chosen row would otherwise fall off an edge, so the
/// list stays still while you move around inside it.
pub(super) fn scroll_offset(
    total_rows: usize,
    height: usize,
    chosen_row: usize,
    current: usize,
) -> usize {
    if height == 0 {
        return 0;
    }
    let furthest = total_rows.saturating_sub(height);
    let mut offset = current.min(furthest);
    if chosen_row < offset {
        offset = chosen_row;
    } else if chosen_row >= offset + height {
        offset = chosen_row + 1 - height;
    }
    offset.min(furthest)
}

fn repo_label(cwd: &str, cache: &mut HashMap<String, Option<String>>) -> Option<String> {
    if let Some(hit) = cache.get(cwd) {
        return hit.clone();
    }
    let name = std::path::Path::new(cwd)
        .file_name()
        .map(|n| n.to_string_lossy().to_string());
    let branch = std::process::Command::new("git")
        .args(["-C", cwd, "rev-parse", "--abbrev-ref", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|b| !b.is_empty());
    let label = match (name, branch) {
        (Some(n), Some(b)) => Some(format!("{n}/{b}")),
        (Some(n), None) => Some(n),
        _ => None,
    };
    cache.insert(cwd.to_string(), label.clone());
    label
}

pub(super) fn snapshot(
    cache: &mut HashMap<String, Option<String>>,
) -> (Vec<Item>, Vec<TreeRow>, usize) {
    let states = state::all();
    let panes = tmux::list_panes();
    let inv = bar::inventory(&states, &panes);
    let order = bar::tree(&inv);
    let ai_count = inv.iter().filter(|e| e.kind.is_ai()).count();
    let items = inv
        .iter()
        .map(|e| Item {
            pane_id: e.info.pane_id.clone(),
            session: e.info.session.clone(),
            window_index: e.info.window_index,
            address: format!("{}:{}", e.info.session, e.info.address()),
            title: e.title(),
            kind: e.kind,
            status: e.status(),
            stale: e.stale(),
            age: e.state.map(|s| s.age_secs()),
            repo: repo_label(
                e.state
                    .and_then(|s| s.cwd.as_deref())
                    .unwrap_or(&e.info.path),
                cache,
            ),
            active: e.info.is_current(),
            subagents: e.subagents().to_vec(),
            tool: e.tool(),
        })
        .collect();
    (items, order, ai_count)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::ui) fn item(title: &str, kind: Kind, agents: usize) -> Item {
        Item {
            pane_id: format!("%{title}"),
            session: "ws".to_string(),
            window_index: 0,
            address: "ws:0.0".to_string(),
            title: title.to_string(),
            kind,
            status: None,
            stale: false,
            age: None,
            repo: None,
            active: false,
            tool: matches!(kind, Kind::Session | Kind::Unreported).then_some(Tool::Claude),
            subagents: (0..agents)
                .map(|i| Subagent {
                    id: format!("a{i}"),
                    agent_type: Some("Explore".to_string()),
                    since: 0,
                    tool: None,
                    last_seen: None,
                })
                .collect(),
        }
    }

    pub(in crate::ui) fn order() -> Vec<TreeRow> {
        vec![
            TreeRow::Session("ws".to_string()),
            TreeRow::Window {
                index: 0,
                name: "editor".to_string(),
            },
            TreeRow::Pane(0),
            TreeRow::Pane(1),
        ]
    }

    #[test]
    fn subagents_are_drawn_under_their_pane_but_never_selectable() {
        let items = vec![
            item("claude", Kind::Session, 2),
            item("zsh", Kind::Shell, 0),
        ];
        let rows = build_rows(&items, &order(), View::Tree);
        assert!(matches!(rows[2], Row::Pane(0)));
        assert!(matches!(rows[3], Row::Subagent { parent: 0, .. }));
        assert!(matches!(rows[4], Row::Subagent { parent: 0, .. }));
        assert!(matches!(rows[5], Row::Pane(1)));
        assert_eq!(selectable(&rows), vec![0, 1]);
    }

    #[test]
    fn the_agent_list_is_flat_and_holds_only_what_you_can_answer() {
        let items = vec![
            item("claude", Kind::Session, 2),
            item("nvim", Kind::Tool, 0),
            item("zsh", Kind::Shell, 0),
        ];
        let rows = build_rows(&items, &order(), View::Agents);
        assert_eq!(
            rows.len(),
            1,
            "no headings, no editor, no shell, and no subagent rows"
        );
        assert!(matches!(rows[0], Row::Pane(0)));
        assert_eq!(selectable(&rows), vec![0]);
    }

    #[test]
    fn the_cursor_row_accounts_for_structure_and_subagents() {
        let items = vec![
            item("claude", Kind::Session, 2),
            item("zsh", Kind::Shell, 0),
        ];
        let rows = build_rows(&items, &order(), View::Tree);
        assert_eq!(row_of(&rows, Some(0)), 2);
        assert_eq!(row_of(&rows, Some(1)), 5);
        assert_eq!(row_of(&rows, None), 0);
    }

    #[test]
    fn list_does_not_move_while_the_chosen_row_is_in_view() {
        assert_eq!(scroll_offset(20, 10, 5, 0), 0);
        assert_eq!(scroll_offset(20, 10, 9, 0), 0);
    }

    #[test]
    fn list_follows_the_chosen_row_off_either_edge() {
        assert_eq!(scroll_offset(20, 10, 10, 0), 1);
        assert_eq!(scroll_offset(20, 10, 3, 8), 3);
    }

    #[test]
    fn list_never_scrolls_past_the_last_row() {
        assert_eq!(scroll_offset(12, 10, 11, 9), 2);
        assert_eq!(scroll_offset(4, 10, 3, 0), 0);
    }

    #[test]
    fn zero_height_list_has_no_offset() {
        assert_eq!(scroll_offset(20, 0, 15, 7), 0);
    }

    #[test]
    fn a_pane_with_no_reported_age_shows_a_dash() {
        let it = item("claude", Kind::Unreported, 0);
        assert_eq!(it.age_label(), "-");
    }
}
