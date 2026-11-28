//! Decides what one hook event means for the pane it came from, once the
//! agent's own name for it has been mapped onto the set used here.
//! Reads and writes nothing, so the event rules can be tested on their own.
use crate::state::{self, PaneState, Status};
use serde::Deserialize;

/// Copilot names these fields in camelCase when its hooks are registered
/// under its camelCase event names, which is how atc registers them. The other
/// agents send snake_case, so both spellings are accepted rather than one of
/// them picked.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct HookInput {
    #[serde(default, alias = "sessionId")]
    pub(crate) session_id: Option<String>,
    #[serde(default)]
    pub(crate) cwd: Option<String>,
    #[serde(default)]
    pub(crate) session_title: Option<String>,
    #[serde(default, alias = "toolName")]
    pub(crate) tool_name: Option<String>,
    #[serde(default)]
    pub(crate) last_assistant_message: Option<String>,
    /// Present only when the hook fired inside a subagent. Missing it means a
    /// subagent's events cannot be told from the session's own.
    #[serde(default, alias = "agentId")]
    pub(crate) agent_id: Option<String>,
    /// The subagent's display name, such as `Explore`. Can be empty for the
    /// agents an assistant runs internally.
    #[serde(default, alias = "agentType")]
    pub(crate) agent_type: Option<String>,
    /// Which alert this is, for the agents that have no matchers to pass one.
    #[serde(default)]
    pub(crate) notification_type: Option<String>,
    /// Work still running when a turn ended: a backgrounded command, an agent,
    /// a monitor. Only whether there is any of it matters here, so nothing
    /// inside an entry is read.
    #[serde(default)]
    pub(crate) background_tasks: Vec<serde_json::Value>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    Update(Box<PaneState>),
    Remove,
    Ignore(IgnoreReason),
}

/// Why an event changed nothing. The caller logs it, because an event that
/// vanishes without a reason is how a missing subagent became impossible to
/// explain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IgnoreReason {
    NoPaneState,
    NoAgentId,
    UnknownAgent,
    FromSubagent,
    SameToolRecently,
    NoMeaning,
}

/// How long one subagent's tool stays unwritten while it does not change. A
/// write per tool call would be a write a second on a busy agent, each one
/// saying what the record already says.
const SAME_TOOL_FOR: u64 = 10;

fn first_line(msg: &str) -> String {
    let line = msg
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.chars().count() > 200 {
        line.chars().take(199).chain("…".chars()).collect()
    } else {
        line.to_string()
    }
}

/// Adds or removes one live subagent. Nothing else about the pane changes: a
/// session with an agent running underneath it is already working.
fn track_subagent(event: &str, input: &HookInput, prev: Option<PaneState>) -> Outcome {
    let Some(mut st) = prev else {
        return Outcome::Ignore(IgnoreReason::NoPaneState);
    };
    let Some(agent_id) = input.agent_id.clone() else {
        return Outcome::Ignore(IgnoreReason::NoAgentId);
    };
    if event == "SubagentStart" {
        if !st.subagents.iter().any(|a| a.id == agent_id) {
            st.subagents.push(state::Subagent {
                id: agent_id,
                agent_type: input.agent_type.clone(),
                since: state::now(),
                tool: None,
                last_seen: None,
            });
        }
    } else {
        st.subagents.retain(|a| a.id != agent_id);
        if st.blocked_by.as_deref() == Some(agent_id.as_str()) {
            st.blocked_by = None;
        }
    }
    Outcome::Update(Box::new(st))
}

/// Records what one subagent is doing and nothing else. The pane's own status
/// is untouched on purpose: a session with an agent running under it is
/// already working, and what that agent does says nothing about whether the
/// session wants you.
fn track_tool(agent_id: &str, input: &HookInput, prev: Option<PaneState>) -> Outcome {
    let Some(mut st) = prev else {
        return Outcome::Ignore(IgnoreReason::NoPaneState);
    };
    let Some(agent) = st.subagents.iter_mut().find(|a| a.id == agent_id) else {
        return Outcome::Ignore(IgnoreReason::UnknownAgent);
    };
    let now = state::now();
    let same_tool = agent.tool.as_deref() == input.tool_name.as_deref();
    if same_tool && now.saturating_sub(agent.last_seen_at()) < SAME_TOOL_FOR {
        return Outcome::Ignore(IgnoreReason::SameToolRecently);
    }
    agent.tool = input.tool_name.clone();
    agent.last_seen = Some(now);
    Outcome::Update(Box::new(st))
}

