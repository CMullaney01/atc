//! Every test of the pane file: the shapes older files still load as, the
//! filenames pane ids become, and the lock that keeps two writers of one
//! pane from losing each other's records.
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
