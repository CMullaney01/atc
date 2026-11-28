//! The scenarios the join is answerable to, each one asserting a whole drawn
//! value so that order, and the absence of anything extra, are proved too.
use super::{of, ConfirmedBy, Flight, Freshness, JobBlock, Row};
use crate::hook::{self, HookInput, Outcome};
use crate::rex::{Route, Snapshot, StoreError};
use crate::state::{self, FailureClass, PaneState, Status, Subagent};
use std::path::{Path, PathBuf};

const SESSION: &str = "03c9a759-ab55-4ca0-a46b-346192d27fec";
const STORE: &str = "/repo/.rex/live/03c9a759-ab55-4ca0-a46b-346192d27fec.json";

fn leader(pane_id: &str, status: Status, since_ago: u64) -> PaneState {
    let mut pane = PaneState::new(pane_id);
    pane.status = status;
    pane.since = state::now() - since_ago;
    pane.session_id = Some(SESSION.to_string());
    pane
}

fn record(id: &str, agent_type: &str, since_ago: u64, last_seen_ago: u64) -> Subagent {
    Subagent {
        id: id.to_string(),
        agent_type: Some(agent_type.to_string()),
        since: state::now() - since_ago,
        tool: None,
        last_seen: Some(state::now() - last_seen_ago),
    }
}

fn snapshot(written_ago: u64, jobs: &str, runs: &str) -> Snapshot {
    Snapshot {
        path: PathBuf::from(STORE),
        route: Route::Walk,
        version: Some(1),
        session: SESSION.to_string(),
        written_at: Some(stamp(written_ago)),
        jobs: serde_json::from_str(jobs).expect("the jobs of the fixture"),
        runs: serde_json::from_str(runs).expect("the runs of the fixture"),
        questions: 0,
    }
}

/// The store writes RFC 3339, so a fixture that wants an age has to write
/// one too. Howard Hinnant's civil-from-days, the other way round from the
/// reader in the store module.
fn stamp(secs_ago: u64) -> String {
    let at = state::now() - secs_ago;
    let (days, rest) = (i64::try_from(at / 86_400).unwrap(), at % 86_400);
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

fn ids(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|r| r.id.as_str()).collect()
}

fn row_of<'a>(flight: &'a Flight, id: &str) -> &'a Row {
    let found: Vec<&Row> = flight.rows().filter(|r| r.id == id).collect();
    assert_eq!(found.len(), 1, "{id} is drawn exactly once");
    found[0]
}

/// Ages are read off the wall clock at two moments, so a fixture asking for
/// three seconds can be answered with four.
fn about(age: Option<u64>, wanted: u64) {
    let age = age.expect("an age");
    assert!(
        (wanted..=wanted + 1).contains(&age),
        "expected about {wanted}s, got {age}s"
    );
}