/// Takes whatever the payload happens to carry. Every field is optional and an
/// event that omits one must not wipe what an earlier event already said.
fn carry_over(st: &mut PaneState, input: &HookInput, pane_id: &str) {
    st.pane_id = pane_id.to_string();
    if input.session_id.is_some() {
        st.session_id = input.session_id.clone();
    }
    if input.cwd.is_some() {
        st.cwd = input.cwd.clone();
    }
    if input.session_title.is_some() {
        st.title = input.session_title.clone();
    }
}

/// Maps a Claude Code hook event onto a pane's state.
///
/// `kind` is the Notification matcher, passed as an argument rather than read
/// from the payload so the mapping never depends on an undocumented field.
pub(crate) fn apply(
    event: &str,
    kind: Option<&str>,
    input: &HookInput,
    pane_id: &str,
    prev: Option<PaneState>,
) -> Outcome {
    // These two are about a subagent rather than from inside one, so they are
    // read before the guard below, which would otherwise swallow them.
    if matches!(event, "SubagentStart" | "SubagentStop") {
        return track_subagent(event, input, prev);
    }

    if let (Some(agent_id), "PreToolUse" | "PostToolUse") = (input.agent_id.as_deref(), event) {
        return track_tool(agent_id, input, prev);
    }

    // What a subagent does says nothing about whether the session as a whole
    // wants input, so none of it may move the pane off what it was. The one
    // exception is a permission prompt: it is asked of you, and the session
    // gets no further until you answer it.
    if input.agent_id.is_some() && event != "PermissionRequest" {
        return Outcome::Ignore(IgnoreReason::FromSubagent);
    }

    if event == "SessionEnd" {
        return Outcome::Remove;
    }

    let existed = prev.is_some();
    let mut st = prev.unwrap_or_else(|| PaneState::new(pane_id));
    carry_over(&mut st, input, pane_id);

    let Some(step) = transition(event, kind, input, &mut st) else {
        return Outcome::Ignore(IgnoreReason::NoMeaning);
    };

    if let Some(s) = step.status {
        if st.status != s || !existed {
            st.status = s;
            st.since = state::now();
            st.stale = false;
        }
    }
    if step.stale {
        st.stale = true;
    }
    if st.status != Status::Blocked {
        st.blocked_by = None;
    }

    Outcome::Update(Box::new(st))
}

/// What one event means. `status` is the state to move to, if any; `stale`
/// marks the pane as something you have already been told about and ignored.
struct Step {
    status: Option<Status>,
    stale: bool,
}

impl Step {
    fn to(status: Status) -> Option<Step> {
        Some(Step {
            status: Some(status),
            stale: false,
        })
    }

    fn escalate(status: Option<Status>) -> Option<Step> {
        Some(Step {
            status,
            stale: true,
        })
    }
}

