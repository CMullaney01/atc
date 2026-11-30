//! The popup you bring up to see every session at once, laid out the way your
//! tmux actually is, with a live view of whichever one is selected so you can
//! read it without going there. It owns the terminal while it is open, so it
//! puts the screen back before it moves the tmux client.
mod draw;
#[cfg(test)]
mod fixtures;
mod flights;
mod keys;
pub(crate) mod rows;
#[cfg(test)]
mod scenarios;

use crate::bar::TreeRow;
use crate::state::Status;
use crate::tmux;
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use draw::draw;
use draw::{Frame, Preview, LIVE_PREVIEW_MAX_AGE, PREVIEW_MAX_AGE};
use keys::{Mode, Scan};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use rows::{build_rows, selectable, snapshot, Item, Row, View};
use std::cmp::Reverse;
use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant};

/// How long to wait for a key before drawing again. It has to be shorter than
/// the liveliest capture, or a screen would never be taken as often as it is
/// allowed to be.
const KEY_WAIT: Duration = Duration::from_millis(100);

pub(crate) fn run() {
    if let Err(e) = event_loop() {
        eprintln!("atc ui: {e}");
        std::process::exit(1);
    }
}

/// Everything the popup keeps between frames. It exists so each key can be
/// read on its own rather than as one long loop.
struct Popup {
    items: Vec<Item>,
    order: Vec<TreeRow>,
    ai_count: usize,
    cursor: usize,
    offset: usize,
    view: View,
    /// Which of the two everyday lists was last in use, so the flights list
    /// knows the way back to the one it was opened from.
    last_pair: View,
    mode: Mode,
    preview: Preview,
    cache: HashMap<String, Option<String>>,
    last_refresh: Instant,
    /// Where to send the tmux client once the popup is off the screen.
    jump: Option<(String, String, u32)>,
}

impl Popup {
    fn new() -> Self {
        let mut cache = HashMap::new();
        let (items, order, ai_count) = snapshot(&mut cache);
        let mut popup = Popup {
            items,
            order,
            ai_count,
            cursor: 0,
            offset: 0,
            view: View::Agents,
            last_pair: View::Agents,
            mode: Mode::Browse,
            preview: Preview::blank(),
            cache,
            last_refresh: Instant::now(),
            jump: None,
        };
        popup.point_at_what_most_needs_you();
        popup
    }

    fn reload(&mut self) {
        let was_on = self.selected_pane();
        let (items, order, ai_count) = snapshot(&mut self.cache);
        self.items = items;
        self.order = order;
        self.ai_count = ai_count;
        self.last_refresh = Instant::now();
        if let Some(pane) = was_on {
            self.point_at(&pane);
        }
        self.stop_driving_a_pane_that_has_gone();
    }

    /// The pane the cursor is on, as the pane rather than as a position, so a
    /// list that comes back in a different order does not move the selection
    /// to a different session.
    fn selected_pane(&self) -> Option<String> {
        let (_, pick) = self.visible();
        pick.get(self.cursor)
            .map(|i| self.items[*i].pane_id.clone())
    }

    /// Where `tab` goes from here: the other of the two everyday lists, or,
    /// from the flights list, the one it was opened from.
    fn tab_destination(&self) -> View {
        self.view.pair().unwrap_or(self.last_pair)
    }

    fn switch_view(&mut self) {
        self.go_to(self.tab_destination());
    }

    /// Opens the flights list, or leaves it again. It has a key of its own
    /// because `tab` toggling the two everyday lists is a daily gesture, and
    /// a third stop on it would cost a press every time.
    fn switch_flights(&mut self) {
        let next = match self.view {
            View::Flights => self.last_pair,
            _ => View::Flights,
        };
        self.go_to(next);
    }

    /// Moves to a list, keeping hold of the session you were on.
    ///
    /// The lists hold different things, so the pane you were looking at may
    /// not be in the one you land in — a shell has no row in the agent list
    /// and a pane with no agents has none in the flights list. Then the cursor
    /// goes to whatever most wants you, and failing that to the first row,
    /// which is what you came to either list for anyway.
    fn go_to(&mut self, next: View) {
        let was_on = self.selected_pane();
        if self.view.pair().is_some() {
            self.last_pair = self.view;
        }
        self.view = next;
        match was_on {
            Some(pane) if self.point_at(&pane) => {}
            _ => {
                self.cursor = 0;
                self.point_at_what_most_needs_you();
            }
        }
    }

    /// Puts the cursor on a pane, saying whether this list had a row for it.
    fn point_at(&mut self, pane_id: &str) -> bool {
        let (_, pick) = self.visible();
        let Some(at) = pick.iter().position(|i| self.items[*i].pane_id == pane_id) else {
            return false;
        };
        self.cursor = at;
        true
    }

    /// A pane can be killed while it is being driven, and keys with nowhere to
    /// go would look like a popup that had stopped responding.
    fn stop_driving_a_pane_that_has_gone(&mut self) {
        let Mode::Drive(pane) = &self.mode else {
            return;
        };
        if !self.items.iter().any(|item| item.pane_id == *pane) {
            self.mode = Mode::Browse;
        }
    }

