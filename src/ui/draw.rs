//! Everything the popup paints: the list of sessions, the live screen of the
//! one under the cursor, and the footer that says what the keys mean right now.
use super::keys::Mode;
use super::rows::{row_of, scroll_offset, Item, Row, View};
use crate::state::{self, Subagent};
use crate::tmux;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use std::time::{Duration, Instant};

/// How long a captured screen is reused before it is taken again.
pub(super) const PREVIEW_MAX_AGE: Duration = Duration::from_millis(700);

/// The same, for a pane being driven or one sitting on an approval, where the
/// screen is the only feedback there is and a stale one reads as a dead key.
pub(super) const LIVE_PREVIEW_MAX_AGE: Duration = Duration::from_millis(150);

/// The screen of one pane, kept between frames so every redraw does not shell
/// out to tmux.
pub(super) struct Preview {
    pane_id: String,
    lines: Vec<String>,
    /// None until a screen has been taken, and again once a refresh has thrown
    /// the last one away.
    taken: Option<Instant>,
}

impl Preview {
    pub(super) fn blank() -> Self {
        Preview {
            pane_id: String::new(),
            lines: Vec::new(),
            taken: None,
        }
    }

    pub(super) fn follow(&mut self, pane_id: Option<&str>, max_age: Duration) {
        let Some(pane_id) = pane_id else {
            self.pane_id.clear();
            self.lines.clear();
            return;
        };
        if !self.is_due(pane_id, max_age) {
            return;
        }
        self.pane_id = pane_id.to_string();
        self.lines = tmux::capture_pane(pane_id);
        self.taken = Some(Instant::now());
    }

    fn is_due(&self, pane_id: &str, max_age: Duration) -> bool {
        self.pane_id != pane_id || self.taken.is_none_or(|taken| taken.elapsed() >= max_age)
    }

    pub(super) fn expire(&mut self) {
        self.taken = None;
    }

    /// The bottom of a pane's screen is the part worth reading, so a short
    /// window shows the end rather than the beginning.
    pub(super) fn tail(&self, height: usize) -> &[String] {
        let start = self.lines.len().saturating_sub(height);
        &self.lines[start..]
    }
}

fn item_line(item: &Item, chosen: bool) -> Line<'static> {
    let dim = !item.kind.is_ai();
    let mut glyph_style = Style::default().fg(item.colour());
    if item.stale {
        glyph_style = glyph_style.add_modifier(Modifier::BOLD);
    }
    let mut base = if chosen {
        Style::default()
            .bg(Color::Indexed(237))
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    };
    if dim && !chosen {
        base = base.fg(Color::Indexed(243));
    }
    Line::from(vec![
        Span::styled(if chosen { "  ▌" } else { "   " }, base),
        Span::styled(
            if item.active { "▸" } else { " " },
            base.fg(Color::Indexed(250)),
        ),
        Span::styled(item.glyph(), glyph_style),
        Span::styled("  ", base.fg(Color::Indexed(244))),
        Span::styled(format!("{:<24} ", crop(&item.title, 24)), base),
        Span::styled(
            format!("{:<8} ", item.tool.map(|t| t.id()).unwrap_or("")),
            base.fg(Color::Indexed(109)),
        ),
        Span::styled(
            format!("{:<11} ", item.state_label()),
            Style::default().fg(item.colour()),
        ),
        Span::styled(
            format!("{:>5}  ", item.age_label()),
            base.fg(Color::Indexed(244)),
        ),
        Span::styled(
            item.repo.clone().unwrap_or_default(),
            base.fg(Color::Indexed(244)),
        ),
    ])
}

fn subagent_line(agent: &Subagent) -> Line<'static> {
    Line::from(vec![
        Span::raw("         "),
        Span::styled("⑂ ", Style::default().fg(Color::Indexed(109))),
        Span::styled(
            format!("{:<22} ", crop(agent.label(), 22)),
            Style::default().fg(Color::Indexed(109)),
        ),
        Span::styled(
            format!("{:>5}", state::fmt_age(agent.age_secs())),
            Style::default().fg(Color::Indexed(244)),
        ),
    ])
}

pub(super) struct Frame<'a> {
    pub(super) items: &'a [Item],
    pub(super) rows: &'a [Row],
    pub(super) chosen: Option<usize>,
    pub(super) ai_count: usize,
    pub(super) view: View,
    pub(super) mode: &'a Mode,
    pub(super) preview: &'a Preview,
}

/// Returns the scroll offset it settled on, so the next frame starts where this
/// one left off.
/// The visible slice of the tree, as drawn lines.
fn list_lines<'a>(v: &'a Frame, offset: usize, list_height: usize) -> Vec<Line<'a>> {
    let mut lines: Vec<Line> = Vec::new();
    if v.ai_count == 0 {
        lines.push(Line::from(Span::styled(
            "  no AI sessions — start a Claude session in a tmux pane",
            Style::default().fg(Color::Indexed(244)),
        )));
    }
    for row in v.rows.iter().skip(offset).take(list_height) {
        lines.push(match row {
            Row::Session(name) => Line::from(Span::styled(
                format!(" {name}"),
                Style::default()
                    .fg(Color::Indexed(250))
                    .add_modifier(Modifier::BOLD),
            )),
            Row::Window { index, name } => Line::from(Span::styled(
                format!("   {index} {name}"),
                Style::default().fg(Color::Indexed(240)),
            )),
            Row::Pane(i) => item_line(&v.items[*i], v.chosen == Some(*i)),
            Row::Subagent { parent, agent } => subagent_line(&v.items[*parent].subagents[*agent]),
        });
    }
    lines
}

