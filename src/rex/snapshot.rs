//! What one store file says, in the shape atc reads it: the jobs and runs a
//! session has built, and the errors that refuse a file atc must not trust.
use super::parse::{cleaned, epoch_secs};
use crate::state::FailureClass;
use serde::Deserialize;
use std::io;
use std::path::PathBuf;

#[derive(Debug)]
pub(crate) enum StoreError {
    /// No store file for this session anywhere above the pane, which is every
    /// repository that has never run `rex init`.
    Absent {
        session: String,
    },
    Unreadable {
        path: PathBuf,
        io: io::Error,
    },
    /// Not JSON, or JSON with no `session` in it.
    Malformed {
        path: PathBuf,
    },
    /// The file names a session that is not this pane's. Nothing in it may be
    /// used: a snapshot shown against the wrong pane is the failure this whole
    /// module is arranged to make impossible.
    SessionMismatch {
        path: PathBuf,
        pane: String,
        file: String,
    },
    /// Two panes carry one session id, and this is not the one that keeps it.
    SessionClaimed {
        by: String,
    },
}

impl StoreError {
    /// Every one of these refuses a single pane's snapshot and leaves
    /// everything else — the pane's own status, every other pane — alone.
    pub(crate) fn failure_class(&self) -> FailureClass {
        match self {
            StoreError::Absent { .. }
            | StoreError::Unreadable { .. }
            | StoreError::Malformed { .. }
            | StoreError::SessionMismatch { .. }
            | StoreError::SessionClaimed { .. } => FailureClass::Reject,
        }
    }
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Absent { session } => write!(f, "no store file for session {session}"),
            StoreError::Unreadable { path, io } => {
                write!(f, "could not read {}: {io}", path.display())
            }
            StoreError::Malformed { path } => {
                write!(f, "{} is not a store snapshot", path.display())
            }
            StoreError::SessionMismatch { path, pane, file } => write!(
                f,
                "{} names session {file}, not this pane's {pane}",
                path.display()
            ),
            StoreError::SessionClaimed { by } => write!(f, "session claimed by {by}"),
        }
    }
}

impl std::error::Error for StoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StoreError::Unreadable { io, .. } => Some(io),
            StoreError::Absent { .. }
            | StoreError::Malformed { .. }
            | StoreError::SessionMismatch { .. }
            | StoreError::SessionClaimed { .. } => None,
        }
    }
}

/// How a file was found, which is the one thing `atc doctor` can say about a
/// pane whose store resolved where the person did not expect it to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    /// Found by walking up from the pane's own directory.
    Walk,
    /// Found in the main repository of a worktree.
    Repo,
}

impl Route {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Route::Walk => "walk",
            Route::Repo => "repo",
        }
    }
}

/// One read of one store file. Lives exactly as long as the pane states it was
/// read beside: one popup reload, or one invocation of a subcommand.
#[derive(Debug, Clone)]
pub(crate) struct Snapshot {
    pub(crate) path: PathBuf,
    pub(crate) route: Route,
    /// Recorded and reported, never gated on: a version atc has not seen most
    /// likely leaves the handful of fields it reads exactly where they were,
    /// and refusing would drop the whole feature rather than degrade it.
    pub(crate) version: Option<u64>,
    pub(crate) session: String,
    pub(crate) written_at: Option<String>,
    pub(crate) jobs: Vec<Job>,
    pub(crate) runs: Vec<Run>,
    /// Counted only. Nothing inside an entry has ever been read, and atc has
    /// no way to answer a question anyway.
    pub(crate) questions: usize,
}

impl Snapshot {
    pub(crate) fn written_at_secs(&self) -> Option<u64> {
        self.written_at.as_deref().and_then(epoch_secs)
    }

    pub(crate) fn age_secs(&self) -> Option<u64> {
        self.written_at_secs()
            .map(|at| crate::state::now().saturating_sub(at))
    }

    pub(crate) fn open_runs(&self) -> impl Iterator<Item = &Run> {
        self.runs.iter().filter(|r| r.is_open())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Job {
    #[serde(default)]
    pub(crate) id: Option<String>,
    #[serde(default)]
    pub(crate) tree: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<String>,
    #[serde(default)]
    pub(crate) request: Option<String>,
    #[serde(default)]
    pub(crate) spent_nano: Option<u64>,
    #[serde(default)]
    pub(crate) limit_nano: Option<u64>,
    #[serde(default)]
    pub(crate) updated_at: Option<String>,
}

impl Job {
    pub(super) fn tidy(&mut self) {
        self.id = cleaned(self.id.take(), 24);
        self.tree = cleaned(self.tree.take(), 24);
        self.status = cleaned(self.status.take(), 24);
        self.request = cleaned(self.request.take(), 60);
        self.updated_at = cleaned(self.updated_at.take(), 32);
    }

    pub(crate) fn updated_at_secs(&self) -> Option<u64> {
        self.updated_at.as_deref().and_then(epoch_secs)
    }
}

/// The store's record of one agent run. `parent` names another run's
/// `agent_id`, or the leader, which is how the tree is rebuilt.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Run {
    #[serde(default)]
    pub(crate) agent_id: Option<String>,
    #[serde(default)]
    pub(crate) job: Option<String>,
    #[serde(default)]
    pub(crate) parent: Option<String>,
    #[serde(default)]
    pub(crate) depth: Option<u32>,
    #[serde(default)]
    pub(crate) role: Option<String>,
    #[serde(default)]
    pub(crate) task: Option<String>,
    #[serde(default)]
    pub(crate) agent_type: Option<String>,
    #[serde(default)]
    pub(crate) model: Option<String>,
    #[serde(default)]
    pub(crate) state: Option<String>,
    #[serde(default)]
    pub(crate) end_reason: Option<String>,
    #[serde(default)]
    pub(crate) started_at: Option<String>,
    #[serde(default)]
    pub(crate) ended_at: Option<String>,
    #[serde(default)]
    pub(crate) spent_nano: Option<u64>,
}

impl Run {
    pub(super) fn tidy(&mut self) {
        self.agent_id = cleaned(self.agent_id.take(), 40);
        self.job = cleaned(self.job.take(), 24);
        self.parent = cleaned(self.parent.take(), 40);
        self.role = cleaned(self.role.take(), 16);
        self.task = cleaned(self.task.take(), 24);
        self.agent_type = cleaned(self.agent_type.take(), 24);
        self.model = cleaned(self.model.take(), 20);
        self.state = cleaned(self.state.take(), 24);
        self.end_reason = cleaned(self.end_reason.take(), 24);
        self.started_at = cleaned(self.started_at.take(), 32);
        self.ended_at = cleaned(self.ended_at.take(), 32);
    }

    pub(crate) fn is_open(&self) -> bool {
        self.state.as_deref() == Some("open")
    }

    pub(crate) fn started_at_secs(&self) -> Option<u64> {
        self.started_at.as_deref().and_then(epoch_secs)
    }

    pub(crate) fn ended_at_secs(&self) -> Option<u64> {
        self.ended_at.as_deref().and_then(epoch_secs)
    }
}