    /// Where the cursor starts, and where `n` takes it: the highest urgency
    /// there is, and the earliest of those, so a run of approvals is one key
    /// apart rather than a hunt through the fleet.
    fn point_at_what_most_needs_you(&mut self) {
        let (_, pick) = self.visible();
        let best = pick
            .iter()
            .enumerate()
            .filter(|(_, i)| self.items[**i].needs_you())
            .min_by_key(|(at, i)| (Reverse(self.items[**i].urgency()), *at));
        if let Some((at, _)) = best {
            self.cursor = at;
        }
    }

    fn point_at_next_needing_you(&mut self, scan: Scan) {
        let (_, pick) = self.visible();
        if pick.is_empty() {
            return;
        }
        let count = pick.len();
        let step = |offset: usize| match scan {
            Scan::Forwards => (self.cursor + offset) % count,
            Scan::Backwards => (self.cursor + count - offset) % count,
        };
        if let Some(at) = (1..=count)
            .map(step)
            .find(|at| self.items[pick[*at]].needs_you())
        {
            self.cursor = at;
        }
    }

    fn refresh_if_stale(&mut self) {
        if self.last_refresh.elapsed() > Duration::from_secs(1) {
            self.reload();
        }
    }

    /// Pressing refresh has to beat every cache the popup keeps, or it does
    /// nothing anyone can see: the list reloads itself on a timer anyway, and
    /// the screen below it is reused until the capture it holds grows old.
    fn force_reload(&mut self) {
        self.cache.clear();
        self.preview.expire();
        self.reload();
    }

    /// Capturing a screen shells out to tmux, so the fleet is watched at a
    /// gentle rate and only the pane being acted on is watched closely.
    fn preview_max_age(&self, chosen: Option<usize>) -> Duration {
        let driving = matches!(self.mode, Mode::Drive(_));
        let waiting_on_me = chosen.is_some_and(|i| self.items[i].status == Some(Status::Blocked));
        if driving || waiting_on_me {
            LIVE_PREVIEW_MAX_AGE
        } else {
            PREVIEW_MAX_AGE
        }
    }

    /// The drawn lines and, of those, the item indices the cursor can land on.
    fn visible(&self) -> (Vec<Row>, Vec<usize>) {
        let rows = build_rows(&self.items, &self.order, self.view);
        let pick = selectable(&rows);
        (rows, pick)
    }

