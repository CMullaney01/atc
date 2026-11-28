//! Finds and reads one SuperRex store file: the snapshot of what a session has
//! built. The only code here that knows another tool's layout, and the only
//! place a string from that file is made safe to put on a screen.
// Nothing outside this module's own tests reads a snapshot until the join that
// consumes one lands, so the whole surface would otherwise read as dead code.
#![allow(dead_code)]
mod find;
mod parse;
mod snapshot;

pub(crate) use snapshot::{Job, Route, Run, Snapshot, StoreError};

use crate::state::PaneState;
use find::{is_session_id, repo_of, store_file, walk_up};
use parse::parse;
use std::fs;
use std::path::{Path, PathBuf};

/// Reads one snapshot for one session, looking from `cwd` upwards.
///
/// # Errors
///
/// `Absent` when no file is found, `Unreadable` or `Malformed` for a file that
/// cannot be used, `SessionMismatch` for one that belongs to another session.
pub(crate) fn snapshot_for(cwd: &Path, session_id: &str) -> Result<Snapshot, StoreError> {
    snapshot_with(cwd, session_id, &repo_of)
}

/// The same read with the repository lookup handed in, which is how a test runs
/// without `git` and how a caller with several panes in one worktree pays for
/// that lookup once.
///
/// # Errors
///
/// As `snapshot_for`.
pub(crate) fn snapshot_with(
    cwd: &Path,
    session_id: &str,
    repo_root: &dyn Fn(&Path) -> Option<PathBuf>,
) -> Result<Snapshot, StoreError> {
    let absent = || StoreError::Absent {
        session: session_id.to_string(),
    };
    if !is_session_id(session_id) {
        return Err(absent());
    }
    if let Some(path) = walk_up(cwd, session_id) {
        return read(&path, session_id, Route::Walk);
    }
    // A worktree holds no .rex of its own; the store sits in the repository it
    // was cut from, which only git can name.
    let root = repo_root(cwd).ok_or_else(absent)?;
    let path = store_file(&root, session_id);
    if !path.is_file() {
        return Err(absent());
    }
    read(&path, session_id, Route::Repo)
}

/// Decides whether a pane may claim the store for its session. Nothing stops a
/// resumed session from being tracked in two panes at once, and counting its
/// runs under both is worse than naming the pane that holds them: the newest by
/// `since` keeps it, and a tie goes to the later pane id so that exactly one
/// pane wins either way.
///
/// # Errors
///
/// `SessionClaimed` when another pane holds this pane's session.
pub(crate) fn claim(pane: &PaneState, fleet: &[PaneState]) -> Result<(), StoreError> {
    let Some(session) = pane.session_id.as_deref() else {
        return Ok(());
    };
    let mine = (pane.since, &pane.pane_id);
    match fleet.iter().find(|other| {
        other.pane_id != pane.pane_id
            && other.session_id.as_deref() == Some(session)
            && (other.since, &other.pane_id) > mine
    }) {
        Some(holder) => Err(StoreError::SessionClaimed {
            by: holder.pane_id.clone(),
        }),
        None => Ok(()),
    }
}

