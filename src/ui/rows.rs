//! The fleet turned into the lines a list is made of, and the numbers that
//! decide which of those lines are on the screen.
use super::flights::flight_rows;
use crate::agent::Tool;
use crate::bar::TreeRow;
use crate::flight::{self, Flight};
use crate::pane::Kind;
use crate::state::{self, Status, Subagent};
use crate::{bar, tmux};
use ratatui::style::Color;
use std::collections::HashMap;

pub(crate) struct Item {
    pub(crate) pane_id: String,
    pub(crate) session: String,
    pub(crate) window_index: u32,
    pub(crate) address: String,
    pub(crate) title: String,
    pub(crate) kind: Kind,
    pub(crate) status: Option<Status>,
    pub(crate) stale: bool,
    pub(crate) age: Option<u64>,
    pub(crate) repo: Option<String>,
    pub(crate) active: bool,
    pub(crate) subagents: Vec<Subagent>,
    pub(crate) tool: Option<Tool>,
    /// What the SuperRex store says this session has built, read once per
    /// reload beside the pane state it is joined to.
    pub(crate) flight: Option<Flight>,
}

impl Item {
    pub(crate) fn urgency(&self) -> u8 {
        self.status.map(Status::urgency).unwrap_or(0)
    }

    /// Whether this session is one the fleet is waiting on you for, which is
    /// what the popup exists to find.
    ///
    /// The count in the title, where the cursor opens and what `n` walks all
    /// ask this, so they cannot come to different answers about how many
    /// sessions want you.
    pub(crate) fn needs_you(&self) -> bool {
        self.kind.is_ai()
            && matches!(
                self.status,
                Some(Status::Waiting | Status::Blocked | Status::Error)
            )
    }

    pub(crate) fn glyph(&self) -> &'static str {
        match self.status {
            Some(s) => s.glyph(),
            None => self.kind.glyph(),
        }
    }

    pub(crate) fn colour(&self) -> Color {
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

    pub(crate) fn state_label(&self) -> &'static str {
        match self.status {
            Some(s) => s.label(),
            None => self.kind.label(),
        }
    }

    pub(crate) fn age_label(&self) -> String {
        match self.age {
            Some(secs) => state::fmt_age(secs),
            None => "-".to_string(),
        }
    }

    /// This pane's flight, when there is anything of it to draw. A store that
    /// resolved counts even with no job in it; so does a pane whose own events
    /// left agents behind with no store at all.
    pub(crate) fn flight(&self) -> Option<&Flight> {
        let flight = self.flight.as_ref()?;
        let worth_drawing = flight.bound() || flight.jobs.iter().any(|job| !job.rows.is_empty());
        worth_drawing.then_some(flight)
    }

    /// What the store says about one of this pane's own agent records. The
    /// pane's events say an agent exists; only the store says what it is for
    /// and what it has cost.
    pub(crate) fn agent_detail(&self, id: &str) -> Option<&flight::Row> {
        let flight = self.flight.as_ref()?;
        if !flight.bound() {
            return None;
        }
        flight.rows().find(|row| row.id == id)
    }
}

/// Which list the popup is showing.
///
/// They answer different questions, which is why none can be another with a
/// filter on it: the tree is where a pane *is*, laid out the way tmux holds
/// it, the agent list is what wants *you*, worst first, and the flights list
/// is what the agents under a leader are doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    Agents,
    Tree,
    Flights,
}

impl View {
    /// The other of the two everyday lists. The flights list is not one of
    /// them: it is left by the list it was opened from, which the popup
    /// remembers for itself.
    pub(crate) fn pair(self) -> Option<Self> {
        match self {
            View::Agents => Some(View::Tree),
            View::Tree => Some(View::Agents),
            View::Flights => None,
        }
    }

    /// What this list is called where a key is named for where it takes you.
    pub(crate) fn label(self) -> &'static str {
        match self {
            View::Agents => "agents",
            View::Tree => "all panes",
            View::Flights => "flights",
        }
    }
}

/// One drawn line. Only `Pane` can be selected — the rest are structure, and
/// neither a subagent nor a run is a pane, so jumping to or killing one means
/// nothing.
pub(crate) enum Row {
    Session(String),
    Window {
        index: u32,
        name: String,
    },
    Pane(usize),
    Subagent {
        parent: usize,
        agent: usize,
    },
    /// A line of a flight, carrying its own text because what it says comes
    /// from another tool's file rather than from a pane.
    Flight(FlightLine),
}

/// One line under a leader in the flights list, already composed and already
/// narrow enough for the list it goes in.
pub(crate) struct FlightLine {
    pub(crate) text: String,
    pub(crate) tone: Tone,
}

/// How much of a line's own weight it carries. A job is a heading, an agent is
/// the content, and everything else is an aside about either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tone {
    Heading,
    Agent,
    Aside,
}

/// Turns the fleet into drawn lines, in whichever shape the popup is showing.
pub(crate) fn build_rows(items: &[Item], order: &[TreeRow], view: View) -> Vec<Row> {
    match view {
        View::Agents => agent_rows(items),
        View::Tree => tree_rows(items, order),
        View::Flights => flight_rows(items),
    }
}

/// Every AI session, flat, worst first.
///
/// No headings and no subagents: this is the list you step through to clear
/// approvals, so every line has to be somewhere `n` can stop and `i` can
/// drive. The inventory is already sorted by how much each wants you, which
/// puts blocked at the top and working at the bottom.
pub(crate) fn agent_rows(items: &[Item]) -> Vec<Row> {
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.kind.is_ai())
        .map(|(i, _)| Row::Pane(i))
        .collect()
}

pub(crate) fn tree_rows(items: &[Item], order: &[TreeRow]) -> Vec<Row> {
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
pub(crate) fn selectable(rows: &[Row]) -> Vec<usize> {
    rows.iter()
        .filter_map(|r| match r {
            Row::Pane(i) => Some(*i),
            _ => None,
        })
        .collect()
}

/// Which drawn line the cursor is sitting on, so the viewport can keep it in
/// view regardless of how much structure is above it.
pub(crate) fn row_of(rows: &[Row], item: Option<usize>) -> usize {
    let Some(item) = item else { return 0 };
    rows.iter()
        .position(|r| matches!(r, Row::Pane(i) if *i == item))
        .unwrap_or(0)
}

/// Scroll only when the chosen row would otherwise fall off an edge, so the
/// list stays still while you move around inside it.
pub(crate) fn scroll_offset(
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

/// A value narrowed to the room there is for it, with the cut marked so a
/// reader knows something was taken off.
pub(crate) fn crop(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars()
        .take(max.saturating_sub(1))
        .chain("\u{2026}".chars())
        .collect()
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

pub(crate) fn snapshot(
    cache: &mut HashMap<String, Option<String>>,
) -> (Vec<Item>, Vec<TreeRow>, usize) {
    let states = state::all();
    let panes = tmux::list_panes();
    let mut flights = flight::for_fleet(&states, &panes);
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
            flight: flights.remove(&e.info.pane_id),
        })
        .collect();
    (items, order, ai_count)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(crate) fn item(title: &str, kind: Kind, agents: usize) -> Item {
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
            flight: None,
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

    pub(crate) fn order() -> Vec<TreeRow> {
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