    fn render(&mut self, terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> io::Result<()> {
        let (rows, pick) = self.visible();
        self.cursor = self.cursor.min(pick.len().saturating_sub(1));
        let chosen = pick.get(self.cursor).copied();

        let following = chosen.map(|i| self.items[i].pane_id.clone());
        self.preview
            .follow(following.as_deref(), self.preview_max_age(chosen));

        let mut offset = self.offset;
        let frame = Frame {
            items: &self.items,
            rows: &rows,
            chosen,
            ai_count: self.ai_count,
            view: self.view,
            tab_to: self.tab_destination(),
            mode: &self.mode,
            preview: &self.preview,
        };
        terminal.draw(|f| {
            offset = draw(f, &frame, offset);
        })?;
        self.offset = offset;
        Ok(())
    }
}

fn event_loop() -> io::Result<()> {
    let mut out = io::stdout();
    enable_raw_mode()?;
    crossterm::execute!(out, EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(out))?;

    let mut popup = Popup::new();
    loop {
        popup.render(&mut terminal)?;
        if event::poll(KEY_WAIT)? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press && !popup.on_key(key) {
                    break;
                }
            }
        }
        popup.refresh_if_stale();
    }

    disable_raw_mode()?;
    crossterm::execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    // Jump after restoring the terminal so the popup is gone before the client moves.
    if let Some((pane, session, window)) = popup.jump {
        tmux::focus(&pane, &session, window);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::rows::tests::{item, order};
    use super::*;
    use crate::pane::Kind;

    fn popup_of(items: Vec<Item>, order: Vec<TreeRow>) -> Popup {
        let ai_count = items.iter().filter(|i| i.kind.is_ai()).count();
        Popup {
            items,
            order,
            ai_count,
            cursor: 0,
            offset: 0,
            view: View::Agents,
            last_pair: View::Agents,
            mode: Mode::Browse,
            preview: Preview::blank(),
            cache: HashMap::new(),
            last_refresh: Instant::now(),
            jump: None,
        }
    }

    fn session(title: &str, status: Status) -> Item {
        let mut it = item(title, Kind::Session, 0);
        it.status = Some(status);
        it
    }

    fn panes_in_order(count: usize) -> Vec<TreeRow> {
        let mut rows = vec![
            TreeRow::Session("ws".to_string()),
            TreeRow::Window {
                index: 0,
                name: "editor".to_string(),
            },
        ];
        rows.extend((0..count).map(TreeRow::Pane));
        rows
    }

    /// The bug this guards let a keystroke meant for one session reach another:
    /// the cursor was a position in a list that rebuilds in a different order.
    #[test]
    fn the_selection_follows_the_pane_and_not_its_position() {
        let items = vec![
            session("first", Status::Waiting),
            session("second", Status::Working),
        ];
        let mut popup = popup_of(items, panes_in_order(2));
        assert_eq!(popup.selected_pane().as_deref(), Some("%first"));

        // What a reload does when the other session goes blocked and the
        // inventory floats it above the one you were on.
        popup.items.swap(0, 1);
        assert_eq!(
            popup.selected_pane().as_deref(),
            Some("%second"),
            "the position alone now points at a different session"
        );

        popup.point_at("%first");
        assert_eq!(popup.selected_pane().as_deref(), Some("%first"));
    }

    #[test]
    fn switching_list_keeps_the_session_you_were_on() {
        let items = vec![
            session("codex", Status::Blocked),
            item("nvim", Kind::Tool, 0),
        ];
        let mut popup = popup_of(items, panes_in_order(2));
        assert_eq!(popup.view, View::Agents);
        assert_eq!(popup.selected_pane().as_deref(), Some("%codex"));

        popup.switch_view();
        assert_eq!(popup.view, View::Tree);
        assert_eq!(
            popup.selected_pane().as_deref(),
            Some("%codex"),
            "the same session, now shown where it sits in the layout"
        );

        // Only the tree has a row for an editor, so going back has to land
        // somewhere.
        popup.point_at("%nvim");
        popup.switch_view();
        assert_eq!(
            popup.selected_pane().as_deref(),
            Some("%codex"),
            "an editor has no row in the agent list, so the cursor takes what wants you"
        );
    }

    #[test]
    fn driving_holds_its_pane_until_that_pane_is_gone() {
        let mut popup = popup_of(vec![session("codex", Status::Blocked)], panes_in_order(1));
        popup.mode = Mode::Drive("%codex".to_string());

        popup.stop_driving_a_pane_that_has_gone();
        assert!(
            matches!(popup.mode, Mode::Drive(_)),
            "the pane is still there"
        );

        popup.items.clear();
        popup.stop_driving_a_pane_that_has_gone();
        assert!(
            matches!(popup.mode, Mode::Browse),
            "keys with nowhere to go read as a popup that has stopped responding"
        );
    }

    #[test]
    fn the_cursor_opens_on_the_worst_thing_in_the_fleet() {
        let items = vec![
            session("quiet", Status::Working),
            session("finished", Status::Waiting),
            session("approval", Status::Blocked),
        ];
        let mut popup = popup_of(items, panes_in_order(3));
        popup.point_at_what_most_needs_you();
        assert_eq!(popup.selected_pane().as_deref(), Some("%approval"));
    }

    #[test]
    fn n_walks_only_what_wants_you_and_wraps() {
        let items = vec![
            session("approval", Status::Blocked),
            session("quiet", Status::Working),
            session("finished", Status::Waiting),
            item("nvim", Kind::Tool, 0),
        ];
        let mut popup = popup_of(items, panes_in_order(4));
        popup.point_at_what_most_needs_you();
        assert_eq!(popup.selected_pane().as_deref(), Some("%approval"));

        popup.point_at_next_needing_you(Scan::Forwards);
        assert_eq!(
            popup.selected_pane().as_deref(),
            Some("%finished"),
            "a working session and an editor are not waiting on anyone"
        );

        popup.point_at_next_needing_you(Scan::Forwards);
        assert_eq!(popup.selected_pane().as_deref(), Some("%approval"), "wraps");

        popup.point_at_next_needing_you(Scan::Backwards);
        assert_eq!(popup.selected_pane().as_deref(), Some("%finished"));
    }

    #[test]
    fn nothing_moves_when_the_whole_fleet_is_quiet() {
        let mut popup = popup_of(
            vec![session("a", Status::Working), session("b", Status::Working)],
            panes_in_order(2),
        );
        popup.cursor = 1;
        popup.point_at_next_needing_you(Scan::Forwards);
        assert_eq!(popup.cursor, 1);
        popup.point_at_what_most_needs_you();
        assert_eq!(popup.cursor, 1);
    }

    #[test]
    fn a_blocked_session_is_watched_closely_and_a_quiet_one_is_not() {
        let mut popup = popup_of(vec![item("codex", Kind::Session, 0)], order());
        assert_eq!(popup.preview_max_age(Some(0)), PREVIEW_MAX_AGE);

        popup.items[0].status = Some(Status::Blocked);
        assert_eq!(popup.preview_max_age(Some(0)), LIVE_PREVIEW_MAX_AGE);

        popup.items[0].status = None;
        popup.mode = Mode::Drive("%codex".to_string());
        assert_eq!(popup.preview_max_age(Some(0)), LIVE_PREVIEW_MAX_AGE);
    }
}
