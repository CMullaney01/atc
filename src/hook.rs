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
#[path = "hook_agents.rs"]
mod hook_agents;
#[cfg(test)]
#[path = "hook_sessions.rs"]
mod hook_sessions;
