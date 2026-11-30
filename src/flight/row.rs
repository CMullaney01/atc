//! One drawn row of a flight: what the store says about a run, what the pane's
//! own events say about the agent, and which of the two is speaking when the
//! two do not agree.
use super::{fmt_age, HARD, SOFT};
use crate::rex::Run;
use crate::state::{self, Subagent};
use std::collections::HashSet;

/// Which source stands behind a row. A row is drawn once however many sources
/// know about it, so this is how a person tells a confirmed agent from a
/// leftover record and from a real conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConfirmedBy {
    /// The store alone, which is ordinary: a pane's own list is emptied at
    /// every turn boundary.
    Store,
    /// The pane's own events alone: a plain sub-agent, or one the snapshot
    /// predates.
    Hook,
    Both,
    /// The store called the run finished and the agent has been heard from
    /// since. Both facts are drawn rather than one of them picked.
    Disputed,
}

impl ConfirmedBy {
    pub(crate) fn label(self) -> &'static str {
        match self {
            ConfirmedBy::Store => "store",
            ConfirmedBy::Hook => "hook",
            ConfirmedBy::Both => "both",
            ConfirmedBy::Disputed => "disputed",
        }
    }
}

/// One agent under a leader, with every fact a surface draws about it already
/// chosen from the source that owns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) task: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) parent: Option<String>,
    pub(crate) depth: u32,
    pub(crate) state: Option<String>,
    pub(crate) end_reason: Option<String>,
    pub(crate) confirmed_by: ConfirmedBy,
    pub(crate) open: bool,
    /// Since the run started, or since the record was written when the store
    /// knows nothing about it.
    pub(crate) age_secs: Option<u64>,
    pub(crate) ended_secs: Option<u64>,
    /// Since this agent's own last event, which only its own events can say.
    pub(crate) last_seen_secs: Option<u64>,
    pub(crate) tool: Option<String>,
    pub(crate) spend: Option<String>,
    /// Nothing has been heard from this agent for so long that the row is a
    /// record of what was, not a claim about what is.
    pub(crate) last_known: bool,
    pub(crate) note: Option<String>,
}

/// A run the store knows, with the pane's record for the same agent when there
/// is one. Identity, depth and cost come from the store; how long ago the agent
/// was heard from comes from the record.
pub(super) fn of_run(run: &Run, record: Option<&Subagent>, open_parents: &HashSet<&str>) -> Row {
    let id = run.agent_id.clone().unwrap_or_default();
    let open = run.is_open();
    let ended_at = run.ended_at_secs();
    let confirmed_by = match (open, record) {
        (true, Some(_)) => ConfirmedBy::Both,
        (true, None) => ConfirmedBy::Store,
        (false, Some(record)) if ended_at.is_some_and(|end| record.last_seen_at() > end) => {
            ConfirmedBy::Disputed
        }
        // The store owns a finished run's state, and a run with no end time
        // atc can read leaves a record nothing to be newer than.
        (false, _) => ConfirmedBy::Store,
    };
    let last_seen_secs = record.map(|record| state::now().saturating_sub(record.last_seen_at()));
    let silent = Silence::of(last_seen_secs, open_parents.contains(id.as_str()));
    Row {
        id,
        label: label_of(run),
        task: run.task.clone(),
        model: run.model.clone(),
        parent: run.parent.clone(),
        depth: run.depth.unwrap_or(1),
        state: run.state.clone(),
        end_reason: run.end_reason.clone(),
        confirmed_by,
        open,
        age_secs: run
            .started_at_secs()
            .map(|at| state::now().saturating_sub(at)),
        ended_secs: ended_at.map(|at| state::now().saturating_sub(at)),
        last_seen_secs,
        tool: record.and_then(|record| record.tool.clone()),
        spend: run.spent_nano.map(super::job::dollars),
        // The store says what this run is, so the row is not a guess, however
        // long its agent has been silent.
        last_known: false,
        note: match confirmed_by {
            ConfirmedBy::Disputed => silent.last_seen(),
            _ => silent.note(),
        },
    }
}

/// An agent the pane's own events know and the store does not. The ordinary
/// case for a plain sub-agent on a pane with no store at all.
pub(super) fn of_record(record: &Subagent, open_parents: &HashSet<&str>) -> Row {
    let last_seen_secs = Some(state::now().saturating_sub(record.last_seen_at()));
    let silent = Silence::of(last_seen_secs, open_parents.contains(record.id.as_str()));
    Row {
        id: record.id.clone(),
        label: record.label().to_string(),
        task: None,
        model: None,
        parent: None,
        depth: 1,
        state: None,
        end_reason: None,
        confirmed_by: ConfirmedBy::Hook,
        open: false,
        age_secs: Some(record.age_secs()),
        ended_secs: None,
        last_seen_secs,
        tool: record.tool.clone(),
        spend: None,
        last_known: silent.past_hard,
        note: silent.note(),
    }
}

/// How long an agent has been quiet, and whether its quiet means anything. A
/// parent is silent precisely while its children work, so when the store shows
/// a child of this agent still running, its silence is withheld rather than
/// reported.
struct Silence {
    secs: Option<u64>,
    past_soft: bool,
    past_hard: bool,
}

impl Silence {
    fn of(secs: Option<u64>, children_open: bool) -> Self {
        let past = |limit: u64| !children_open && secs.is_some_and(|quiet| quiet > limit);
        Silence {
            secs,
            past_soft: past(SOFT),
            past_hard: past(HARD),
        }
    }

    /// How long ago this agent was heard from, in words.
    fn last_seen(&self) -> Option<String> {
        self.secs.map(|secs| format!("last seen {}", fmt_age(secs)))
    }

    /// The same, said only once the quiet has gone on long enough to mean
    /// anything.
    fn note(&self) -> Option<String> {
        self.past_soft.then(|| self.last_seen()).flatten()
    }
}

fn label_of(run: &Run) -> String {
    run.role
        .clone()
        .or_else(|| run.agent_type.clone())
        .unwrap_or_else(|| "agent".to_string())
}

/// Open agents first, oldest start first, then the most recently finished.
pub(super) fn sibling_order(a: &Row, b: &Row) -> std::cmp::Ordering {
    let key = |row: &Row| {
        (
            u8::from(!row.open),
            std::cmp::Reverse(row.age_secs.unwrap_or(0)),
            row.ended_secs.unwrap_or(u64::MAX),
        )
    };
    key(a).cmp(&key(b)).then_with(|| a.id.cmp(&b.id))
}
