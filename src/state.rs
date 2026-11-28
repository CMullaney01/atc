//! Keeps what each pane is doing in one small file per pane. The status row, the
//! popup and the hooks all read the same picture, with no daemon to keep running.
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// What a caller does once a write has failed, decided on the error type so
/// that the same failure is answered the same way everywhere. A class is added
/// when an error type needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailureClass {
    /// Write nothing and stop claiming anything about this pane.
    Halt,
    /// Drop what this call was going to write and let whoever owns the fact
    /// write it again.
    Reset,
    /// Refuse this one input and carry on with everything else, having changed
    /// nothing.
    Reject,
}

#[derive(Debug)]
pub(crate) enum StateError {
    /// Another writer held this pane's lock for the whole retry budget.
    Locked {
        pane_id: String,
        waited: Duration,
    },
    Io {
        path: PathBuf,
        io: io::Error,
    },
}

impl StateError {
    pub(crate) fn failure_class(&self) -> FailureClass {
        match self {
            // The retries happen inside with_lock, so by the time a caller
            // sees this there is nothing left to retry: the writer that held
            // the lock is another hook for this pane, writing fresher state
            // than this call was going to.
            StateError::Locked { .. } => FailureClass::Reset,
            StateError::Io { .. } => FailureClass::Halt,
        }
    }
}

impl std::fmt::Display for StateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StateError::Locked { pane_id, waited } => write!(
                f,
                "another writer held the lock on {pane_id} for all {} ms of the budget",
                waited.as_millis()
            ),
            StateError::Io { path, io } => write!(f, "could not write {}: {io}", path.display()),
        }
    }
}

impl std::error::Error for StateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StateError::Locked { .. } => None,
            StateError::Io { io, .. } => Some(io),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    Idle,
    Working,
    Waiting,
    Blocked,
    Error,
}

impl Status {
    pub(crate) fn glyph(self) -> &'static str {
        match self {
            Status::Idle => "·",
            Status::Working => "◐",
            Status::Waiting => "●",
            Status::Blocked => "!",
            Status::Error => "✗",
        }
    }

    /// Drawn on the status bar, which is light unless you have restyled it, so
    /// these are dark enough to read against it.
    pub(crate) fn colour(self) -> &'static str {
        match self {
            Status::Idle => "colour239",
            Status::Working => "colour19",
            Status::Waiting => "colour88",
            Status::Blocked => "colour90",
            Status::Error => "colour160",
        }
    }

    /// Highest urgency wins when collapsing a window's panes into one glyph.
    pub(crate) fn urgency(self) -> u8 {
        match self {
            Status::Idle => 0,
            Status::Working => 1,
            Status::Waiting => 2,
            Status::Blocked => 3,
            Status::Error => 4,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Status::Idle => "idle",
            Status::Working => "working",
            Status::Waiting => "waiting",
            Status::Blocked => "blocked",
            Status::Error => "error",
        }
    }

    pub(crate) fn parse(s: &str) -> Option<Status> {
        match s {
            "idle" => Some(Status::Idle),
            "working" => Some(Status::Working),
            "waiting" => Some(Status::Waiting),
            "blocked" => Some(Status::Blocked),
            "error" => Some(Status::Error),
            _ => None,
        }
    }
}

/// One agent running underneath a session. Not a pane, so it has no address
/// and cannot be jumped to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Subagent {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) agent_type: Option<String>,
    pub(crate) since: u64,
    /// What this agent was last doing, which is the one thing only its own
    /// events can say.
    #[serde(default)]
    pub(crate) tool: Option<String>,
    /// When an event from this agent last arrived. Defaulted, and an Option
    /// rather than a plain number, because a record written before liveness
    /// was tracked would otherwise read as last seen in 1970.
    #[serde(default)]
    pub(crate) last_seen: Option<u64>,
}

impl Subagent {
    pub(crate) fn label(&self) -> &str {
        match self.agent_type.as_deref() {
            Some(t) if !t.is_empty() => t,
            _ => "agent",
        }
    }

    pub(crate) fn age_secs(&self) -> u64 {
        now().saturating_sub(self.since)
    }

