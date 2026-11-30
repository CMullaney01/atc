//! What a session's own hook events do to its pane: which event moves the
//! status, which one only marks it as ignored, and what carries forward
//! between them. The fixtures every hook test is built from live here.
use super::*;

pub(super) fn input() -> HookInput {
    HookInput::default()
}

pub(super) fn updated(o: Outcome) -> PaneState {
    match o {
        Outcome::Update(st) => *st,
        other => panic!("expected an update, got {:?}", other),
    }
}

pub(super) fn notification(kind: &str) -> HookInput {
    let mut i = input();
    i.notification_type = Some(kind.into());
    i
}

pub(super) fn with_agent(id: &str, kind: &str) -> HookInput {
    let mut i = input();
    i.agent_id = Some(id.into());
    i.agent_type = Some(kind.into());
    i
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
fn a_turn_paused_on_background_work_is_not_waiting_on_you() {
    let raw = r#"{"background_tasks":[{"id":"t1","type":"shell","status":"running","description":"cargo test"}]}"#;
    let paused: HookInput = serde_json::from_str(raw).expect("a stop payload carrying its work");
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
