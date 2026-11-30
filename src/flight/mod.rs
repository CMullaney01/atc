//! Joins what a pane's own hook events know to what the SuperRex store knows,
//! and answers with the flight every surface draws: one leader pane with the
//! jobs and agents under it. Reads no file and never moves a pane's status.
#[cfg(test)]
mod fitness;
mod job;
mod output;
mod row;
#[cfg(test)]
mod scenarios;
#[cfg(test)]
mod surfaces;

pub(crate) use job::JobBlock;
pub(crate) use output::{fenced, json, lines};
pub(crate) use row::{ConfirmedBy, Row};

use crate::rex::{self, Snapshot, StoreError};
use crate::state::{FailureClass, PaneState};
use crate::tmux::PaneInfo;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A snapshot older than this is no longer the live picture. The store is
/// rewritten within seconds of every event, so this is already generous.
const FRESH: u64 = 60;

/// An agent silent for longer than this is worth remarking on. Agents that do
/// real work go minutes between events, and a deeper tree goes longer.
const SOFT: u64 = 30 * 60;

/// Silence this long means no plausible agent is still alive. The record is
/// still kept: it is the only trace that the agent ever existed.
const HARD: u64 = 4 * 60 * 60;

/// Both the pane and the store silent this long means the session has stopped
/// living rather than gone quiet, as a crashed leader in a surviving pane does.
const QUIET: u64 = 30 * 60;

/// How much of the live picture a snapshot still is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Freshness {
    Fresh,
    Stale,
    Quiet,
}

impl Freshness {
    /// Nothing is withheld for age: a run's open state and its start are
    /// durable facts that an old file does not falsify. What age costs is the
    /// right to say anything about what is happening now.
    pub(crate) fn failure_class(self) -> Option<FailureClass> {
        match self {
            Freshness::Fresh => None,
            Freshness::Stale => Some(FailureClass::Reject),
            Freshness::Quiet => Some(FailureClass::Halt),
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Freshness::Fresh => "fresh",
            Freshness::Stale => "stale",
            Freshness::Quiet => "quiet",
        }
    }
}

/// The snapshot a flight was built from, as the surfaces need to describe it.
#[derive(Debug, Clone)]
pub(crate) struct Store {
    pub(crate) path: PathBuf,
    /// How the file was found, which is the one thing worth saying about a
    /// store that resolved somewhere a person did not expect.
    pub(crate) route: &'static str,
    pub(crate) version: Option<u64>,
    pub(crate) written_at: Option<String>,
    pub(crate) age_secs: Option<u64>,
    pub(crate) freshness: Freshness,
    pub(crate) questions: usize,
    pub(crate) open_runs: usize,
}

/// Why this pane has no snapshot.
#[derive(Debug, Clone)]
pub(crate) struct Unbound {
    /// Nothing at all for a repository that never ran `rex init`: most panes
    /// are not flights, and saying so on every one of them is noise.
    pub(crate) reason: Option<String>,
    pub(crate) class: FailureClass,
}

impl Unbound {
    fn of(error: &StoreError) -> Self {
        Unbound {
            reason: match error {
                StoreError::Absent { .. } => None,
                named => Some(named.to_string()),
            },
            class: error.failure_class(),
        }
    }
}

/// One leader pane and the work running under it.
#[derive(Debug, Clone)]
pub(crate) struct Flight {
    pub(crate) pane_id: String,
    pub(crate) pane_age_secs: u64,
    pub(crate) store: Option<Store>,
    pub(crate) unbound: Option<Unbound>,
    pub(crate) jobs: Vec<JobBlock>,
}

impl Flight {
    pub(crate) fn bound(&self) -> bool {
        self.store.is_some()
    }

    pub(crate) fn freshness(&self) -> Option<Freshness> {
        self.store.as_ref().map(|store| store.freshness)
    }

    /// What this flight could not stand behind, if anything: the refusal that
    /// left it unbound, or what its age costs it.
    pub(crate) fn failure_class(&self) -> Option<FailureClass> {
        match &self.unbound {
            Some(unbound) => Some(unbound.class),
            None => self.freshness().and_then(Freshness::failure_class),
        }
    }

    pub(crate) fn reason(&self) -> Option<&str> {
        self.unbound.as_ref()?.reason.as_deref()
    }

    /// How many agents the store says are running. Drawn whatever the age of
    /// the snapshot, because the count is a durable fact.
    pub(crate) fn open_runs(&self) -> usize {
        self.store.as_ref().map_or(0, |store| store.open_runs)
    }

    pub(crate) fn rows(&self) -> impl Iterator<Item = &Row> {
        self.jobs.iter().flat_map(|job| job.rows.iter())
    }

    /// How many rows the two sources disagree about. The one case a person
    /// has to see, because nothing else here says it.
    pub(crate) fn disputed(&self) -> usize {
        self.rows()
            .filter(|row| row.confirmed_by == ConfirmedBy::Disputed)
            .count()
    }

    pub(crate) fn questions(&self) -> usize {
        self.store.as_ref().map_or(0, |store| store.questions)
    }

    /// Whether anything here may be read as happening now.
    pub(crate) fn liveness_trusted(&self) -> bool {
        self.freshness() == Some(Freshness::Fresh)
    }

    pub(crate) fn last_known(&self) -> bool {
        self.freshness() == Some(Freshness::Quiet)
    }