/// The event table. Writes the payload's detail onto the pane as it goes, and
/// answers `None` for an event that means nothing here.
fn transition(
    event: &str,
    kind: Option<&str>,
    input: &HookInput,
    st: &mut PaneState,
) -> Option<Step> {
    match event {
        "SessionStart" => {
            st.subagents.clear();
            Step::to(Status::Idle)
        }
        "UserPromptSubmit" => {
            st.last_message = None;
            st.subagents.clear();
            Step::to(Status::Working)
        }
        "PreToolUse" | "PostToolUse" => {
            st.tool = input.tool_name.clone();
            Step::to(Status::Working)
        }
        "PermissionRequest" => {
            st.tool = input.tool_name.clone();
            st.blocked_by = input.agent_id.clone();
            Step::to(Status::Blocked)
        }
        // A turn also ends when the session hands its work to the background,
        // and that work wakes it again when it is done. Nothing is waiting on
        // you then, so the session is still working, and it keeps the agents
        // that are the reason it has gone quiet.
        "Stop" => {
            st.tool = None;
            if let Some(msg) = &input.last_assistant_message {
                st.last_message = Some(first_line(msg));
            }
            if !input.background_tasks.is_empty() {
                Step::to(Status::Working)
            } else {
                st.subagents.clear();
                Step::to(Status::Waiting)
            }
        }
        // Interrupting a turn stops it where it stood, so the session wants
        // input again. Nothing closing is sent with this, and the message from
        // the turn before it would read as though this one had finished.
        "Interrupt" => {
            st.tool = None;
            st.subagents.clear();
            st.last_message = None;
            Step::to(Status::Waiting)
        }
        "StopFailure" | "PostToolUseFailure" => Step::to(Status::Error),
        // Claude's permission_prompt lags the real prompt by ~6s and its
        // idle_prompt by ~60s, so where something has already said the pane is
        // blocked this only flags it as ignored. Copilot has no earlier signal
        // worth trusting, so there this is the first word and marking it
        // ignored on arrival would be a lie.
        // Gemini has no matchers, so it names the alert in the payload instead.
        // Reading both means one arm serves every agent.
        "Notification" => match kind.or(input.notification_type.as_deref()) {
            Some("permission_prompt" | "ToolPermission" | "elicitation_dialog") => {
                if st.status == Status::Blocked {
                    Step::escalate(Some(Status::Blocked))
                } else {
                    Step::to(Status::Blocked)
                }
            }
            Some("idle_prompt") => Step::escalate(None),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> HookInput {
        HookInput::default()
    }

    fn updated(o: Outcome) -> PaneState {
        match o {
            Outcome::Update(st) => *st,
            other => panic!("expected an update, got {:?}", other),
        }
    }

    fn notification(kind: &str) -> HookInput {
        let mut i = input();
        i.notification_type = Some(kind.into());
        i
    }

    fn with_agent(id: &str, kind: &str) -> HookInput {
        let mut i = input();
        i.agent_id = Some(id.into());
        i.agent_type = Some(kind.into());
        i
    }

    #[test]
    fn a_subagent_finishing_does_not_free_a_pane_that_names_it_in_camel_case() {
        let mut working = PaneState::new("%6");
        working.status = Status::Working;
        let raw = r#"{"sessionId":"s1","agentId":"a1","agentType":"Explore"}"#;
        let from_subagent: HookInput = serde_json::from_str(raw).expect("copilot payload");

        assert!(
            matches!(
                apply("Stop", None, &from_subagent, "%6", Some(working)),
                Outcome::Ignore(_)
            ),
            "a subagent finishing says nothing about whether the session wants you"
        );
    }

    #[test]
    fn an_interrupted_turn_goes_back_to_waiting() {
        let mut working = PaneState::new("%6");
        working.status = Status::Working;
        working.tool = Some("shell".into());
        working.last_message = Some("the turn before this one".into());
        working.subagents.push(state::Subagent {
            id: "a1".into(),
            agent_type: None,
            since: state::now(),
            tool: None,
            last_seen: None,
        });

        let after = updated(apply("Interrupt", None, &input(), "%6", Some(working)));
        assert_eq!(after.status, Status::Waiting);
        assert_eq!(after.tool, None);
        assert!(after.subagents.is_empty());
        assert_eq!(
            after.last_message, None,
            "an interrupted turn said nothing, and the one before it would mislead"
        );
    }

    #[test]
    fn subagents_are_tracked_while_they_run() {
        let pane = PaneState::new("%6");
        let one = updated(apply(
            "SubagentStart",
            None,
            &with_agent("a1", "Explore"),
            "%6",
            Some(pane),
        ));
        assert_eq!(one.subagents.len(), 1);
        assert_eq!(one.subagents[0].label(), "Explore");

        let two = updated(apply(
            "SubagentStart",
            None,
            &with_agent("a2", ""),
            "%6",
            Some(one.clone()),
        ));
        assert_eq!(two.subagents.len(), 2);
        assert_eq!(
            two.subagents[1].label(),
            "agent",
            "an empty type still reads"
        );

        let again = updated(apply(
            "SubagentStart",
            None,
            &with_agent("a1", "Explore"),
            "%6",
            Some(two.clone()),
        ));
        assert_eq!(
            again.subagents.len(),
            2,
            "the same agent must not count twice"
        );

        let gone = updated(apply(
            "SubagentStop",
            None,
            &with_agent("a1", "Explore"),
            "%6",
            Some(again),
        ));
        assert_eq!(gone.subagents.len(), 1);
        assert_eq!(gone.subagents[0].id, "a2");
    }

    #[test]
    fn a_turn_boundary_clears_the_subagent_set() {
        let mut pane = PaneState::new("%6");
        pane.subagents = vec![state::Subagent {
            id: "stale".into(),
            agent_type: None,
            since: 0,
            tool: None,
            last_seen: None,
        }];
        for event in ["Stop", "UserPromptSubmit", "SessionStart"] {
            let st = updated(apply(event, None, &input(), "%6", Some(pane.clone())));
            assert!(
                st.subagents.is_empty(),
                "{event} should leave nothing running"
            );
        }
    }

    #[test]
    fn a_subagent_event_for_an_unknown_pane_is_ignored() {
        let i = with_agent("a1", "Explore");
        assert_eq!(
            apply("SubagentStart", None, &i, "%6", None),
            Outcome::Ignore(IgnoreReason::NoPaneState)
        );
    }

    #[test]
    fn a_turn_paused_on_background_work_is_not_waiting_on_you() {
        let raw = r#"{"background_tasks":[{"id":"t1","type":"shell","status":"running","description":"cargo test"}]}"#;
        let paused: HookInput =
            serde_json::from_str(raw).expect("a stop payload carrying its work");
        let mut working = PaneState::new("%6");
        working.status = Status::Working;
        working.subagents.push(state::Subagent {
            id: "a1".into(),
            agent_type: Some("Explore".into()),
            since: state::now(),
            tool: None,
            last_seen: None,
        });
        let before = working.since;

        let after = updated(apply("Stop", None, &paused, "%6", Some(working)));
        assert_eq!(
            after.status,
            Status::Working,
            "the turn ended because it handed work on, not because it wants a reply"
        );
        assert_eq!(
            after.since, before,
            "nothing changed, so the age must not move"
        );
        assert_eq!(
            after.subagents.len(),
            1,
            "the agent running underneath it is why the session is quiet"
        );
    }

    #[test]
    fn stop_marks_the_pane_waiting_and_keeps_the_last_line() {
        let mut i = input();
        i.last_assistant_message = Some("Fixed the 3 type errors.\n\nWant me to run tests?".into());
        let st = updated(apply("Stop", None, &i, "%6", None));
        assert_eq!(st.status, Status::Waiting);
        assert_eq!(st.last_message.as_deref(), Some("Fixed the 3 type errors."));
        assert_eq!(st.tool, None);
    }

    #[test]
    fn a_subagents_tool_call_does_not_free_a_blocked_pane() {
        let mut blocked = PaneState::new("%6");
        blocked.status = Status::Blocked;
        blocked.tool = Some("Bash".into());
        let mut from_subagent = input();
        from_subagent.agent_id = Some("a1".into());
        from_subagent.tool_name = Some("Read".into());

        assert!(
            matches!(
                apply("PreToolUse", None, &from_subagent, "%6", Some(blocked)),
                Outcome::Ignore(_)
            ),
            "the session is still waiting on an approval, whatever its agent is doing"
        );
    }

    #[test]
    fn a_subagent_stop_never_marks_the_session_waiting() {
        let mut i = input();
        i.agent_id = Some("agent-123".into());
        i.last_assistant_message = Some("subagent done".into());
        assert!(matches!(
            apply("Stop", None, &i, "%6", None),
            Outcome::Ignore(_)
        ));
        assert!(matches!(
            apply("SubagentStop", None, &i, "%6", None),
            Outcome::Ignore(_)
        ));
    }

    #[test]
    fn prompt_submission_clears_a_stale_waiting_state() {
        let mut prev = PaneState::new("%6");
        prev.status = Status::Waiting;
        prev.stale = true;
        prev.last_message = Some("old".into());
        let st = updated(apply("UserPromptSubmit", None, &input(), "%6", Some(prev)));
        assert_eq!(st.status, Status::Working);
        assert!(!st.stale);
        assert_eq!(st.last_message, None);
    }

    #[test]
    fn a_subagent_asking_for_permission_blocks_the_session() {
        let mut asking = input();
        asking.agent_id = Some("a1".into());
        asking.tool_name = Some("Bash".into());
        let mut working = PaneState::new("%6");
        working.status = Status::Working;

        let st = updated(apply(
            "PermissionRequest",
            None,
            &asking,
            "%6",
            Some(working),
        ));
        assert_eq!(
            st.status,
            Status::Blocked,
            "the prompt is asked of you whichever agent raised it"
        );
        assert_eq!(st.tool.as_deref(), Some("Bash"));
    }

    #[test]
    fn permission_request_blocks_immediately_with_the_tool_name() {
        let mut i = input();
        i.tool_name = Some("Bash".into());
        let st = updated(apply("PermissionRequest", None, &i, "%6", None));
        assert_eq!(st.status, Status::Blocked);
        assert_eq!(st.tool.as_deref(), Some("Bash"));
    }

    #[test]
    fn idle_notification_only_escalates_and_does_not_change_status() {
        let mut prev = PaneState::new("%6");
        prev.status = Status::Waiting;
        let before = prev.since;
        let st = updated(apply(
            "Notification",
            Some("idle_prompt"),
            &input(),
            "%6",
            Some(prev),
        ));
        assert_eq!(st.status, Status::Waiting);
        assert!(st.stale);
        assert_eq!(
            st.since, before,
            "escalation must not reset the age counter"
        );
    }

    #[test]
    fn permission_notification_blocks_as_a_fallback() {
        let st = updated(apply(
            "Notification",
            Some("permission_prompt"),
            &input(),
            "%6",
            None,
        ));
        assert_eq!(st.status, Status::Blocked);
        assert!(
            !st.stale,
            "the only signal on a pane cannot be one you have already ignored"
        );
    }

    #[test]
    fn permission_notification_escalates_a_pane_already_known_to_be_blocked() {
        let mut prev = PaneState::new("%6");
        prev.status = Status::Blocked;
        let before = prev.since;
        let st = updated(apply(
            "Notification",
            Some("permission_prompt"),
            &input(),
            "%6",
            Some(prev),
        ));
        assert_eq!(st.status, Status::Blocked);
        assert!(st.stale);
        assert_eq!(
            st.since, before,
            "escalation must not reset the age counter"
        );
    }

    #[test]
    fn being_asked_for_more_information_blocks_the_pane() {
        let mut prev = PaneState::new("%6");
        prev.status = Status::Working;
        let st = updated(apply(
            "Notification",
            None,
            &notification("elicitation_dialog"),
            "%6",
            Some(prev),
        ));
        assert_eq!(st.status, Status::Blocked);
    }

    #[test]
    fn session_end_removes_the_pane() {
        assert_eq!(
            apply("SessionEnd", None, &input(), "%6", None),
            Outcome::Remove
        );
    }

    #[test]
    fn unknown_events_are_ignored() {
        assert_eq!(
            apply("CwdChanged", None, &input(), "%6", None),
            Outcome::Ignore(IgnoreReason::NoMeaning)
        );
        assert_eq!(
            apply("Notification", Some("auth_success"), &input(), "%6", None),
            Outcome::Ignore(IgnoreReason::NoMeaning)
        );
    }

    #[test]
    fn repeated_working_events_do_not_reset_the_age() {
        let mut prev = PaneState::new("%6");
        prev.status = Status::Working;
        prev.since = state::now() - 30;
        let before = prev.since;
        let mut i = input();
        i.tool_name = Some("Edit".into());
        let st = updated(apply("PostToolUse", None, &i, "%6", Some(prev)));
        assert_eq!(st.since, before);
        assert_eq!(st.tool.as_deref(), Some("Edit"));
    }

    /// A permission prompt is the one thing an agent can do that stops the
    /// whole session, so the pane has to say which agent is holding it up
    /// without casting any suspicion on its siblings.
    #[test]
    fn a_subagents_permission_request_names_the_agent_that_asked() {
        let mut working = PaneState::new("%54");
        working.status = Status::Working;
        for id in ["b1", "b2"] {
            working.subagents.push(state::Subagent {
                id: id.into(),
                agent_type: Some("Explore".into()),
                since: state::now(),
                tool: None,
                last_seen: None,
            });
        }

        let mut asked = input();
        asked.agent_id = Some("b2".into());
        asked.tool_name = Some("Bash".into());
        let st = updated(apply(
            "PermissionRequest",
            None,
            &asked,
            "%54",
            Some(working),
        ));

        assert_eq!(st.status, Status::Blocked);
        assert_eq!(st.tool.as_deref(), Some("Bash"));
        assert_eq!(st.blocked_by.as_deref(), Some("b2"));
        assert_eq!(st.subagents.len(), 2, "no record is added or removed");

        // Only an answered prompt or that agent's own stop takes the marker
        // off, and neither says anything about the other agent.
        let mut stopped = input();
        stopped.agent_id = Some("b2".into());
        let after_stop = updated(apply(
            "SubagentStop",
            None,
            &stopped,
            "%54",
            Some(st.clone()),
        ));
        assert_eq!(after_stop.blocked_by, None);
        assert_eq!(after_stop.subagents.len(), 1);

        let answered = updated(apply("PostToolUse", None, &input(), "%54", Some(st)));
        assert_eq!(answered.status, Status::Working);
        assert_eq!(answered.blocked_by, None);
    }

    /// Liveness is the one fact the store cannot carry, and recording it must
    /// not cost the pane's own status, nor a write per tool call.
    #[test]
    fn a_subagents_tool_is_recorded_without_touching_the_pane() {
        let base_revision = r#"{"pane_id":"%6","status":"working","since":1,"source":"claude",
            "subagents":[{"id":"a1","agent_type":"researcher","since":1}]}"#;
        let old: PaneState = serde_json::from_str(base_revision).expect("older files still load");
        assert_eq!(old.subagents[0].last_seen, None);
        assert_eq!(old.subagents[0].last_seen_at(), 1);

        let mut call = input();
        call.agent_id = Some("a1".into());
        call.tool_name = Some("Bash".into());
        let first = updated(apply("PreToolUse", None, &call, "%6", Some(old.clone())));
        let agent = &first.subagents[0];
        assert_eq!(agent.tool.as_deref(), Some("Bash"));
        assert!(agent.last_seen_at() >= state::now() - 1);
        assert_eq!(
            first.status, old.status,
            "the pane's own status is not ours"
        );
        assert_eq!(first.stale, old.stale);
        assert_eq!(first.since, old.since);

        // The same tool again, four seconds later: the record would say what it
        // already says.
        let mut again = first.clone();
        again.subagents[0].last_seen = Some(state::now() - 4);
        assert_eq!(
            apply("PreToolUse", None, &call, "%6", Some(again.clone())),
            Outcome::Ignore(IgnoreReason::SameToolRecently)
        );

        // A different tool is news whenever it arrives.
        let mut read = input();
        read.agent_id = Some("a1".into());
        read.tool_name = Some("Read".into());
        let third = updated(apply("PostToolUse", None, &read, "%6", Some(again.clone())));
        assert_eq!(third.subagents[0].tool.as_deref(), Some("Read"));
        assert!(third.subagents[0].last_seen_at() >= state::now() - 1);
        assert_eq!(third.subagents.len(), 1, "no record is added or removed");
        assert_eq!(third.status, old.status);
        assert_eq!(third.stale, old.stale);

        // Ten seconds of silence is worth a write even for the same tool,
        // because the record's age is what says the agent is still there.
        let mut quiet = again;
        quiet.subagents[0].last_seen = Some(state::now() - 11);
        let refreshed = updated(apply("PreToolUse", None, &call, "%6", Some(quiet)));
        assert!(refreshed.subagents[0].last_seen_at() >= state::now() - 1);
    }

    /// Every one of these was a silent return before, which is why a pane with
    /// no agents in its list could not be explained.
    #[test]
    fn every_dropped_event_says_why_it_was_dropped() {
        let mut from_agent = input();
        from_agent.agent_id = Some("a1".into());
        from_agent.tool_name = Some("Bash".into());

        assert_eq!(
            apply("SubagentStart", None, &from_agent, "%6", None),
            Outcome::Ignore(IgnoreReason::NoPaneState)
        );
        assert_eq!(
            apply(
                "SubagentStart",
                None,
                &input(),
                "%6",
                Some(PaneState::new("%6"))
            ),
            Outcome::Ignore(IgnoreReason::NoAgentId)
        );
        assert_eq!(
            apply(
                "PreToolUse",
                None,
                &from_agent,
                "%6",
                Some(PaneState::new("%6"))
            ),
            Outcome::Ignore(IgnoreReason::UnknownAgent)
        );
        assert_eq!(
            apply("Stop", None, &from_agent, "%6", Some(PaneState::new("%6"))),
            Outcome::Ignore(IgnoreReason::FromSubagent)
        );
        assert_eq!(
            apply("CwdChanged", None, &input(), "%6", None),
            Outcome::Ignore(IgnoreReason::NoMeaning)
        );
    }

    #[test]
    fn title_and_cwd_carry_forward_across_events() {
        let mut first = input();
        first.session_title = Some("rate-limits".into());
        first.cwd = Some("/Users/c/dev/atc".into());
        let st = updated(apply("SessionStart", None, &first, "%6", None));
        let st = updated(apply("Stop", None, &input(), "%6", Some(st)));
        assert_eq!(st.title.as_deref(), Some("rate-limits"));
        assert_eq!(st.cwd.as_deref(), Some("/Users/c/dev/atc"));
    }
}
