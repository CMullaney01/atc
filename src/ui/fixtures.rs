//! The flights the popup's scenarios are run against: one store snapshot each,
//! joined to a leader pane exactly as a reload joins them.
use super::draw::{Frame, Preview};
use super::keys::Mode;
use super::rows::tests::item;
use super::rows::{selectable, Item, Row, View};
use super::Popup;
use crate::bar::TreeRow;
use crate::flight::{self, Flight};
use crate::pane::Kind;
use crate::rex::{Route, Snapshot};
use crate::state::{self, PaneState, Status, Subagent};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

const SESSION: &str = "03c9a759-ab55-4ca0-a46b-346192d27fec";

/// One flight with two jobs: the first holding two open runs and eleven
/// finished ones, the second holding one open run of its own.
pub(super) fn two_jobs() -> Flight {
    let open = format!(
        r#"{{"agent_id":"a0","job":"aaaa000001","parent":"main","depth":1,"role":"engineer-root",
             "state":"open","started_at":"{}"}},
           {{"agent_id":"a1","job":"aaaa000001","parent":"a0","depth":2,"role":"engineer-child",
             "state":"open","started_at":"{}"}},
           {{"agent_id":"b0","job":"bbbb000002","parent":"main","depth":1,"role":"planner",
             "state":"open","started_at":"{}"}}"#,
        stamp(400),
        stamp(300),
        stamp(90)
    );
    let null_role = format!(
        r#"{{"agent_id":"d1","job":"aaaa000001","parent":"main","depth":1,"role":null,
             "agent_type":"super-rex:model-low-effort-low","state":"done","end_reason":"answer",
             "started_at":"{}","ended_at":"{}"}}"#,
        stamp(400),
        stamp(100)
    );
    let rest: Vec<String> = (2u64..=11)
        .map(|n| {
            format!(
                r#"{{"agent_id":"d{n}","job":"aaaa000001","parent":"main","depth":1,
                     "role":"done-{n}","state":"done","started_at":"{}","ended_at":"{}"}}"#,
                stamp(1_200),
                stamp(100 * n)
            )
        })
        .collect();
    let runs = format!("[{open},{null_role},{}]", rest.join(","));
    let jobs = format!(
        "[{},{}]",
        job_json("aaaa000001", 30),
        job_json("bbbb000002", 600)
    );
    flight_of(&snapshot(5, &jobs, &runs, 2), 60, &[])
}

/// A flight with three agents running, as V9's leader has.
pub(super) fn three_open(written_ago: u64, pane_age: u64) -> Flight {
    let runs: Vec<String> = (0..3)
        .map(|n| {
            format!(
                r#"{{"agent_id":"a{n}","job":"aaaa000001","parent":"main","depth":1,
                     "role":"engineer-{n}","state":"open","started_at":"{}"}}"#,
                stamp(200)
            )
        })
        .collect();
    flight_of(
        &snapshot(
            written_ago,
            &format!("[{}]", job_json("aaaa000001", 30)),
            &format!("[{}]", runs.join(",")),
            0,
        ),
        pane_age,
        &[],
    )
}

pub(super) fn job_json(id: &str, updated_ago: u64) -> String {
    format!(
        r#"{{"id":"{id}","status":"planned","request":"Execute the plan","updated_at":"{}",
            "spent_nano":7447042050,"limit_nano":100000000000000}}"#,
        stamp(updated_ago)
    )
}

pub(super) fn snapshot(written_ago: u64, jobs: &str, runs: &str, questions: usize) -> Snapshot {
    Snapshot {
        path: PathBuf::from("/repo/.rex/live/session.json"),
        route: Route::Walk,
        version: Some(1),
        session: SESSION.to_string(),
        written_at: Some(stamp(written_ago)),
        jobs: serde_json::from_str(jobs).expect("the jobs of the fixture"),
        runs: serde_json::from_str(runs).expect("the runs of the fixture"),
        questions,
    }
}

pub(super) fn flight_of(snapshot: &Snapshot, pane_age: u64, records: &[Subagent]) -> Flight {
    let mut pane = PaneState::new("%54");
    pane.since = state::now() - pane_age;
    pane.session_id = Some(SESSION.to_string());
    pane.subagents = records.to_vec();
    flight::of(&pane, Ok(snapshot))
}

pub(super) fn record(id: &str, agent_type: &str, since_ago: u64) -> Subagent {
    Subagent {
        id: id.to_string(),
        agent_type: Some(agent_type.to_string()),
        since: state::now() - since_ago,
        tool: None,
        last_seen: Some(state::now() - since_ago),
    }
}

pub(super) fn leader(title: &str, status: Status, flight: Option<Flight>) -> Item {
    let mut it = item(title, Kind::Session, 0);
    it.status = Some(status);
    it.flight = flight;
    it
}

pub(super) fn panes_in_order(count: usize) -> Vec<TreeRow> {
    let mut rows = vec![
        TreeRow::Session("ws".to_string()),
        TreeRow::Window {
            index: 0,
            name: "editor".to_string(),
        },
    ];
    rows.extend((0..count).map(TreeRow::Pane));
    rows
}

pub(super) fn popup_of(items: Vec<Item>, order: Vec<TreeRow>, view: View) -> Popup {
    let ai_count = items.iter().filter(|i| i.kind.is_ai()).count();
    Popup {
        items,
        order,
        ai_count,
        cursor: 0,
        offset: 0,
        view,
        last_pair: View::Agents,
        mode: Mode::Browse,
        preview: Preview::blank(),
        cache: HashMap::new(),
        last_refresh: Instant::now(),
        jump: None,
    }
}

pub(super) fn frame_of<'a>(popup: &'a Popup, rows: &'a [Row]) -> Frame<'a> {
    Frame {
        items: &popup.items,
        rows,
        chosen: selectable(rows).first().copied(),
        ai_count: popup.ai_count,
        view: popup.view,
        tab_to: popup.last_pair,
        mode: &popup.mode,
        preview: &popup.preview,
    }
}

/// The store writes RFC 3339, so a fixture that wants an age has to write one
/// too. Counting up from 1970 is slow and completely clear, which is what a
/// fixture wants.
pub(super) fn stamp(secs_ago: u64) -> String {
    let at = state::now() - secs_ago;
    let (mut days, rest) = (at / 86_400, at % 86_400);
    let mut year = 1970;
    while days >= year_len(year) {
        days -= year_len(year);
        year += 1;
    }
    let mut month = 1;
    while days >= month_len(month, year) {
        days -= month_len(month, year);
        month += 1;
    }
    format!(
        "{year:04}-{month:02}-{:02}T{:02}:{:02}:{:02}Z",
        days + 1,
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

pub(super) fn year_len(year: u64) -> u64 {
    if leap(year) {
        366
    } else {
        365
    }
}

pub(super) fn month_len(month: u64, year: u64) -> u64 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

pub(super) fn leap(year: u64) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}