#[test]
fn a_leader_with_two_jobs_draws_both_under_one_flight() {
    let mut pane = leader("%54", Status::Working, 120);
    pane.subagents
        .push(record("a3706981613c80485", "engineer", 100, 10));
    let jobs = format!(
        r#"[{{"id":"0gp5mzfr9v","status":"planned","updated_at":"{}",
              "spent_nano":7447042050,"limit_nano":100000000000000}},
            {{"id":"7b22kk10zz","status":"planned","updated_at":"{}","spent_nano":745801250,
              "limit_nano":2000000000}}]"#,
        stamp(30),
        stamp(300)
    );
    let runs = format!(
        r#"[{{"agent_id":"a3706981613c80485","job":"0gp5mzfr9v","parent":"main","depth":1,
              "role":"engineer-join","task":"T5","state":"open","started_at":"{}",
              "spent_nano":971604750}},
            {{"agent_id":"aad9024f20ab1671b","job":"0gp5mzfr9v","parent":"a3706981613c80485",
              "depth":2,"role":"engineer-sources","state":"open","started_at":"{}"}},
            {{"agent_id":"a7ad17e4df232b9df","job":"0gp5mzfr9v","parent":"main","depth":1,
              "role":null,"task":"T9","agent_type":"super-rex:model-low-effort-low",
              "state":"done","end_reason":"answer","started_at":"{}","ended_at":"{}"}},
            {{"agent_id":"b1c2d3e4f5a6b7c8d","job":"7b22kk10zz","parent":"main","depth":1,
              "role":"planner","state":"open","started_at":"{}"}}]"#,
        stamp(100),
        stamp(50),
        stamp(300),
        stamp(200),
        stamp(20)
    );
    let snapshot = snapshot(3, &jobs, &runs);

    let flight = of(&pane, Ok(&snapshot));

    assert!(flight.bound());
    assert_eq!(flight.freshness(), Some(Freshness::Fresh));
    assert_eq!(flight.failure_class(), None);
    about(flight.store.as_ref().unwrap().age_secs, 3);

    let headings: Vec<String> = flight.jobs.iter().map(JobBlock::heading).collect();
    assert_eq!(headings, ["job 0gp5mzfr9v", "job 7b22kk10zz"]);
    for block in &flight.jobs {
        assert_eq!(block.status.as_deref(), Some("running"));
        assert_eq!(block.stored_status.as_deref(), Some("planned"));
    }
    assert_eq!(flight.jobs[0].spend.as_deref(), Some("$7.45"));
    assert_eq!(
        flight.jobs[0].limit, None,
        "$100,000 against $7.45 spent says nothing"
    );
    assert_eq!(flight.jobs[1].limit.as_deref(), Some("$2.00"));

    assert_eq!(
        ids(&flight.jobs[0].rows),
        [
            "a3706981613c80485",
            "aad9024f20ab1671b",
            "a7ad17e4df232b9df"
        ],
        "the tree first, open before done"
    );
    let parent = row_of(&flight, "a3706981613c80485");
    assert_eq!(parent.depth, 1);
    assert_eq!(parent.confirmed_by, ConfirmedBy::Both);
    assert_eq!(parent.spend.as_deref(), Some("$0.97"));
    about(parent.last_seen_secs, 10);
    let child = row_of(&flight, "aad9024f20ab1671b");
    assert_eq!(child.depth, 2);
    assert_eq!(child.parent.as_deref(), Some("a3706981613c80485"));
    assert_eq!(child.confirmed_by, ConfirmedBy::Store);
    assert_eq!(child.last_seen_secs, None);

    let done = row_of(&flight, "a7ad17e4df232b9df");
    assert_eq!(done.label, "super-rex:model-low-effort-low");
    assert_eq!(done.task.as_deref(), Some("T9"));
    assert!(!done.open);
    assert_eq!(done.state.as_deref(), Some("done"));

    assert_eq!(
        flight.open_runs(),
        3,
        "three of the four runs are open, and only open runs are counted"
    );
    assert_eq!(flight.rows().count(), 4, "no run is drawn twice");
    assert_eq!(pane.status, Status::Working);
    assert!(
        !Path::new(STORE).exists(),
        "the join reads and writes no file at all"
    );
}

#[test]
fn a_pane_in_a_repo_with_no_store_shows_its_hook_records() {
    let mut pane = leader("%22", Status::Working, 300);
    pane.session_id = Some("7ecc45be-1111-2222-3333-444455556666".to_string());
    pane.subagents.push(record("x1", "Explore", 30, 30));
    let absent = StoreError::Absent {
        session: "7ecc45be-1111-2222-3333-444455556666".to_string(),
    };
    assert_eq!(absent.failure_class(), FailureClass::Reject);

    let flight = of(&pane, Err(&absent));

    assert!(!flight.bound());
    assert_eq!(flight.reason(), None, "most panes are not flights");
    assert_eq!(flight.failure_class(), Some(FailureClass::Reject));
    assert_eq!(flight.note(), None);
    assert!(flight.jobs.iter().all(|block| block.id.is_none()));

    let rows: Vec<&Row> = flight.rows().collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "Explore");
    assert_eq!(rows[0].confirmed_by, ConfirmedBy::Hook);
    about(rows[0].age_secs, 30);
    assert_eq!(rows[0].note, None);
    assert!(!rows[0].last_known);

    assert_eq!(flight.open_runs(), 0, "no cell on the row");
    assert!(!pane.stale);
}

