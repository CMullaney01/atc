//! What each keystroke does, including the ones that are handed straight to a
//! pane so an approval can be answered without leaving the fleet.
use super::Popup;
use crate::state;
use crate::tmux;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

pub(super) enum Mode {
    Browse,
    Prompt(String),
    ConfirmKill,
    /// Keys go to the pane named here rather than to the popup, which is how
    /// an approval gets answered without leaving the fleet.
    ///
    /// It holds the pane itself rather than asking where the cursor is. The
    /// list rebuilds on a timer and can come back in a different order, and
    /// reading the cursor each keystroke meant an answer could land in a
    /// session nobody had chosen.
    Drive(String),
}

/// Which way to look for the next session that wants you.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scan {
    Forwards,
    Backwards,
}

/// One keystroke on its way to a pane. tmux asks for a key by name, but a
/// plain character has to go as text or a prompt of "Space" would arrive as
/// the space key.
enum Keystroke {
    Text(char),
    Named(&'static str),
}

/// The key that stops a pane being driven and gives the popup its keyboard
/// back.
///
/// Escape is kept back from the pane entirely, so a session is interrupted
/// with ctrl-c instead. Both do the job in every agent, and escape is the one
/// hand already reaches for to back out of something.
fn is_hand_back(key: KeyEvent) -> bool {
    key.code == KeyCode::Esc
}

/// What a key pressed while driving a pane becomes. Anything with no tmux
/// spelling is dropped rather than guessed at.
fn keystroke(key: KeyEvent) -> Option<Keystroke> {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return match key.code {
            KeyCode::Char('c') => Some(Keystroke::Named("C-c")),
            KeyCode::Char('d') => Some(Keystroke::Named("C-d")),
            KeyCode::Char('u') => Some(Keystroke::Named("C-u")),
            _ => None,
        };
    }
    match key.code {
        KeyCode::Char(c) => Some(Keystroke::Text(c)),
        KeyCode::Enter => Some(Keystroke::Named("Enter")),
        KeyCode::Tab => Some(Keystroke::Named("Tab")),
        KeyCode::BackTab => Some(Keystroke::Named("BTab")),
        KeyCode::Backspace => Some(Keystroke::Named("BSpace")),
        KeyCode::Up => Some(Keystroke::Named("Up")),
        KeyCode::Down => Some(Keystroke::Named("Down")),
        KeyCode::Left => Some(Keystroke::Named("Left")),
        KeyCode::Right => Some(Keystroke::Named("Right")),
        KeyCode::PageUp => Some(Keystroke::Named("PageUp")),
        KeyCode::PageDown => Some(Keystroke::Named("PageDown")),
        KeyCode::Home => Some(Keystroke::Named("Home")),
        KeyCode::End => Some(Keystroke::Named("End")),
        _ => None,
    }
}

impl Popup {
    /// False when the popup should close.
    pub(super) fn on_key(&mut self, key: KeyEvent) -> bool {
        let (_, pick) = self.visible();
        let chosen = pick.get(self.cursor).copied();
        if matches!(self.mode, Mode::Prompt(_)) {
            self.prompt_key(key, chosen);
            return true;
        }
        if matches!(self.mode, Mode::ConfirmKill) {
            self.confirm_key(key, chosen);
            return true;
        }
        if let Mode::Drive(pane) = &self.mode {
            let pane = pane.clone();
            self.drive_key(key, &pane);
            return true;
        }
        self.browse_key(key, chosen, pick.len())
    }

    /// Driving a pane: every key goes to it, so `q` and the arrows mean
    /// whatever the session wants them to mean. The one key kept back is the
    /// way out, or closing the popup would be the only way to stop.
    fn drive_key(&mut self, key: KeyEvent, pane: &str) {
        if is_hand_back(key) {
            self.mode = Mode::Browse;
            return;
        }
        match keystroke(key) {
            Some(Keystroke::Text(c)) => tmux::send_text(pane, &c.to_string()),
            Some(Keystroke::Named(name)) => tmux::send_named_key(pane, name),
            None => return,
        }
        // A key with nothing visible behind it reads as a key that did nothing.
        self.preview.expire();
    }

