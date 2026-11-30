//! The scenarios the popup's third list is answerable to. Each one asserts a
//! whole drawn list, so the order of its lines, and the absence of anything
//! extra, are proved too.
use super::draw::{confirm_kill, title};
use super::fixtures::{
    flight_of, frame_of, job_json, leader, panes_in_order, popup_of, record, snapshot, stamp,
    three_open, two_jobs,
};
use super::flights::LINE_WIDTH;
use super::keys::{Mode, Scan};
use super::rows::tests::item;
use super::rows::{build_rows, selectable, Row, View};
use crate::pane::Kind;
use crate::state::Status;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[test]
fn the_flights_view_bounds_what_it_draws() {
    let flight = two_jobs();
    let items = vec![leader("codex", Status::Working, Some(flight))];
    let rows = build_rows(&items, &panes_in_order(1), View::Flights);
    let drawn = flight_text(&rows);

    let question_lines: Vec<&String> = drawn
        .iter()
        .filter(|line| line.contains("questions waiting"))
        .collect();
    assert_eq!(
        question_lines,
        vec!["    2 questions waiting"],
        "the count belongs to the flight, so it is drawn once and no entry of the list is read"
    );

    let at = |needle: &str| {
        let found: Vec<usize> = drawn
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains(needle))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            found.len(),
            1,
            "{needle} is drawn exactly once in {drawn:#?}"
        );
        found[0]
    };

    let job_a = at("job aaaa000001");
    let job_b = at("job bbbb000002");
    assert!(job_a < job_b, "the job touched most recently comes first");

    let shallow = at("engineer-root");
    let deep = at("engineer-child");
    assert_eq!(indent(&drawn[shallow]), 4);
    assert_eq!(
        indent(&drawn[deep]),
        6,
        "a run is indented by its depth and sits under the run that started it"
    );
    assert!(shallow < deep && deep < job_b, "both open runs are job A's");

    let done: Vec<&String> = drawn[deep + 1..job_b]
        .iter()
        .filter(|line| line.contains("done"))
        .collect();
    assert_eq!(
        done.len(),
        6,
        "five finished runs and the count of the rest, not eleven runs"
    );
    let ended: Vec<&str> = done[..5]
        .iter()
        .map(|line| line.split_whitespace().nth(1).unwrap())
        .collect();
    assert_eq!(
        ended,
        vec![
            "super-rex:model-low-eff\u{2026}",
            "done-2",
            "done-3",
            "done-4",
            "done-5"
        ],
        "the most recently finished first, and a run with no role reads as its agent type"
    );
    assert_eq!(done[5].trim(), "+ 6 more done");
    assert!(
        !drawn.iter().any(|l| l.contains("low-effort-low")),
        "nothing the store wrote is drawn at its own length"
    );

    assert_eq!(
        at("planner"),
        job_b + 1,
        "job B has a block of its own, below job A's, with its open run under the heading"
    );

    assert_eq!(
        selectable(&rows),
        vec![0],
        "the leader is the action target; a run has no pane address to act on"
    );
    for line in &drawn {
        assert!(
            line.chars().count() <= LINE_WIDTH,
            "{line:?} is wider than the list it goes in"
        );
    }
}

/// The second half of V14's End clause: the title's count is what `n` walks,
/// which only holds if both read the rows the cursor can land on.
#[test]
fn the_flights_title_counts_what_n_will_visit() {
    let items = vec![
        leader("leader-one", Status::Blocked, Some(two_jobs())),
        leader("alone", Status::Waiting, None),
        leader("leader-two", Status::Waiting, Some(two_jobs())),
    ];
    let mut popup = popup_of(items, panes_in_order(3), View::Flights);

    let rows = build_rows(&popup.items, &popup.order, View::Flights);
    let spoken = title(&frame_of(&popup, &rows));
    assert!(
        spoken.contains("2 need you"),
        "a pane with no flight has no row here, so it is not one of them: {spoken}"
    );
    assert!(
        spoken.contains("2 flight(s), 6 agent(s) open"),
        "the title says what the list holds: {spoken}"
    );

    popup.point_at_what_most_needs_you();
    let mut visited = vec![popup.selected_pane().unwrap()];
    for _ in 0..2 {
        popup.point_at_next_needing_you(Scan::Forwards);
        visited.push(popup.selected_pane().unwrap());
    }
    assert_eq!(
        visited,
        vec!["%leader-one", "%leader-two", "%leader-one"],
        "n visits the two the title counted, and wraps"
    );
}

#[test]
fn killing_a_leader_says_how_many_agents_go_with_it() {
    let fresh = leader("codex", Status::Working, Some(three_open(5, 60)));
    assert_eq!(
        confirm_kill(Some(&fresh)),
        " kill ws:0.0 and 3 agents?  y / any other key to cancel"
    );

    let stale = leader("codex", Status::Working, Some(three_open(600, 60)));
    assert_eq!(
        confirm_kill(Some(&stale)),
        " kill ws:0.0 and 3 agents (last known)?  y / any other key to cancel",
        "an old snapshot still knows the count; what it loses is the right to call it now"
    );

    let quiet = leader("codex", Status::Waiting, Some(three_open(3_600, 3_600)));
    assert_eq!(
        confirm_kill(Some(&quiet)),
        " kill ws:0.0 and 3 agents (last known)?  y / any other key to cancel"
    );

    let plain = leader("codex", Status::Working, None);
    assert_eq!(
        confirm_kill(Some(&plain)),
        " kill ws:0.0?  y / any other key to cancel",
        "most panes are not flights, and this key says exactly what it used to on them"
    );
}