    /// What a surface says about the flight as a whole, when it has the room.
    pub(crate) fn note(&self) -> Option<String> {
        let store = self.store.as_ref()?;
        let age = store.age_secs?;
        Some(match store.freshness {
            Freshness::Quiet => format!(
                "last known · pane {} · snapshot {}",
                fmt_age(self.pane_age_secs),
                fmt_age(age)
            ),
            _ => format!("snapshot {} old", fmt_age(age)),
        })
    }
}

/// An age a person reads at a glance. This goes as far as days, because a
/// frozen session sits for weeks and an hour count stops meaning anything.
pub(super) fn fmt_age(secs: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    let (whole, part, big, small) = if secs < MINUTE {
        return format!("{secs}s");
    } else if secs < HOUR {
        return format!("{}m", secs / MINUTE);
    } else if secs < DAY {
        (secs / HOUR, (secs % HOUR) / MINUTE, 'h', 'm')
    } else {
        (secs / DAY, (secs % DAY) / HOUR, 'd', 'h')
    };
    if part == 0 {
        format!("{whole}{big}")
    } else {
        format!("{whole}{big}{part}{small}")
    }
}

/// Joins one pane to the snapshot read for it, or to the reason there is none.
pub(crate) fn of(pane: &PaneState, snapshot: Result<&Snapshot, &StoreError>) -> Flight {
    let (store, unbound) = match snapshot {
        Ok(found) => (Some(store_of(pane, found)), None),
        Err(refused) => (None, Some(Unbound::of(refused))),
    };
    Flight {
        pane_id: pane.pane_id.clone(),
        pane_age_secs: pane.age_secs(),
        store,
        unbound,
        jobs: job::blocks(snapshot.ok(), &pane.subagents),
    }
}

/// Every tracked pane tmux still reports, with its flight. The pane list is the
/// source of truth, as it is everywhere else, so state a pane has outlived
/// cannot produce a flight for a pane that is gone.
pub(crate) fn for_fleet(states: &[PaneState], panes: &[PaneInfo]) -> HashMap<String, Flight> {
    for_fleet_with(states, panes, &rex::repo_of)
}

/// The same, with the repository lookup handed in, which is how a test counts
/// the lookups a fleet costs.
pub(crate) fn for_fleet_with(
    states: &[PaneState],
    panes: &[PaneInfo],
    repo_root: &dyn Fn(&Path) -> Option<PathBuf>,
) -> HashMap<String, Flight> {
    let live: HashMap<&str, &str> = panes
        .iter()
        .map(|info| (info.pane_id.as_str(), info.path.as_str()))
        .collect();
    // The lookup runs git, and every pane of one worktree asks about the same
    // directory, so a directory is asked about once however many panes sit in
    // it. Nothing is kept once this call returns.
    let answered: RefCell<HashMap<PathBuf, Option<PathBuf>>> = RefCell::new(HashMap::new());
    let once = |dir: &Path| {
        if let Some(known) = answered.borrow().get(dir) {
            return known.clone();
        }
        let found = repo_root(dir);
        answered
            .borrow_mut()
            .insert(dir.to_path_buf(), found.clone());
        found
    };
    states
        .iter()
        .filter_map(|pane| {
            let path = live.get(pane.pane_id.as_str())?;
            let dir = pane.cwd.as_deref().unwrap_or(path);
            let snapshot = read(pane, states, Path::new(dir), &once);
            Some((pane.pane_id.clone(), of(pane, snapshot.as_ref())))
        })
        .collect()
}

fn read(
    pane: &PaneState,
    fleet: &[PaneState],
    dir: &Path,
    repo_root: &dyn Fn(&Path) -> Option<PathBuf>,
) -> Result<Snapshot, StoreError> {
    let session = pane.session_id.clone().unwrap_or_default();
    if session.is_empty() {
        return Err(StoreError::Absent { session });
    }
    rex::claim(pane, fleet)?;
    rex::snapshot_with(dir, &session, repo_root)
}

fn store_of(pane: &PaneState, snapshot: &Snapshot) -> Store {
    let age_secs = snapshot.age_secs();
    Store {
        path: snapshot.path.clone(),
        route: snapshot.route.label(),
        version: snapshot.version,
        written_at: snapshot.written_at.clone(),
        age_secs,
        freshness: freshness_of(pane.age_secs(), age_secs),
        questions: snapshot.questions,
        open_runs: snapshot.open_runs().count(),
    }
}

fn freshness_of(pane_age: u64, store_age: Option<u64>) -> Freshness {
    match store_age {
        Some(age) if age > QUIET && pane_age > QUIET => Freshness::Quiet,
        Some(age) if age <= FRESH => Freshness::Fresh,
        // A snapshot whose write time atc cannot read is not one it may call
        // fresh.
        _ => Freshness::Stale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_age_reads_at_a_glance_from_seconds_to_weeks() {
        assert_eq!(fmt_age(3), "3s");
        assert_eq!(fmt_age(20 * 60), "20m");
        assert_eq!(fmt_age(5 * 3600), "5h");
        assert_eq!(fmt_age(5 * 3600 + 31 * 60), "5h31m");
        assert_eq!(fmt_age(23 * 86_400), "23d");
        assert_eq!(fmt_age(86_400 + 3600), "1d1h");
    }
}
