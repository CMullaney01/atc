//! What `atc doctor` says about the SuperRex store, pane by pane. Every other
//! surface stays quiet about a store it could not use, so this output is the
//! only answer a person gets.
use super::store_report;
use crate::state::{PaneState, Status};
use crate::tmux::PaneInfo;
use std::fs;
use std::path::{Path, PathBuf};

const BOUND: &str = "03c9a759-ab55-4ca0-a46b-346192d27fec";
const MALFORMED: &str = "9d2f45be-1111-4222-8333-444455556666";
const NO_STORE: &str = "7ecc45be-2222-4333-8444-555566667777";

/// Two runs open and one finished, under a version atc was not written
/// against, which it reports rather than refuses.
const SNAPSHOT: &str = r#"{"version":99,
    "session":"03c9a759-ab55-4ca0-a46b-346192d27fec",
    "written_at":"2026-11-28T19:47:32.533Z",
    "jobs":[{"id":"0gp5mzfr9v","status":"planned"}],
    "runs":[{"agent_id":"a1","state":"open"},
            {"agent_id":"a2","state":"open"},
            {"agent_id":"a3","state":"done"}],
    "questions":[]}"#;

fn root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("atc-doctor-{tag}-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    fs::create_dir_all(dir.join(".rex").join("live")).expect("a scratch store directory");
    dir
}

fn store(root: &Path, session: &str, body: &str) -> PathBuf {
    let path = root
        .join(".rex")
        .join("live")
        .join(format!("{session}.json"));
    fs::write(&path, body).expect("a scratch store file");
    path
}

fn pane(id: &str, session: &str, since: u64, cwd: &Path) -> PaneState {
    let mut state = PaneState::new(id);
    state.status = Status::Working;
    state.since = since;
    state.session_id = Some(session.to_string());
    state.cwd = Some(cwd.display().to_string());
    state
}

fn info(id: &str, path: &Path) -> PaneInfo {
    PaneInfo {
        pane_id: id.to_string(),
        session: "ws".to_string(),
        window_index: 0,
        window_name: "atc".to_string(),
        pane_index: 0,
        active: false,
        window_active: false,
        session_attached: false,
        title: String::new(),
        command: "2.1.308".to_string(),
        path: path.display().to_string(),
        tty: "ttys001".to_string(),
        argv: String::new(),
    }
}

/// Four panes, four different answers, and only one of them a problem.
#[test]
fn doctor_says_what_became_of_each_panes_store() {
    let bound = root("bound");
    store(&bound, BOUND, SNAPSHOT);
    let broken = root("broken");
    let broken_file = store(&broken, MALFORMED, "not a snapshot at all");

    let fleet = vec![
        pane("%54", BOUND, 200, &bound),
        pane("%77", BOUND, 100, &bound),
        pane("%31", MALFORMED, 150, &broken),
        pane("%22", NO_STORE, 150, &bound),
    ];

    let (lines, problems) = store_report(&fleet, &[]);
    assert_eq!(
        lines,
        vec![
            "      %22 no store file, as in every repo with no 'rex init'".to_string(),
            format!(
                "WARN  %31 {} is not a store snapshot",
                broken_file.display()
            ),
            "ok    %54 store by walk, session matched, version 99 (not one atc has seen), \
             2 open run(s)"
                .to_string(),
            "      %77 store left to %54, which holds the same session".to_string(),
            "WARN  1 store file(s) could not be read or were not snapshots".to_string(),
        ]
    );
    assert_eq!(problems, 1, "only a file that is there and unusable counts");

    let without_the_broken_file: Vec<PaneState> = fleet
        .into_iter()
        .filter(|state| state.pane_id != "%31")
        .collect();
    let (lines, problems) = store_report(&without_the_broken_file, &[]);
    assert_eq!(
        problems, 0,
        "a repo that never ran 'rex init' must leave the exit code alone"
    );
    assert_eq!(
        lines.last().map(String::as_str),
        Some("ok    every store file atc found could be read")
    );
}

/// A pane's own directory is what the store is looked for from, and tmux
/// answers for a pane that has never reported one.
#[test]
fn a_pane_that_never_reported_a_directory_is_found_through_tmux() {
    let bound = root("tmux-path");
    store(&bound, BOUND, SNAPSHOT);

    let mut quiet = pane("%9", BOUND, 100, &bound);
    quiet.cwd = None;
    let mut unreported = PaneState::new("%8");
    unreported.session_id = None;

    let (lines, problems) = store_report(&[quiet, unreported], &[info("%9", &bound)]);
    assert_eq!(
        lines[0],
        "      %8 no session id reported, so no store is looked for"
    );
    assert!(
        lines[1].starts_with("ok    %9 store by walk"),
        "{}",
        lines[1]
    );
    assert_eq!(problems, 0);
}