#[test]
fn one_question_is_counted_in_the_singular() {
    let flight = flight_of(&snapshot(5, "[]", "[]", 1), 60, &[]);
    let items = vec![leader("codex", Status::Working, Some(flight))];
    let rows = build_rows(&items, &panes_in_order(1), View::Flights);
    assert_eq!(flight_text(&rows), vec!["    1 question waiting"]);
}

/// A pane with no agents under it has nothing to steer, so it is not in this
/// list at all — which is what makes the list the one place every row is a
/// leader.
#[test]
fn only_a_pane_with_a_flight_has_a_row_here() {
    let items = vec![
        leader("codex", Status::Working, None),
        item("zsh", Kind::Shell, 0),
        leader("claude", Status::Working, Some(three_open(5, 60))),
    ];
    let rows = build_rows(&items, &panes_in_order(3), View::Flights);
    assert_eq!(selectable(&rows), vec![2]);
}

/// Where the cursor lands on the way in: on the pane you were already looking
/// at when it has a flight, on whatever most wants you when it has not, and on
/// the first flight when nothing wants you at all.
#[test]
fn entering_the_flights_list_lands_on_a_pane_that_has_one() {
    let items = vec![
        leader("plain", Status::Working, None),
        leader("busy", Status::Working, Some(three_open(5, 60))),
        leader("asking", Status::Blocked, Some(three_open(5, 60))),
    ];
    let mut popup = popup_of(items, panes_in_order(3), View::Agents);

    popup.point_at("%busy");
    popup.switch_flights();
    assert_eq!(
        popup.selected_pane().as_deref(),
        Some("%busy"),
        "the pane you were on has a flight, so the cursor stays with it"
    );

    popup.switch_flights();
    popup.point_at("%plain");
    popup.switch_flights();
    assert_eq!(
        popup.selected_pane().as_deref(),
        Some("%asking"),
        "a pane with no flight has no row here, so the cursor takes what most wants you"
    );

    popup.items[2].status = Some(Status::Working);
    popup.switch_flights();
    popup.point_at("%plain");
    popup.switch_flights();
    assert_eq!(
        popup.selected_pane().as_deref(),
        Some("%busy"),
        "with nothing waiting on anyone, the first flight"
    );
}

/// A run has no address of its own, so the only thing a message can be sent to
/// from inside a flight is the leader that owns it.
#[test]
fn a_prompt_from_the_flights_list_goes_to_the_leader() {
    let items = vec![leader("codex", Status::Working, Some(two_jobs()))];
    let mut popup = popup_of(items, panes_in_order(1), View::Flights);
    popup.cursor = 0;

    assert!(popup.on_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE)));
    assert!(matches!(popup.mode, Mode::Prompt(_)));
    assert_eq!(popup.selected_pane().as_deref(), Some("%codex"));
}

#[test]
fn tab_leaves_the_flights_list_for_the_one_it_was_opened_from() {
    let items = vec![leader("codex", Status::Blocked, Some(three_open(5, 60)))];
    let mut popup = popup_of(items, panes_in_order(1), View::Agents);

    popup.switch_view();
    assert_eq!(popup.view, View::Tree);
    popup.switch_flights();
    assert_eq!(popup.view, View::Flights);
    popup.switch_view();
    assert_eq!(
        popup.view,
        View::Tree,
        "tab goes back to the list the flights list was opened from"
    );

    popup.switch_flights();
    popup.switch_flights();
    assert_eq!(popup.view, View::Tree, "f is also the way out");

    popup.switch_view();
    assert_eq!(popup.view, View::Agents, "tab still toggles the two lists");
    popup.switch_flights();
    popup.switch_view();
    assert_eq!(popup.view, View::Agents);
}

/// The store knows what a pane's own events cannot: what an agent was for and
/// what it cost. The tree list's own rows are where that shows.
#[test]
fn a_tracked_agent_says_more_once_a_store_is_bound() {
    let runs = format!(
        r#"[{{"agent_id":"a0","job":"aaaa000001","parent":"main","depth":1,"role":"engineer-root",
              "task":"T7","state":"open","started_at":"{}","spent_nano":971604750}}]"#,
        stamp(400)
    );
    let flight = flight_of(
        &snapshot(5, &format!("[{}]", job_json("aaaa000001", 30)), &runs, 0),
        60,
        &[record("a0", "Explore", 400)],
    );
    let bound = leader("codex", Status::Working, Some(flight));
    let detail = bound
        .flight()
        .unwrap()
        .rows()
        .next()
        .map(super::flights::agent_detail)
        .unwrap();
    assert_eq!(detail, " \u{b7} open \u{b7} T7 \u{b7} $0.97");

    let plain = leader("codex", Status::Working, None);
    assert!(plain.agent_detail("a0").is_none());
}

fn flight_text(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .filter_map(|row| match row {
            Row::Flight(line) => Some(line.text.clone()),
            _ => None,
        })
        .collect()
}

fn indent(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ').count()
}
