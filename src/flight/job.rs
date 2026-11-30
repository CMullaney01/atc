//! One session can hold several jobs, so this is which agent belongs to which
//! job, in what order they are drawn under it, and what the job has spent.
use super::row::{self, Row};
use crate::rex::{Job, Snapshot};
use crate::state::Subagent;
use std::collections::{HashMap, HashSet};

/// One job of a session with the agents that ran for it, or the agents that
/// belong to no job the snapshot names.
#[derive(Debug, Clone)]
pub(crate) struct JobBlock {
    /// The job's own id. `None` for the agents that match no job.
    pub(crate) id: Option<String>,
    /// What the job is doing now: running while any of its agents is open,
    /// otherwise whatever the store last stored.
    pub(crate) status: Option<String>,
    pub(crate) stored_status: Option<String>,
    pub(crate) request: Option<String>,
    pub(crate) spend: Option<String>,
    pub(crate) limit: Option<String>,
    pub(crate) rows: Vec<Row>,
}

impl JobBlock {
    /// A SuperRex job is never written as a bare word, because atc already
    /// calls a foreground command in a shell pane a job.
    pub(crate) fn heading(&self) -> String {
        match &self.id {
            Some(id) => format!("job {id}"),
            None => "unattached".to_string(),
        }
    }

    pub(crate) fn open_runs(&self) -> usize {
        self.rows.iter().filter(|row| row.open).count()
    }

    pub(crate) fn done_runs(&self) -> usize {
        self.rows.iter().filter(|row| !row.open).count()
    }
}

/// Every agent under one leader, grouped into the blocks a surface draws: the
/// snapshot's jobs newest first, then whatever belongs to none of them.
pub(super) fn blocks(snapshot: Option<&Snapshot>, records: &[Subagent]) -> Vec<JobBlock> {
    let open_parents = open_parents(snapshot);
    let by_id: HashMap<&str, &Subagent> = records
        .iter()
        .map(|record| (record.id.as_str(), record))
        .collect();
    let mut claimed: HashSet<&str> = HashSet::new();
    let mut rows: HashMap<Option<String>, Vec<Row>> = HashMap::new();

    if let Some(snapshot) = snapshot {
        let named: HashSet<&str> = snapshot
            .jobs
            .iter()
            .filter_map(|entry| entry.id.as_deref())
            .collect();
        for run in &snapshot.runs {
            let record = run
                .agent_id
                .as_deref()
                .and_then(|id| by_id.get(id).copied());
            if let Some(record) = record {
                claimed.insert(record.id.as_str());
            }
            let under = run
                .job
                .as_deref()
                .filter(|job| named.contains(job))
                .map(str::to_string);
            rows.entry(under)
                .or_default()
                .push(row::of_run(run, record, &open_parents));
        }
    }
    for record in records {
        if !claimed.contains(record.id.as_str()) {
            rows.entry(None)
                .or_default()
                .push(row::of_record(record, &open_parents));
        }
    }

    let mut out = Vec::new();
    if let Some(snapshot) = snapshot {
        let mut jobs: Vec<&Job> = snapshot
            .jobs
            .iter()
            .filter(|entry| entry.id.is_some())
            .collect();
        jobs.sort_by_key(|job| std::cmp::Reverse(job.updated_at_secs()));
        for job in jobs {
            let mine = rows.remove(&job.id).unwrap_or_default();
            out.push(of_job(job, in_tree_order(mine)));
        }
    }
    if let Some(loose) = rows.remove(&None) {
        out.push(unattached(in_tree_order(loose)));
    }
    out
}

/// The agents the store shows a running child under. Their silence is the
/// reason their children are working, so nothing is read into it.
fn open_parents(snapshot: Option<&Snapshot>) -> HashSet<&str> {
    snapshot
        .map(|snapshot| {
            snapshot
                .runs
                .iter()
                .filter(|run| run.is_open())
                .filter_map(|run| run.parent.as_deref())
                .collect()
        })
        .unwrap_or_default()
}

fn of_job(job: &Job, rows: Vec<Row>) -> JobBlock {
    let running = rows.iter().any(|row| row.open);
    JobBlock {
        id: job.id.clone(),
        status: if running {
            Some("running".to_string())
        } else {
            job.status.clone()
        },
        stored_status: job.status.clone(),
        request: job.request.clone(),
        spend: job.spent_nano.map(dollars),
        limit: limit_of(job),
        rows,
    }
}

fn unattached(rows: Vec<Row>) -> JobBlock {
    JobBlock {
        id: None,
        status: rows
            .iter()
            .any(|row| row.open)
            .then(|| "running".to_string()),
        stored_status: None,
        request: None,
        spend: None,
        limit: None,
        rows,
    }
}

/// Each agent under the one that started it, deepest last, and nothing drawn
/// twice: the parents come from another tool's file, so a run can name a parent
/// that is not here and two runs can name each other.
fn in_tree_order(rows: Vec<Row>) -> Vec<Row> {
    let order = {
        let present: HashSet<&str> = rows.iter().map(|row| row.id.as_str()).collect();
        let mut children: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut roots: Vec<usize> = Vec::new();
        for (at, row) in rows.iter().enumerate() {
            match row.parent.as_deref() {
                Some(parent) if parent != row.id && present.contains(parent) => {
                    children.entry(parent).or_default().push(at);
                }
                _ => roots.push(at),
            }
        }
        let by_sibling = |list: &mut Vec<usize>| {
            list.sort_by(|&a, &b| row::sibling_order(&rows[a], &rows[b]));
        };
        by_sibling(&mut roots);
        for list in children.values_mut() {
            by_sibling(list);
        }
        let mut order: Vec<usize> = Vec::with_capacity(rows.len());
        let mut seen: HashSet<usize> = HashSet::new();
        let mut stack: Vec<usize> = roots.into_iter().rev().collect();
        while let Some(at) = stack.pop() {
            if !seen.insert(at) {
                continue;
            }
            order.push(at);
            if let Some(kids) = children.get(rows[at].id.as_str()) {
                stack.extend(kids.iter().rev());
            }
        }
        order.extend((0..rows.len()).filter(|at| !seen.contains(at)));
        order
    };
    let mut held: Vec<Option<Row>> = rows.into_iter().map(Some).collect();
    order.into_iter().filter_map(|at| held[at].take()).collect()
}

/// Nanodollars, which is what the store counts in.
pub(super) fn dollars(nano: u64) -> String {
    let cents = (nano + 5_000_000) / 10_000_000;
    format!("${}.{:02}", cents / 100, cents % 100)
}

/// A limit is worth the width only when it is close enough to bite, or small
/// enough that a person set it for this job.
fn limit_of(job: &Job) -> Option<String> {
    let limit = job.limit_nano?;
    let spent = job.spent_nano.unwrap_or(0);
    let small = limit < 1_000 * 1_000_000_000;
    (small || spent.saturating_mul(2) >= limit).then(|| dollars(limit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_is_written_in_dollars_from_the_nanodollars_the_store_counts() {
        assert_eq!(dollars(7_447_042_050), "$7.45");
        assert_eq!(dollars(745_801_250), "$0.75");
        assert_eq!(dollars(0), "$0.00");
        assert_eq!(dollars(100_000_000_000_000), "$100000.00");
    }
}