    /// When this agent was last heard from. A record that has said nothing
    /// since it was written is as old as the record, not older.
    pub(crate) fn last_seen_at(&self) -> u64 {
        self.last_seen.unwrap_or(self.since)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PaneState {
    pub(crate) pane_id: String,
    pub(crate) status: Status,
    pub(crate) since: u64,
    #[serde(default)]
    pub(crate) stale: bool,
    #[serde(default)]
    pub(crate) session_id: Option<String>,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) cwd: Option<String>,
    #[serde(default)]
    pub(crate) tool: Option<String>,
    #[serde(default)]
    pub(crate) last_message: Option<String>,
    #[serde(default = "default_source")]
    pub(crate) source: String,
    /// Defaulted so that state files written before subagents were tracked
    /// still load.
    #[serde(default)]
    pub(crate) subagents: Vec<Subagent>,
    /// Which subagent asked for the permission this pane is blocked on, when
    /// it was one of them rather than the session itself.
    #[serde(default)]
    pub(crate) blocked_by: Option<String>,
}

fn default_source() -> String {
    "claude".to_string()
}

impl PaneState {
    pub(crate) fn new(pane_id: &str) -> Self {
        PaneState {
            pane_id: pane_id.to_string(),
            status: Status::Idle,
            since: now(),
            stale: false,
            session_id: None,
            title: None,
            cwd: None,
            tool: None,
            last_message: None,
            source: default_source(),
            subagents: Vec::new(),
            blocked_by: None,
        }
    }

    pub(crate) fn age_secs(&self) -> u64 {
        now().saturating_sub(self.since)
    }
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn dir() -> PathBuf {
    if let Ok(d) = std::env::var("ATC_STATE_DIR") {
        return PathBuf::from(d);
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".local/state/atc/panes")
}

/// tmux pane ids look like "%6"; keep filenames boring.
fn file_stem(pane_id: &str) -> String {
    pane_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn path_in(dir: &Path, pane_id: &str) -> PathBuf {
    dir.join(format!("{}.json", file_stem(pane_id)))
}

fn lock_path(dir: &Path, pane_id: &str) -> PathBuf {
    dir.join(format!(".{}.lock", file_stem(pane_id)))
}

/// The whole time a writer spends waiting for a pane's lock before it gives
/// its write up. A legitimate holder does one read and one write, so this is
/// generous.
const LOCK_BUDGET: Duration = Duration::from_millis(100);

/// A lock older than this was left behind by a writer that died, because
/// nothing slow is ever done while one is held.
const LOCK_STALE: Duration = Duration::from_secs(5);

/// Names each broken lock apart from every other, so that two writers which
/// break the same leaked lock cannot both think they won.
static BREAKS: AtomicU64 = AtomicU64::new(0);

/// Runs one pane's read, change and write with no other writer of that pane in
/// the middle of it.
///
/// The lock is a directory, because creating a directory is the one filesystem
/// call that fails outright if somebody got there first. Keep anything slow out
/// of `f` — tmux especially — because every other writer for this pane is
/// waiting on it.
///
/// # Errors
///
/// `Locked` when the whole budget went by with another writer holding on, and
/// whatever `f` itself gives back.
pub(crate) fn with_lock<T>(
    dir: &Path,
    pane_id: &str,
    f: impl FnOnce(&Path) -> Result<T, StateError>,
) -> Result<T, StateError> {
    fs::create_dir_all(dir).map_err(|io| StateError::Io {
        path: dir.to_path_buf(),
        io,
    })?;
    let lock = lock_path(dir, pane_id);
    let start = Instant::now();
    let mut step = 0;
    loop {
        match fs::create_dir(&lock) {
            Ok(()) => {
                let out = f(dir);
                clear_lock(dir, pane_id);
                return out;
            }
            Err(io) if io.kind() != io::ErrorKind::AlreadyExists => {
                return Err(StateError::Io { path: lock, io })
            }
            Err(_) => {}
        }
        break_if_leaked(dir, pane_id);
        let waited = start.elapsed();
        let left = LOCK_BUDGET.saturating_sub(waited);
        if left.is_zero() {
            return Err(StateError::Locked {
                pane_id: pane_id.to_string(),
                waited,
            });
        }
        std::thread::sleep(backoff(step).min(left));
        step += 1;
    }
}

/// Delays of 1, 2, 4, 8 then 16 ms, each with a random part so that two
/// writers which collided once do not collide again on the same schedule.
fn backoff(step: u32) -> Duration {
    let grown = Duration::from_millis(1u64 << step.min(4));
    let spread = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    grown + Duration::from_micros(u64::from(spread % 1_000))
}

/// Clears a lock whose writer died, in a way only one waiter can win: the
/// rename names a path of this waiter's own, so a loser finds the lock already
/// gone and keeps waiting rather than believing the lock is now its.
fn break_if_leaked(dir: &Path, pane_id: &str) {
    let lock = lock_path(dir, pane_id);
    let leaked = fs::metadata(&lock)
        .and_then(|m| m.modified())
        .is_ok_and(|held_since| held_since.elapsed().is_ok_and(|age| age >= LOCK_STALE));
    if !leaked {
        return;
    }
    let mine = dir.join(format!(
        ".{}.broken.{}.{}",
        file_stem(pane_id),
        std::process::id(),
        BREAKS.fetch_add(1, Ordering::Relaxed)
    ));
    if fs::rename(&lock, &mine).is_ok() {
        let _ = fs::remove_dir(&mine);
    }
}

fn clear_lock(dir: &Path, pane_id: &str) {
    // Nothing a caller could do about a failure here: a lock left behind is
    // broken by the next writer that waits on it.
    let _ = fs::remove_dir(lock_path(dir, pane_id));
}

pub(crate) fn load(pane_id: &str) -> Option<PaneState> {
    load_in(&dir(), pane_id)
}

pub(crate) fn load_in(dir: &Path, pane_id: &str) -> Option<PaneState> {
    let raw = fs::read_to_string(path_in(dir, pane_id)).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Writes the pane's file, which a caller does while holding the pane's lock.
/// There is deliberately no unlocked version: an unlocked read-modify-write is
/// how two writers for one pane lose each other's records.
///
/// # Errors
///
/// `Io` when the directory cannot be made, or the file cannot be written or
/// put in place.
pub(crate) fn save_in(dir: &Path, st: &PaneState) -> Result<(), StateError> {
    let path = path_in(dir, &st.pane_id);
    fs::create_dir_all(dir).map_err(|io| StateError::Io {
        path: dir.to_path_buf(),
        io,
    })?;
    let body = serde_json::to_string(st).map_err(|e| StateError::Io {
        path: path.clone(),
        io: io::Error::other(e),
    })?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        file_stem(&st.pane_id),
        std::process::id()
    ));
    fs::write(&tmp, body).map_err(|io| StateError::Io {
        path: tmp.clone(),
        io,
    })?;
    fs::rename(&tmp, &path).map_err(|io| StateError::Io { path, io })
}

/// # Errors
///
/// `Io` when the file is there and cannot be deleted.
pub(crate) fn remove(pane_id: &str) -> Result<(), StateError> {
    let d = dir();
    // A pane that is gone has no writer left to release a lock it was holding.
    clear_lock(&d, pane_id);
    remove_in(&d, pane_id)
}

/// Deletes the pane's file and leaves its lock alone, for a caller that is
/// holding that lock.
///
/// # Errors
///
/// `Io` when the file is there and cannot be deleted.
pub(crate) fn remove_in(dir: &Path, pane_id: &str) -> Result<(), StateError> {
    let path = path_in(dir, pane_id);
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(io) if io.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(io) => Err(StateError::Io { path, io }),
    }
}

/// Removes state for panes tmux no longer reports. SessionEnd covers the
/// ordinary case; this catches panes killed outright or sessions that crashed.
pub(crate) fn prune(live_pane_ids: &[String]) -> usize {
    let mut removed = 0;
    for st in all() {
        if !live_pane_ids.contains(&st.pane_id) && remove(&st.pane_id).is_ok() {
            removed += 1;
        }
    }
    removed
}

pub(crate) fn all() -> Vec<PaneState> {
    let Ok(entries) = fs::read_dir(dir()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(st) = serde_json::from_str::<PaneState>(&raw) {
                out.push(st);
            }
        }
    }
    out
}

