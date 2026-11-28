//! The fleet row's one promise under a fleet big enough to break it: adding the
//! flight cell takes nothing away from the row that was there before.
use super::tests::{pane, st, visible};
use super::{inventory, render, Paint, RowOpts, Scope};
use crate::flight::{Flight, Freshness, Store};
use crate::state::{PaneState, Status};
use crate::tmux::PaneInfo;
use std::collections::HashMap;

/// Ten panes over three windows and two sessions, every one of them a session
/// with hook state, so the row draws a glyph for each.
fn fleet() -> (Vec<PaneState>, Vec<PaneInfo>) {
    let panes = vec![
        pane("%1", "ws", 0, "atc", 0, "2.1.308"),
        pane("%2", "ws", 0, "atc", 1, "2.1.308"),
        pane("%3", "ws", 0, "atc", 2, "2.1.308"),
        pane("%4", "ws", 1, "api", 0, "2.1.308"),
        pane("%5", "ws", 1, "api", 1, "2.1.308"),
        pane("%6", "ops", 0, "run", 0, "2.1.308"),
        pane("%7", "ops", 0, "run", 1, "2.1.308"),
        pane("%8", "ops", 0, "run", 2, "2.1.308"),
        pane("%9", "ops", 0, "run", 3, "2.1.308"),
        pane("%10", "ops", 0, "run", 4, "2.1.308"),
    ];
    let states = vec![
        st("%1", Status::Working),
        st("%2", Status::Idle),
        st("%3", Status::Working),
        st("%4", Status::Working),
        st("%5", Status::Idle),
        st("%6", Status::Waiting),
        st("%7", Status::Working),
        st("%8", Status::Blocked),
        st("%9", Status::Working),
        st("%10", Status::Idle),
    ];
    (states, panes)
}

fn flight(pane_id: &str, open_runs: usize, freshness: Freshness) -> Flight {
    Flight {
        pane_id: pane_id.to_string(),
        pane_age_secs: 30,
        store: Some(Store {
            path: std::path::PathBuf::from("/tmp/atc/.rex/live/s.json"),
            route: "walk",
            version: Some(1),
            written_at: Some("2026-11-28T19:47:32.533Z".to_string()),
            age_secs: Some(3),
            freshness,
            questions: 0,
            open_runs,
        }),
        unbound: None,
        jobs: Vec::new(),
    }
}

/// Four leaders: one open run, three with a stale snapshot, twelve with a quiet
/// one, and one leader the store says has nothing running.
fn flights() -> HashMap<String, Flight> {
    [
        flight("%1", 1, Freshness::Fresh),
        flight("%4", 3, Freshness::Stale),
        flight("%6", 12, Freshness::Quiet),
        flight("%9", 0, Freshness::Fresh),
    ]
    .into_iter()
    .map(|f| (f.pane_id.clone(), f))
    .collect()
}

fn opts(flights: Option<HashMap<String, Flight>>) -> RowOpts {
    RowOpts {
        scope: Scope::AiOnly,
        paint: Paint::Colour,
        flights,
    }
}

/// The row the revision before flights drew for this fleet, kept as bytes
/// rather than as another run of the same code, so that a cell that quietly
/// changed anything else about the row would fail here.
const BASE_ROW: &str = concat!(
    "#[fg=default]0:atc#[fg=default] ",
    "#[fg=colour19]◐#[default]#[fg=colour239]·#[default]#[fg=colour19]◐#[default]#[fg=default]",
    "  ",
    "#[fg=default]1:api#[fg=default] ",
    "#[fg=colour19]◐#[default]#[fg=colour239]·#[default]#[fg=default]",
    " #[fg=colour240]│#[fg=default] ",
    "#[fg=colour238][ops]#[fg=default] #[fg=default]0:run#[fg=default] ",
    "#[fg=colour88]●#[default]#[fg=colour19]◐#[default]#[fg=colour90]!#[default]",
    "#[fg=colour19]◐#[default]#[fg=colour239]·#[default]#[fg=default]",
);

/// V10: the row gains one cell and only one.
#[test]
fn the_fleet_row_gains_one_cell_and_only_one() {
    let (states, panes) = fleet();
    let inv = inventory(&states, &panes);

    let off = render(&inv, Some("ws"), opts(None));
    assert_eq!(off, BASE_ROW, "the switch off must leave the row untouched");

    let on = render(&inv, Some("ws"), opts(Some(flights())));
    let drawn = visible(&on);
    assert_eq!(
        drawn, "0:atc ◐¹·◐  1:api ◐³· │ [ops] 0:run ●⁺◐!◐·",
        "one cell each for the leaders with open runs, and nothing anywhere else"
    );

    let cells: String = drawn.chars().filter(|c| CELLS.contains(c)).collect();
    assert_eq!(
        cells, "¹³⁺",
        "three leaders have open runs, so the row gains three cells"
    );
    assert!(
        !drawn.contains("¹¹") && !drawn.contains("⁺⁺"),
        "no pane may gain a second cell at any count"
    );
}

/// Nine is the last count with a digit of its own, so this is where an
/// off-by-one would live.
#[test]
fn the_tenth_open_run_turns_the_cell_into_a_plus() {
    let (states, panes) = fleet();
    let inv = inventory(&states, &panes);
    let cell = |open_runs| {
        let one = flight("%1", open_runs, Freshness::Fresh);
        let row = render(
            &inv,
            Some("ws"),
            opts(Some([("%1".to_string(), one)].into_iter().collect())),
        );
        visible(&row)
            .chars()
            .filter(|c| CELLS.contains(c))
            .collect::<String>()
    };
    assert_eq!(cell(9), "⁹");
    assert_eq!(cell(10), "⁺");
    assert_eq!(cell(900), "⁺");
    assert_eq!(cell(0), "", "a leader with nothing running gains no cell");
}

/// Every character the cell can be, so a count of them is a count of cells.
const CELLS: [char; 10] = ['¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹', '⁺'];
