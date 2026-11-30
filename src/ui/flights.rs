//! The flights list: a leader's jobs and the agents under each one. Every line
//! is composed here, because what it says comes from another tool's file rather
//! than from a pane, and because nothing in it may push the list wider than the
//! leader rows above it.
use super::rows::{crop, FlightLine, Item, Row, Tone};
use crate::flight::{ConfirmedBy, Flight, JobBlock, Row as AgentRow};
use crate::state;

/// At most this many finished agents under one job. The store's run list only
/// grows and nothing is ever removed from it, so a job that has been running
/// all morning would otherwise fill the list with work already done.
const DONE_SHOWN: usize = 5;

/// How wide a line may be. A leader row's own columns come to sixty with the
/// repository name after them, so a flight line held to this never widens the
/// list it sits in.
pub(super) const LINE_WIDTH: usize = 80;

/// How deep an agent may be before its line stops being pushed further right.
/// A depth comes from another tool's file, and an indent that grew with it
/// without a limit would push the line off the side of the list.
const DEEPEST_INDENT: u32 = 6;

/// Every flight leader, each with its jobs under it. A leader is the only line
/// the cursor can land on: a run has no pane address, so jumping to or killing
/// one would mean nothing.
pub(crate) fn flight_rows(items: &[Item]) -> Vec<Row> {
    let mut out = Vec::new();
    for (at, item) in items.iter().enumerate() {
        let Some(flight) = item.flight() else {
            continue;
        };
        out.push(Row::Pane(at));
        out.extend(lines_of(flight).into_iter().map(Row::Flight));
    }
    out
}

/// How many agents the store says are running across every flight on show.
pub(crate) fn open_runs(items: &[Item]) -> usize {
    items
        .iter()
        .filter_map(Item::flight)
        .map(Flight::open_runs)
        .sum()
}

/// What the store adds to a line the pane's own events already carry: what the
/// agent is for, and what it has cost.
pub(crate) fn agent_detail(row: &AgentRow) -> String {
    let mut out = format!(" · {}", doing(row));
    if let Some(task) = &row.task {
        out.push_str(&format!(" · {}", crop(task, 8)));
    }
    if let Some(spend) = &row.spend {
        out.push_str(&format!(" · {spend}"));
    }
    crop(&out, 32)
}

fn lines_of(flight: &Flight) -> Vec<FlightLine> {
    let mut lines = Vec::new();
    if let Some(waiting) = questions(flight) {
        lines.push(aside(waiting));
    }
    for job in &flight.jobs {
        lines.push(heading(job));
        lines.extend(job.rows.iter().filter(|row| row.open).map(run_line));
        lines.extend(newest_done(job).into_iter().map(run_line));
        if let Some(rest) = job.done_runs().checked_sub(DONE_SHOWN).filter(|n| *n > 0) {
            lines.push(aside(format!("+ {rest} more done")));
        }
        if let Some(summary) = spend_line(job) {
            lines.push(aside(summary));
        }
    }
    lines
}

/// Drawn once for the whole flight: the store keeps its questions beside the
/// jobs rather than inside one, and no entry of that list is ever read.
fn questions(flight: &Flight) -> Option<String> {
    match flight.questions() {
        0 => None,
        1 => Some("1 question waiting".to_string()),
        many => Some(format!("{many} questions waiting")),
    }
}

fn heading(job: &JobBlock) -> FlightLine {
    let mut text = format!("  {}", job.heading());
    if let Some(status) = &job.status {
        text.push_str(&format!(" · {status}"));
    }
    if let Some(request) = &job.request {
        text.push_str(&format!(" · {}", crop(request, 40)));
    }
    line(Tone::Heading, text)
}

/// The finished agents worth the room, most recently finished first. An age is
/// counted from the end, so the smallest of them is the one that ended last.
fn newest_done(job: &JobBlock) -> Vec<&AgentRow> {
    let mut done: Vec<&AgentRow> = job.rows.iter().filter(|row| !row.open).collect();
    done.sort_by_key(|row| row.ended_secs.unwrap_or(u64::MAX));
    done.truncate(DONE_SHOWN);
    done
}

fn run_line(row: &AgentRow) -> FlightLine {
    let depth = row.depth.clamp(1, DEEPEST_INDENT);
    let indent = 4 + 2 * usize::try_from(depth - 1).unwrap_or(0);
    let mut text = format!(
        "{:indent$}\u{2442} {:<24} {:<6} {:<12} {:>5}",
        "",
        crop(&row.label, 24),
        row.task.as_deref().map(|t| crop(t, 6)).unwrap_or_default(),
        doing(row),
        age(row),
    );
    if let Some(spend) = &row.spend {
        text.push_str(&format!(" {spend:>7}"));
    }
    if let Some(note) = &row.note {
        text.push_str(&format!(" · {note}"));
    }
    line(Tone::Agent, text)
}

/// What this agent is doing, from whichever source owns that fact. A conflict
/// is named as one rather than settled here.
fn doing(row: &AgentRow) -> String {
    if row.confirmed_by == ConfirmedBy::Disputed {
        return "disputed".to_string();
    }
    if row.open {
        return match &row.tool {
            Some(tool) => crop(tool, 12),
            None => "open".to_string(),
        };
    }
    let done = match &row.end_reason {
        Some(reason) => format!("done/{reason}"),
        None => "done".to_string(),
    };
    crop(&done, 12)
}

/// How long the agent has been going, or how long ago it stopped.
fn age(row: &AgentRow) -> String {
    let secs = if row.open {
        row.age_secs
    } else {
        row.ended_secs
    };
    secs.map(state::fmt_age).unwrap_or_default()
}

/// The job itself says whether its limit is worth the width, so all this has
/// to do is put what it was given on a line.
fn spend_line(job: &JobBlock) -> Option<String> {
    let spend = job.spend.as_ref()?;
    Some(match &job.limit {
        Some(limit) => format!("spend {spend} of {limit}"),
        None => format!("spend {spend}"),
    })
}

fn aside(text: String) -> FlightLine {
    line(Tone::Aside, format!("    {text}"))
}

fn line(tone: Tone, text: String) -> FlightLine {
    FlightLine {
        text: crop(text.trim_end(), LINE_WIDTH),
        tone,
    }
}