pub(crate) fn fmt_age(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h{}m", secs / 3600, (secs % 3600) / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_file_written_before_subagents_still_loads() {
        let old = r#"{"pane_id":"%6","status":"waiting","since":1,"source":"claude"}"#;
        let st: PaneState = serde_json::from_str(old).expect("older files must still load");
        assert_eq!(st.status, Status::Waiting);
        assert!(st.subagents.is_empty());
    }

    /// A record from before liveness was tracked has said nothing since it was
    /// written, which is not the same as having last spoken in 1970.
    #[test]
    fn a_subagent_record_written_before_liveness_reads_as_current() {
        let old = r#"{"pane_id":"%6","status":"working","since":1,"source":"claude",
                      "subagents":[{"id":"a1","agent_type":"researcher","since":1}]}"#;
        let st: PaneState = serde_json::from_str(old).expect("older files must still load");
        let agent = &st.subagents[0];
        assert_eq!(agent.last_seen, None);
        assert_eq!(agent.last_seen_at(), agent.since);
        assert!(st.blocked_by.is_none());

        let just_written = Subagent {
            id: "a2".to_string(),
            agent_type: None,
            since: now(),
            tool: None,
            last_seen: None,
        };
        assert!(
            now().saturating_sub(just_written.last_seen_at()) <= 1,
            "a record that has said nothing yet is as old as the record, not 55 years"
        );
    }

    #[test]
    fn urgency_orders_blocked_above_waiting() {
        assert!(Status::Blocked.urgency() > Status::Waiting.urgency());
        assert!(Status::Error.urgency() > Status::Blocked.urgency());
        assert!(Status::Waiting.urgency() > Status::Working.urgency());
    }

    #[test]
    fn status_round_trips_through_parse() {
        for s in [
            Status::Idle,
            Status::Working,
            Status::Waiting,
            Status::Blocked,
            Status::Error,
        ] {
            assert_eq!(Status::parse(s.label()), Some(s));
        }
    }

    #[test]
    fn prune_removes_only_panes_that_are_gone() {
        let dir = std::env::temp_dir().join(format!("atc-prune-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Tests run in parallel, so this must stay the only test that touches
        // ATC_STATE_DIR.
        unsafe { std::env::set_var("ATC_STATE_DIR", &dir) };

        save_in(&dir, &PaneState::new("%1")).unwrap();
        save_in(&dir, &PaneState::new("%2")).unwrap();
        assert_eq!(all().len(), 2);

        let removed = prune(&["%1".to_string()]);
        assert_eq!(removed, 1);
        let left: Vec<String> = all().into_iter().map(|s| s.pane_id).collect();
        assert_eq!(left, vec!["%1".to_string()]);

        std::fs::remove_dir_all(&dir).ok();
        unsafe { std::env::remove_var("ATC_STATE_DIR") };
    }

    #[test]
    fn pane_id_becomes_a_safe_filename() {
        assert_eq!(file_stem("%6"), "_6");
        assert_eq!(file_stem("../etc/passwd"), "___etc_passwd");
    }

    /// A directory of this test's own, because `with_lock` is given one and so
    /// needs nothing from ATC_STATE_DIR.
    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("atc-{tag}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn add_record(dir: &Path, id: &str) -> Result<(), StateError> {
        with_lock(dir, "%1", |dir| {
            let mut st = load_in(dir, "%1").unwrap_or_else(|| PaneState::new("%1"));
            st.subagents.push(Subagent {
                id: id.to_string(),
                agent_type: None,
                since: 0,
                tool: None,
                last_seen: None,
            });
            save_in(dir, &st)
        })
    }

    /// The defect this guards is a leader pane showing an empty sub-agent list
    /// while two sub-agents were running: two writers read the same file and
    /// the second one's write threw the first one's record away.
    #[test]
    fn two_writers_at_once_both_survive() {
        let dir = scratch("two-writers");
        save_in(&dir, &PaneState::new("%1")).unwrap();

        let dir = &dir;
        std::thread::scope(|s| {
            for writer in 0..2 {
                s.spawn(move || {
                    for round in 0..50 {
                        add_record(dir, &format!("w{writer}r{round}")).unwrap();
                    }
                });
            }
        });

        let mut ids: Vec<String> = load_in(dir, "%1")
            .expect("the pane file survives being written from two threads")
            .subagents
            .into_iter()
            .map(|a| a.id)
            .collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 100, "no writer may lose another writer's record");

        // A holder that outlasts the budget: the write is given up rather than
        // landing on top of whatever that holder is writing.
        fs::create_dir(lock_path(dir, "%1")).unwrap();
        let gave_up = add_record(dir, "late").expect_err("the lock is held throughout");
        assert!(matches!(gave_up, StateError::Locked { .. }));
        assert_eq!(gave_up.failure_class(), FailureClass::Reset);

        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn a_leaked_lock_is_broken_by_exactly_one_waiter() {
        let dir = scratch("leaked-lock");
        let lock = lock_path(&dir, "%1");
        fs::create_dir(&lock).unwrap();
        let left_behind = SystemTime::now() - Duration::from_secs(30);
        fs::File::open(&lock)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(left_behind))
            .unwrap();

        let holders = AtomicU64::new(0);
        let (holders, dir) = (&holders, &dir);
        std::thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(move || {
                    with_lock(dir, "%1", |_| {
                        assert_eq!(
                            holders.fetch_add(1, Ordering::SeqCst),
                            0,
                            "a waiter that loses the break must keep waiting, not proceed"
                        );
                        std::thread::sleep(Duration::from_millis(5));
                        holders.fetch_sub(1, Ordering::SeqCst);
                        Ok(())
                    })
                    .expect("the loser acquires once the winner releases");
                });
            }
        });

        assert!(!lock.exists(), "both writers released what they held");
        fs::remove_dir_all(dir).ok();
    }

    /// The second Never line: the hook path must not fail where the session's
    /// user can see it. A write that cannot happen is kept to atc's log, and
    /// the pane keeps whatever it last said.
    #[test]
    fn a_hook_that_cannot_save_says_nothing_to_the_session() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("read-only");
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();

        let refused = save_in(&dir, &PaneState::new("%1")).expect_err("the directory is read-only");
        assert!(matches!(refused, StateError::Io { .. }));
        assert_eq!(refused.failure_class(), FailureClass::Halt);

        let through_the_lock = with_lock(&dir, "%1", |dir| save_in(dir, &PaneState::new("%1")))
            .expect_err("the whole write path is read-only");
        assert_eq!(through_the_lock.failure_class(), FailureClass::Halt);
        assert!(
            !path_in(&dir, "%1").exists(),
            "a write that failed leaves no half-written pane behind"
        );

        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_dir_all(&dir).ok();
    }
}