#[test]
fn a_quiet_parent_is_not_called_dead_and_nothing_is_deleted() {
    let mut pane = leader("%54", Status::Working, 60 * 60);
    pane.subagents = vec![
        record("p", "engineer", 60 * 60, 40 * 60),
        record("c", "researcher", 30 * 60, 10),
        record("d", "reviewer", 50 * 60, 20 * 60),
        record("e", "Explore", 6 * 60 * 60, 5 * 60 * 60),
    ];
    let jobs = format!(
        r#"[{{"id":"0gp5mzfr9v","status":"planned","updated_at":"{}"}}]"#,
        stamp(30)
    );
    let runs = format!(
        r#"[{{"agent_id":"p","job":"0gp5mzfr9v","parent":"main","depth":1,"role":"engineer",
              "state":"open","started_at":"{}"}},
            {{"agent_id":"c","job":"0gp5mzfr9v","parent":"p","depth":2,"role":"researcher",
              "state":"open","started_at":"{}"}},
            {{"agent_id":"d","job":"0gp5mzfr9v","parent":"main","depth":1,"role":"reviewer",
              "state":"done","end_reason":"answer","started_at":"{}","ended_at":"{}"}}]"#,
        stamp(50 * 60),
        stamp(30 * 60),
        stamp(55 * 60),
        stamp(9 * 60)
    );
    let snapshot = snapshot(3, &jobs, &runs);

    let flight = of(&pane, Ok(&snapshot));

    let parent = row_of(&flight, "p");
    assert_eq!(parent.confirmed_by, ConfirmedBy::Both);
    assert_eq!(
        parent.note, None,
        "a parent with a working child is quiet for a reason"
    );
    assert!(!parent.last_known);

    let child = row_of(&flight, "c");
    assert_eq!(child.confirmed_by, ConfirmedBy::Both);
    assert_eq!(child.parent.as_deref(), Some("p"));
    assert_eq!(child.note, None);

    let done = row_of(&flight, "d");
    assert_eq!(done.state.as_deref(), Some("done"));
    assert_eq!(
        done.confirmed_by,
        ConfirmedBy::Store,
        "the store owns a finished run's state"
    );

    let loose = row_of(&flight, "e");
    assert_eq!(loose.confirmed_by, ConfirmedBy::Hook);
    assert_eq!(loose.note.as_deref(), Some("last seen 5h"));
    assert!(loose.last_known);

    assert_eq!(ids(&flight.jobs[0].rows), ["p", "c", "d"]);
    assert_eq!(flight.rows().count(), 4, "four rows, no duplicates");
    assert_eq!(pane.subagents.len(), 4, "no record is removed, ever");

    // The same run with the record heard from after the end is the one
    // real conflict, and it is said rather than resolved.
    let mut disputing = pane.clone();
    disputing.subagents[2] = record("d", "reviewer", 50 * 60, 2 * 60);
    let flight = of(&disputing, Ok(&snapshot));
    let done = row_of(&flight, "d");
    assert_eq!(done.confirmed_by, ConfirmedBy::Disputed);
    assert_eq!(done.end_reason.as_deref(), Some("answer"));
    assert_eq!(done.note.as_deref(), Some("last seen 2m"));
}

#[test]
fn a_turn_boundary_clear_does_not_lose_a_tree_the_store_still_holds() {
    let mut pane = leader("%54", Status::Working, 120);
    pane.subagents
        .push(record("a3706981613c80485", "engineer", 100, 10));
    let jobs = format!(
        r#"[{{"id":"0gp5mzfr9v","status":"running","updated_at":"{}"}}]"#,
        stamp(30)
    );
    let runs = format!(
        r#"[{{"agent_id":"a3706981613c80485","job":"0gp5mzfr9v","parent":"main","depth":1,
              "role":"engineer-join","state":"open","started_at":"{}"}},
            {{"agent_id":"aad9024f20ab1671b","job":"0gp5mzfr9v","parent":"a3706981613c80485",
              "depth":2,"role":"engineer-sources","state":"open","started_at":"{}"}}]"#,
        stamp(100),
        stamp(50)
    );
    let snapshot = snapshot(3, &jobs, &runs);

    let cleared = match hook::apply(
        "UserPromptSubmit",
        None,
        &HookInput::default(),
        "%54",
        Some(pane.clone()),
    ) {
        Outcome::Update(st) => *st,
        other => panic!("a turn boundary writes the pane, got {other:?}"),
    };
    assert!(cleared.subagents.is_empty());
    assert_eq!(cleared.status, Status::Working);

    let flight = of(&cleared, Ok(&snapshot));

    assert!(flight.bound());
    assert_eq!(flight.freshness(), Some(Freshness::Fresh));
    assert_eq!(flight.open_runs(), 2);
    assert_eq!(
        ids(&flight.jobs[0].rows),
        ["a3706981613c80485", "aad9024f20ab1671b"]
    );
    for row in flight.rows() {
        assert_eq!(row.confirmed_by, ConfirmedBy::Store);
        assert!(row.open);
        assert_eq!(row.last_seen_secs, None);
        assert_eq!(row.note, None);
    }
    assert_eq!(
        flight.jobs.len(),
        1,
        "the empty list of the pane is drawn nowhere"
    );
}