fn read(path: &Path, session_id: &str, route: Route) -> Result<Snapshot, StoreError> {
    let raw = fs::read_to_string(path).map_err(|io| StoreError::Unreadable {
        path: path.to_path_buf(),
        io,
    })?;
    let snapshot = parse(path, route, &raw)?;
    if snapshot.session == session_id {
        Ok(snapshot)
    } else {
        Err(StoreError::SessionMismatch {
            path: path.to_path_buf(),
            pane: session_id.to_string(),
            file: snapshot.session,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{FailureClass, Status};

    const SESSION: &str = "03c9a759-ab55-4ca0-a46b-346192d27fec";

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("atc-rex-{tag}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn store(root: &Path, session: &str, body: &str) -> PathBuf {
        let path = store_file(root, session);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        path
    }

    fn snapshot_body(session: &str, version: u64) -> String {
        format!(
            r#"{{"version":{version},"session":"{session}","written_at":"2026-11-28T19:47:32.533Z",
                 "storage":"on","trees":[],
                 "jobs":[{{"id":"0gp5mzfr9v","tree":null,"status":"planned",
                           "request":"Execute the plan","spent_nano":7447042050,
                           "limit_nano":100000000000000,
                           "updated_at":"2026-11-28T19:40:00.000Z"}}],
                 "runs":[{{"agent_id":"a1","job":"0gp5mzfr9v","parent":"main","depth":1,
                           "role":"engineer-sources","task":"T2","state":"open",
                           "agent_type":"super-rex:model-high-effort-high","model":"claude-opus-5",
                           "started_at":"2026-11-28T19:46:23.019Z","ended_at":null,
                           "spent_nano":971604750,"tokens":{{"input":24}}}}],
                 "questions":[]}}"#
        )
    }

    fn pane(id: &str, session: &str, since: u64) -> PaneState {
        let mut st = PaneState::new(id);
        st.status = Status::Working;
        st.session_id = Some(session.to_string());
        st.since = since;
        st
    }

    fn no_git(_: &Path) -> Option<PathBuf> {
        None
    }

    /// The seven resolution cases, in one place, because what the walk must
    /// never do — bind a pane to a file that is not its session's — is a
    /// property of the set rather than of any one of them.
    #[test]
    fn the_store_file_is_found_only_where_it_belongs() {
        // 1. A pane working inside a .rex of its own: the walk tests for the
        // file at every level, so it passes that .rex and finds the real one.
        let root = scratch("inside-rex");
        let wanted = store(&root, SESSION, &snapshot_body(SESSION, 1));
        let inside = root.join(".rex/plans/j1");
        fs::create_dir_all(&inside).unwrap();
        let found = snapshot_with(&inside, SESSION, &no_git).expect("the store is two levels up");
        assert_eq!(found.path, wanted);
        assert_eq!(found.route, Route::Walk);
        assert_eq!(found.session, SESSION);

        // 2. Seventeen levels below the root, which is one further than the
        // walk goes.
        let mut deep = root.clone();
        for level in 0..17 {
            deep = deep.join(format!("d{level}"));
        }
        fs::create_dir_all(&deep).unwrap();
        let missed = snapshot_with(&deep, SESSION, &no_git).expect_err("the walk stops at 16");
        assert!(matches!(missed, StoreError::Absent { .. }));

        // 3. A sibling worktree, whose own tree holds no .rex at all.
        let repos = scratch("worktree");
        let repo = repos.join("atc");
        let worktree = repos.join("atc.worktrees/w1/src");
        fs::create_dir_all(&worktree).unwrap();
        store(&repo, SESSION, &snapshot_body(SESSION, 1));
        let resolver = |_: &Path| Some(repo.clone());
        let from_worktree =
            snapshot_with(&worktree, SESSION, &resolver).expect("the resolver names the repo");
        assert_eq!(from_worktree.route, Route::Repo);
        assert!(
            snapshot_with(&worktree, SESSION, &no_git).is_err(),
            "with no resolver there is nothing above a worktree to find"
        );

        // 4. A tree with no store, a file that is not JSON, and a version this
        // atc has never seen.
        let bare = scratch("bare");
        assert!(matches!(
            snapshot_with(&bare, SESSION, &no_git),
            Err(StoreError::Absent { .. })
        ));

        let junk = scratch("junk");
        store(&junk, SESSION, "not json at all");
        assert!(matches!(
            snapshot_with(&junk, SESSION, &no_git),
            Err(StoreError::Malformed { .. })
        ));

        let future = scratch("version-99");
        store(&future, SESSION, &snapshot_body(SESSION, 99));
        let ahead = snapshot_with(&future, SESSION, &no_git)
            .expect("a version atc has not seen is read, not refused");
        assert_eq!(ahead.version, Some(99));
        assert_eq!(ahead.jobs.len(), 1);
        assert_eq!(ahead.open_runs().count(), 1);
        assert_eq!(ahead.runs[0].role.as_deref(), Some("engineer-sources"));

        // 5. A file whose own session field is somebody else's.
        let wrong = scratch("mismatch");
        let other = "11111111-2222-3333-4444-555555555555";
        store(&wrong, SESSION, &snapshot_body(other, 1));
        let refused =
            snapshot_with(&wrong, SESSION, &no_git).expect_err("the file names another session");
        assert!(matches!(refused, StoreError::SessionMismatch { .. }));
        assert_eq!(refused.failure_class(), FailureClass::Reject);

        // 6. Two panes carrying one session id: the newer keeps the flight.
        let fleet = vec![pane("%54", SESSION, 100), pane("%77", SESSION, 200)];
        assert!(claim(&fleet[1], &fleet).is_ok());
        let claimed = claim(&fleet[0], &fleet).expect_err("the newer pane holds the session");
        match &claimed {
            StoreError::SessionClaimed { by } => assert_eq!(by, "%77"),
            other => panic!("expected a claim, got {other:?}"),
        }
        assert_eq!(claimed.failure_class(), FailureClass::Reject);
        assert!(
            claim(&pane("%9", "another-session", 1), &fleet).is_ok(),
            "a pane with its own session claims nothing from anybody"
        );

        for dir in [root, repos, bare, junk, future, wrong] {
            fs::remove_dir_all(dir).ok();
        }
    }

    /// The session id arrives in a hook payload, so a store read must not be
    /// talked into looking somewhere else.
    #[test]
    fn a_session_id_that_is_a_path_reads_nothing() {
        let root = scratch("escape");
        store(&root, SESSION, &snapshot_body(SESSION, 1));
        let inside = root.join("work");
        fs::create_dir_all(&inside).unwrap();
        for id in ["../live/x", "..", "", "a/b", "a\0b"] {
            assert!(
                matches!(
                    snapshot_with(&inside, id, &no_git),
                    Err(StoreError::Absent { .. })
                ),
                "{id} is not a session id"
            );
        }
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_string_from_the_store_cannot_carry_a_control_character_or_a_second_line() {
        let dir = scratch("foreign");
        let body = format!(
            r#"{{"session":"{SESSION}","jobs":[{{"id":"j1",
                 "request":"\u001b[31mdrop\u0007 everything\nthe second line is never drawn",
                 "status":"planned"}}],
                 "runs":[{{"agent_id":"a1","role":"a-role-far-too-long-to-draw-in-a-column"}}]}}"#
        );
        store(&dir, SESSION, &body);
        let snapshot = snapshot_with(&dir, SESSION, &no_git).expect("a tolerant parse");
        let request = snapshot.jobs[0].request.as_deref().unwrap();
        assert!(!request.contains('\n'));
        assert!(!request.chars().any(char::is_control));
        assert!(request.starts_with("[31mdrop"));
        assert!(request.chars().count() <= 60);
        assert_eq!(snapshot.runs[0].role.as_deref(), Some("a-role-far-too-l"));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn one_unreadable_entry_does_not_lose_the_snapshot() {
        let dir = scratch("lenient");
        let body = format!(
            r#"{{"session":"{SESSION}","version":"not a number",
                 "runs":[{{"agent_id":"a1","state":"open"}},
                         {{"agent_id":"a2","depth":"deep"}},
                         {{"agent_id":"a3","state":"done"}}],
                 "questions":[{{"id":"q1"}},{{"id":"q2"}}]}}"#
        );
        store(&dir, SESSION, &body);
        let snapshot = snapshot_with(&dir, SESSION, &no_git).expect("the good entries survive");
        assert_eq!(snapshot.version, None);
        assert_eq!(snapshot.runs.len(), 2);
        assert_eq!(snapshot.open_runs().count(), 1);
        assert_eq!(snapshot.questions, 2);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_store_file_that_cannot_be_read_is_not_a_missing_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("unreadable");
        let path = store(&dir, SESSION, &snapshot_body(SESSION, 1));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();

        let refused = snapshot_with(&dir, SESSION, &no_git).expect_err("mode 000");
        assert!(matches!(refused, StoreError::Unreadable { .. }));
        assert_eq!(refused.failure_class(), FailureClass::Reject);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::remove_dir_all(&dir).ok();
    }
}
