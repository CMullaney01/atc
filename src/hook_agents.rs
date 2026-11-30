//! What an event from inside a sub-agent does. The rule all of these hold
//! to is that a sub-agent never moves the pane's own status, with the one
//! exception of a permission prompt, which is asked of the person.
use super::hook_sessions::{input, updated, with_agent};
use super::*;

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