    /// Typing a reply to send to the selected session. The buffer is taken out
    /// of the mode and only put back if the prompt is still open afterwards.
    fn prompt_key(&mut self, key: KeyEvent, chosen: Option<usize>) {
        let Mode::Prompt(mut buf) = std::mem::replace(&mut self.mode, Mode::Browse) else {
            return;
        };
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Enter => {
                if let Some(i) = chosen {
                    if !buf.is_empty() {
                        tmux::send_prompt(&self.items[i].pane_id, &buf);
                    }
                }
            }
            KeyCode::Backspace => {
                buf.pop();
                self.mode = Mode::Prompt(buf);
            }
            KeyCode::Char(c) => {
                buf.push(c);
                self.mode = Mode::Prompt(buf);
            }
            _ => self.mode = Mode::Prompt(buf),
        }
    }

    fn confirm_key(&mut self, key: KeyEvent, chosen: Option<usize>) {
        if key.code == KeyCode::Char('y') {
            if let Some(i) = chosen {
                let pane = self.items[i].pane_id.clone();
                tmux::kill_pane(&pane);
                let _ = state::remove(&pane);
            }
            self.reload();
        }
        self.mode = Mode::Browse;
    }

    fn browse_key(&mut self, key: KeyEvent, chosen: Option<usize>, count: usize) -> bool {
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return false,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return false,
            KeyCode::Char('j') | KeyCode::Down => {
                if count > 0 {
                    self.cursor = (self.cursor + 1).min(count - 1);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Char('g') => self.cursor = 0,
            KeyCode::Char('G') => self.cursor = count.saturating_sub(1),
            KeyCode::Tab => self.switch_view(),
            KeyCode::Char('f') => self.switch_flights(),
            KeyCode::Char('r') => self.force_reload(),
            KeyCode::Char('p') => {
                // Only an AI session can take a prompt.
                if chosen.is_some_and(|i| self.items[i].kind.is_ai()) {
                    self.mode = Mode::Prompt(String::new());
                }
            }
            KeyCode::Char('i') => {
                if let Some(i) = chosen {
                    self.mode = Mode::Drive(self.items[i].pane_id.clone());
                    self.preview.expire();
                }
            }
            KeyCode::Char('n') => self.point_at_next_needing_you(Scan::Forwards),
            KeyCode::Char('N') => self.point_at_next_needing_you(Scan::Backwards),
            KeyCode::Char('x') => {
                if chosen.is_some() {
                    self.mode = Mode::ConfirmKill;
                }
            }
            KeyCode::Enter => {
                if let Some(i) = chosen {
                    let item = &self.items[i];
                    let target = (
                        item.pane_id.clone(),
                        item.session.clone(),
                        item.window_index,
                    );
                    self.jump = Some(target);
                }
                return false;
            }
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn escape_is_the_way_out_of_driving() {
        assert!(is_hand_back(press(KeyCode::Esc, KeyModifiers::NONE)));
        assert!(
            !is_hand_back(press(KeyCode::Char('g'), KeyModifiers::CONTROL)),
            "ctrl-g belongs to the pane now that escape is the way out"
        );
    }

    #[test]
    fn a_driven_session_is_stopped_with_ctrl_c_because_escape_never_arrives() {
        assert!(
            keystroke(press(KeyCode::Esc, KeyModifiers::NONE)).is_none(),
            "escape is kept back, so nothing should be able to forward it"
        );
        assert!(matches!(
            keystroke(press(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(Keystroke::Named("C-c"))
        ));
    }

    #[test]
    fn every_key_a_pane_needs_has_a_tmux_spelling() {
        for code in [
            KeyCode::Enter,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::Tab,
            KeyCode::Backspace,
        ] {
            assert!(
                keystroke(press(code, KeyModifiers::NONE)).is_some(),
                "{code:?} has to reach the pane"
            );
        }
        assert!(matches!(
            keystroke(press(KeyCode::Char('1'), KeyModifiers::NONE)),
            Some(Keystroke::Text('1'))
        ));
    }
}