pub(super) fn draw(f: &mut ratatui::Frame, v: &Frame, offset: usize) -> usize {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(6), Constraint::Length(3)])
        .split(f.area());
    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(outer[0]);

    let empty_notice = usize::from(v.ai_count == 0);
    let list_height = usize::from(split[0].height.saturating_sub(2)).saturating_sub(empty_notice);
    let offset = scroll_offset(v.rows.len(), list_height, row_of(v.rows, v.chosen), offset);

    let lines = list_lines(v, offset, list_height);

    let needs_you = v.items.iter().filter(|i| i.needs_you()).count();
    let title = match v.view {
        View::Agents => format!(
            " atc — {} session(s), {needs_you} need you — agents ",
            v.ai_count
        ),
        View::Tree => format!(
            " atc — {} session(s), {needs_you} need you — {} pane(s) ",
            v.ai_count,
            v.items.len()
        ),
    };
    f.render_widget(
        Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(title)),
        split[0],
    );

    draw_preview(f, v, split[1]);
    draw_footer(f, v, outer[1]);
    offset
}

fn draw_preview(f: &mut ratatui::Frame, v: &Frame, area: ratatui::layout::Rect) {
    let chosen = v.chosen.map(|i| &v.items[i]);
    let title = match chosen {
        Some(item) => match &item.repo {
            Some(repo) => format!(" {} · {repo} ", item.address),
            None => format!(" {} ", item.address),
        },
        None => " nothing to show ".to_string(),
    };
    let height = usize::from(area.height.saturating_sub(2));
    let body: Vec<Line> = v
        .preview
        .tail(height)
        .iter()
        .map(|l| Line::from(Span::styled(l.clone(), Style::default().fg(Color::Reset))))
        .collect();
    f.render_widget(
        Paragraph::new(body).block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .title_style(Style::default().fg(Color::Indexed(75))),
        ),
        area,
    );
}

fn draw_footer(f: &mut ratatui::Frame, v: &Frame, area: ratatui::layout::Rect) {
    let key = |k: &'static str| Span::styled(k, Style::default().fg(Color::Indexed(75)));
    let footer = match v.mode {
        Mode::Browse => Line::from(vec![
            Span::raw(" "),
            key("enter"),
            Span::raw(" jump   "),
            key("n"),
            Span::raw(" next   "),
            key("i"),
            Span::raw(" drive   "),
            key("p"),
            Span::raw(" prompt   "),
            key("x"),
            Span::raw(" kill   "),
            key("tab"),
            // Named for where it takes you, not for what it does, so the way
            // back is on the screen you would be looking for it from.
            Span::raw(match v.view {
                View::Agents => " all panes   ",
                View::Tree => " agents   ",
            }),
            key("r"),
            Span::raw(" refresh   "),
            key("q"),
            Span::raw(" close"),
        ]),
        Mode::Prompt(buf) => Line::from(vec![
            Span::styled(" send: ", Style::default().fg(Color::Indexed(208))),
            Span::raw(buf.clone()),
            Span::styled("▏", Style::default().fg(Color::Indexed(208))),
        ]),
        Mode::ConfirmKill => Line::from(Span::styled(
            format!(
                " kill {}?  y / any other key to cancel",
                v.chosen.map(|i| v.items[i].address.as_str()).unwrap_or("")
            ),
            Style::default().fg(Color::Indexed(196)),
        )),
        // Named from the pane being driven rather than from the cursor: they
        // are allowed to differ, and the one taking the keys is the one worth
        // showing.
        Mode::Drive(pane) => Line::from(vec![
            Span::styled(
                format!(" driving {} ", address_of(v.items, pane)),
                Style::default().fg(Color::Indexed(208)),
            ),
            Span::raw("— keys go to the pane   "),
            key("ctrl-c"),
            Span::raw(" stop   "),
            key("esc"),
            Span::raw(" back"),
        ]),
    };
    f.render_widget(
        Paragraph::new(footer).block(Block::default().borders(Borders::ALL)),
        area,
    );
}

fn address_of<'a>(items: &'a [Item], pane_id: &'a str) -> &'a str {
    items
        .iter()
        .find(|item| item.pane_id == pane_id)
        .map(|item| item.address.as_str())
        .unwrap_or(pane_id)
}

fn crop(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars()
        .take(max.saturating_sub(1))
        .chain("…".chars())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refresh_recaptures_the_screen_already_on_show() {
        let mut preview = Preview::blank();
        preview.pane_id = "%1".to_string();
        preview.taken = Some(Instant::now());
        assert!(
            !preview.is_due("%1", PREVIEW_MAX_AGE),
            "a screen taken a moment ago is reused rather than taken again"
        );

        preview.expire();

        assert!(
            preview.is_due("%1", PREVIEW_MAX_AGE),
            "refresh must beat the reuse window, or pressing it changes nothing on the screen"
        );
    }

    #[test]
    fn a_different_pane_is_always_captured_at_once() {
        let mut preview = Preview::blank();
        preview.pane_id = "%1".to_string();
        preview.taken = Some(Instant::now());
        assert!(preview.is_due("%2", PREVIEW_MAX_AGE));
    }

    #[test]
    fn a_preview_that_has_never_captured_is_due() {
        assert!(Preview::blank().is_due("%1", PREVIEW_MAX_AGE));
    }

    #[test]
    fn preview_shows_the_end_of_a_long_screen() {
        let mut p = Preview::blank();
        p.lines = (0..10).map(|i| i.to_string()).collect();
        assert_eq!(p.tail(3), ["7", "8", "9"]);
        assert_eq!(p.tail(0).len(), 0);
        assert_eq!(p.tail(99).len(), 10);
    }
}