#[test]
fn a_stale_snapshot_still_counts_its_open_runs_and_shows_its_age() {
    let mut pane = leader("%54", Status::Working, 120);
    pane.subagents
        .push(record("a3706981613c80485", "engineer", 100, 10));
    let jobs = format!(
        r#"[{{"id":"0gp5mzfr9v","status":"planned","updated_at":"{}"}}]"#,
        stamp(20 * 60)
    );
    let runs = format!(
        r#"[{{"agent_id":"a3706981613c80485","job":"0gp5mzfr9v","parent":"main","depth":1,
              "role":"engineer-join","state":"open","started_at":"{}"}},
            {{"agent_id":"aad9024f20ab1671b","job":"0gp5mzfr9v","parent":"a3706981613c80485",
              "depth":2,"role":"engineer-sources","state":"open","started_at":"{}"}}]"#,
        stamp(100),
        stamp(50)
    );

    let flight = of(&pane, Ok(&snapshot(20 * 60, &jobs, &runs)));

    assert_eq!(flight.freshness(), Some(Freshness::Stale));
    assert_eq!(flight.failure_class(), Some(FailureClass::Reject));
    about(flight.store.as_ref().unwrap().age_secs, 20 * 60);
    assert_eq!(flight.note().as_deref(), Some("snapshot 20m old"));
    assert_eq!(flight.open_runs(), 2, "an old file does not take the count");
    assert_eq!(flight.rows().filter(|r| r.open).count(), 2);
    assert!(
        !flight.liveness_trusted(),
        "nothing here may be read as happening now"
    );
    assert!(!flight.last_known());
}

#[test]
fn a_flight_whose_sources_have_both_gone_quiet_is_last_known_only() {
    let mut pane = leader("%23", Status::Waiting, 23 * 86_400);
    pane.stale = true;
    pane.subagents.push(record(
        "a1b2c3d4e5f6a7b8c",
        "engineer",
        23 * 86_400,
        23 * 86_400,
    ));
    let jobs = format!(
        r#"[{{"id":"0gp5mzfr9v","status":"planned","updated_at":"{}"}}]"#,
        stamp(2 * 3600)
    );
    let runs = format!(
        r#"[{{"agent_id":"a1b2c3d4e5f6a7b8c","job":"0gp5mzfr9v","parent":"main","depth":1,
              "role":"engineer-join","state":"open","started_at":"{}"}}]"#,
        stamp(23 * 86_400)
    );

    let flight = of(&pane, Ok(&snapshot(2 * 3600, &jobs, &runs)));

    assert_eq!(flight.freshness(), Some(Freshness::Quiet));
    assert_eq!(flight.failure_class(), Some(FailureClass::Halt));
    about(Some(flight.pane_age_secs), 23 * 86_400);
    assert_eq!(
        flight.note().as_deref(),
        Some("last known · pane 23d · snapshot 2h")
    );
    assert!(flight.last_known());
    assert!(
        !flight.liveness_trusted(),
        "no liveness-dependent action is offered"
    );
    assert_eq!(flight.open_runs(), 1, "the open run is still counted");
    assert_eq!(pane.status, Status::Waiting);
    assert!(pane.stale);
    assert_eq!(pane.subagents.len(), 1, "nothing is pruned");
    assert!(!Path::new(STORE).exists(), "no file is written");
}
