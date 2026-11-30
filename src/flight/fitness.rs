//! The two prohibitions of the priority block, each with a test that holds it
//! over generated cases rather than over one example: a pane's state is never
//! reported from a source that is not that pane's own session, and the hook
//! path never fails where the session's user can see it.
use super::{for_fleet_with, Flight};
use crate::bar::{self, Paint, RowOpts, Scope};
use crate::hook::{self, HookInput, Outcome};
use crate::state::{self, FailureClass, PaneState, Status, Subagent};
use crate::tmux::PaneInfo;
use crate::ui::rows::{build_rows, Item, Row, View};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

/// A generated session id. Valid for the store's file naming, and far enough
/// apart from its neighbours that one cannot be mistaken for another.
pub(super) fn session(seed: u64) -> String {
    format!(
        "{:08x}-aaaa-bbbb-cccc-{:012x}",
        seed,
        seed * 2_654_435_761 + 7
    )
}

/// A string that appears nowhere but inside one snapshot, so finding it in
/// anything atc draws proves that snapshot reached a surface. Short enough to
/// survive every crop the store reader applies, or the test would pass on a
/// leak it had itself truncated.
fn marker(seed: u64) -> String {
    format!("mk{seed}xq")
}

pub(super) fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("atc-fit-{tag}-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A snapshot written where a session of `named_for` would look for it.
pub(super) fn store_at(root: &Path, named_for: &str, body: &str) -> PathBuf {
    let path = root
        .join(".rex")
        .join("live")
        .join(format!("{named_for}.json"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, body).unwrap();
    path
}

/// One snapshot whose every readable string carries the marker.
fn store(root: &Path, named_for: &str, session_field: &str, marker: &str) -> PathBuf {
    let body = format!(
        r#"{{"version":1,"session":"{session_field}","written_at":"2126-01-01T00:00:00.000Z",
             "jobs":[{{"id":"{marker}","status":"{marker}","request":"{marker}",
                       "spent_nano":1000000000,"limit_nano":2000000000,
                       "updated_at":"2126-01-01T00:00:00.000Z"}}],
             "runs":[{{"agent_id":"{marker}","job":"{marker}","parent":"main","depth":1,
                       "role":"{marker}","task":"{marker}","agent_type":"{marker}",
                       "model":"{marker}","state":"open",
                       "started_at":"2126-01-01T00:00:00.000Z","spent_nano":500000000}}],
             "questions":[]}}"#
    );
    store_at(root, named_for, &body)
}

pub(super) fn pane(pane_id: &str, session: &str, since_ago: u64, cwd: &Path) -> PaneState {
    let mut state = PaneState::new(pane_id);
    state.status = Status::Working;
    state.session_id = Some(session.to_string());
    state.since = state::now() - since_ago;
    state.cwd = Some(cwd.display().to_string());
    state.subagents.push(Subagent {
        id: "a1".to_string(),
        agent_type: Some("engineer".to_string()),
        since: state::now() - since_ago,
        tool: Some("Bash".to_string()),
        last_seen: Some(state::now()),
    });
    state
}

pub(super) fn info(pane_id: &str, index: u32, cwd: &Path) -> PaneInfo {
    PaneInfo {
        pane_id: pane_id.to_string(),
        session: "ws".to_string(),
        window_index: 0,
        window_name: "editor".to_string(),
        pane_index: index,
        active: false,
        window_active: false,
        session_attached: false,
        title: String::new(),
        // The claude binary is named after its version, which is how a pane
        // running it is recognised with no hook behind it.
        command: "2.1.308".to_string(),
        path: cwd.display().to_string(),
        tty: "ttys001".to_string(),
        argv: String::new(),
    }
}

pub(super) fn no_git(_: &Path) -> Option<PathBuf> {
    None
}

/// The popup's rows carry their own text, so the only way to prove nothing
/// leaked into them is to read every row of every view back out.
fn items(inv: &[bar::Entry], flights: &HashMap<String, Flight>) -> Vec<Item> {
    inv.iter()
        .map(|e| Item {
            pane_id: e.info.pane_id.clone(),
            session: e.info.session.clone(),
            window_index: e.info.window_index,
            address: format!("{}:{}", e.info.session, e.info.address()),
            title: e.title(),
            kind: e.kind,
            status: e.status(),
            stale: e.stale(),
            age: e.state.map(|s| s.age_secs()),
            repo: None,
            active: false,
            subagents: e.subagents().to_vec(),
            tool: e.tool(),
            flight: flights.get(&e.info.pane_id).cloned(),
        })
        .collect()
}

fn popup(items: &[Item], order: &[bar::TreeRow]) -> String {
    let mut out = String::new();
    for view in [View::Agents, View::Tree, View::Flights] {
        for row in build_rows(items, order, view) {
            out.push_str(&match row {
                Row::Session(name) => name,
                Row::Window { index, name } => format!("{index} {name}"),
                Row::Pane(at) => format!("{} {}", items[at].title, items[at].address),
                Row::Subagent { parent, agent } => {
                    let record = &items[parent].subagents[agent];
                    format!("{:?} {:?}", record, items[parent].agent_detail(&record.id))
                }
                Row::Flight(line) => line.text,
            });
            out.push('\n');
        }
    }
    out
}

/// Every surface a flight reaches, as one string, so that a leak through any
/// one of them fails the same assertion: the fleet row, all three popup views,
/// both forms of `atc status`, and the summary `atc ask` hands to a model.
fn every_surface(
    states: &[PaneState],
    panes: &[PaneInfo],
    flights: &HashMap<String, Flight>,
) -> String {
    let inv = bar::inventory(states, panes);
    assert!(
        inv.iter().any(|e| e.kind.is_ai()),
        "a fixture whose panes are not AI sessions would draw nothing to check"
    );
    let opts = RowOpts {
        scope: Scope::Everything,
        paint: Paint::Mono,
        flights: Some(flights.clone()),
    };
    let mut out = bar::render(&inv, None, opts);
    out.push('\n');
    out.push_str(&popup(&items(&inv, flights), &bar::tree(&inv)));
    out.push_str(&crate::status_json(&inv, flights).to_string());
    out.push('\n');
    out.push_str(&crate::status_lines(&inv, flights).join("\n"));
    out.push('\n');
    out.push_str(&super::fenced(
        inv.iter().filter_map(|e| flights.get(&e.info.pane_id)),
    ));
    out
}

/// What a refused snapshot may never put on a surface: anything it says about
/// the work a session has done.
///
/// Its own `session` field is the one exception, and a deliberate one: the
/// refusal says which session the file belongs to, because that is the whole
/// explanation of why atc would not use it, and `atc doctor` exists to report
/// exactly that. Nothing of the work itself is allowed through.
fn nothing_of_it_is_drawn(drawn: &str, marker: &str, flight: &Flight) {
    assert!(!flight.bound(), "a refused snapshot bound to a pane");
    assert!(
        flight.store.is_none(),
        "a refused snapshot was kept as a store"
    );
    assert_eq!(flight.open_runs(), 0, "a refused snapshot counted its runs");
    assert!(
        flight.rows().all(|row| row.id != marker),
        "a refused snapshot's run became a row"
    );
    assert!(
        !drawn.contains(marker),
        "{marker} reached a surface:\n{drawn}"
    );
}

/// A snapshot is never attributed to a pane that is not its session's, by any
/// of the three routes that can reach one: a file whose own `session` field
/// belongs to somebody else, two panes carrying one session id, and a
/// repository root found through git whose file names a third session.
#[test]
fn no_snapshot_is_ever_attributed_to_the_wrong_pane() {
    for case in 0..5u64 {
        let mine = session(case);
        let theirs = session(case + 100);
        let third = session(case + 200);
        let marker = marker(case);

        // (a) The file sits exactly where this pane looks, and names another
        // session inside.
        let root = scratch(&format!("mismatch-{case}"));
        store(&root, &mine, &theirs, &marker);
        let states = vec![pane("%54", &mine, 120, &root)];
        let panes = vec![info("%54", 0, &root)];
        let flights = for_fleet_with(&states, &panes, &no_git);
        let drawn = every_surface(&states, &panes, &flights);
        nothing_of_it_is_drawn(&drawn, &marker, &flights["%54"]);
        assert!(
            flights["%54"]
                .reason()
                .is_some_and(|why| why.contains("not this pane's")),
            "the refusal says why"
        );

        // (b) Two panes carry one session id. The newer keeps the flight, the
        // other reads unbound, and the fleet does not count the runs twice.
        let shared = scratch(&format!("claimed-{case}"));
        store(&shared, &mine, &mine, &marker);
        let states = vec![
            pane("%54", &mine, 100, &shared),
            pane("%77", &mine, 400, &shared),
        ];
        let panes = vec![info("%54", 0, &shared), info("%77", 1, &shared)];
        let flights = for_fleet_with(&states, &panes, &no_git);
        assert!(flights["%54"].bound(), "the newer pane keeps the flight");
        assert_eq!(flights["%77"].reason(), Some("session claimed by %54"));
        assert!(!flights["%77"].bound());
        assert_eq!(
            flights.values().map(Flight::open_runs).sum::<usize>(),
            1,
            "the fleet counted one snapshot's runs twice"
        );
        for row in flights["%77"].rows() {
            assert_ne!(
                row.id, marker,
                "the claimed pane kept a run of the snapshot"
            );
        }
        let drawn = every_surface(&states, &panes, &flights);
        assert_eq!(
            drawn.matches('\u{b9}').count(),
            1,
            "the fleet row gave one snapshot's open run to both panes:\n{drawn}"
        );

        // (c) A worktree with no store of its own, whose repository root holds
        // a file for this session naming a third one.
        let repo = scratch(&format!("repo-{case}"));
        let worktree = scratch(&format!("worktree-{case}"));
        store(&repo, &mine, &third, &marker);
        let states = vec![pane("%54", &mine, 120, &worktree)];
        let panes = vec![info("%54", 0, &worktree)];
        let resolver = |_: &Path| Some(repo.clone());
        let flights = for_fleet_with(&states, &panes, &resolver);
        let drawn = every_surface(&states, &panes, &flights);
        nothing_of_it_is_drawn(&drawn, &marker, &flights["%54"]);

        // The same snapshot in the pane's own file, which must reach the
        // surfaces: a test that can see nothing at all would pass the three
        // refusals above without proving one of them.
        let own = scratch(&format!("own-{case}"));
        store(&own, &mine, &mine, &marker);
        let states = vec![pane("%54", &mine, 120, &own)];
        let panes = vec![info("%54", 0, &own)];
        let flights = for_fleet_with(&states, &panes, &no_git);
        assert!(flights["%54"].bound(), "a pane's own file binds to it");
        assert!(
            every_surface(&states, &panes, &flights).contains(&marker),
            "nothing is drawn, so finding nothing drawn proves nothing"
        );

        for dir in [root, shared, repo, worktree, own] {
            fs::remove_dir_all(dir).ok();
        }
    }
}

/// Several panes of one worktree cost one repository lookup, not one each: the
/// lookup runs git, and `atc bar` draws every couple of seconds.
#[test]
fn panes_sharing_a_directory_cost_one_repository_lookup() {
    let dir = scratch("memo");
    let states: Vec<PaneState> = (0..4)
        .map(|n| pane(&format!("%{n}"), &session(n + 500), 60, &dir))
        .collect();
    let panes: Vec<PaneInfo> = (0..4)
        .map(|n| info(&format!("%{n}"), u32::try_from(n).unwrap(), &dir))
        .collect();

    let asked = std::cell::Cell::new(0usize);
    let resolver = |_: &Path| {
        asked.set(asked.get() + 1);
        None
    };
    let flights = for_fleet_with(&states, &panes, &resolver);

    assert_eq!(flights.len(), 4, "every pane still gets its flight");
    assert_eq!(asked.get(), 1, "one directory, one lookup");
    fs::remove_dir_all(&dir).ok();
}

/// What has been seen to arrive on stdin, plus what nobody would send on
/// purpose. The hook runs before every tool call in a live session, so each of
/// these has to cost the person nothing.
const PAYLOADS: [&str; 8] = [
    "",
    "   ",
    "not json at all",
    "{",
    "[]",
    "null",
    "{\"session_id\": 12}",
    "{\"tool_name\":\"Ba\u{7}sh\",\"agent_id\":\"a1\",\"cwd\":\"/t\u{1b}[31mmp\"}",
];

/// What `cmd_hook` does with a payload it cannot use, so that the write path
/// can be run here without the stdin and the tmux server it needs there.
fn parse(raw: &str) -> HookInput {
    serde_json::from_str(raw).unwrap_or_else(|_| {
        let cleaned: String = raw
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        serde_json::from_str(&cleaned).unwrap_or_default()
    })
}

fn files_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| Some(entry.ok()?.file_name().to_string_lossy().to_string()))
        .collect();
    names.sort();
    names
}

/// Runs one event the way `cmd_hook` runs it, and answers with what the write
/// path decided rather than with a process that has already exited.
fn hook_once(dir: &Path, pane_id: &str, raw: &str) -> Option<FailureClass> {
    let input = parse(raw);
    let wrote = state::with_lock(dir, pane_id, |at| {
        let prev = state::load_in(at, pane_id);
        match hook::apply("PreToolUse", None, &input, pane_id, prev) {
            Outcome::Update(state) => state::save_in(at, &state),
            Outcome::Remove => state::remove_in(at, pane_id),
            Outcome::Ignore(_) => Ok(()),
        }
    });
    wrote.err().map(|e| e.failure_class())
}

/// The hook path writes nothing and says nothing to the session, whatever
/// arrives and whatever the filesystem is doing: a payload it cannot read, no
/// store anywhere, another writer holding the pane's lock, and a state
/// directory it cannot write.
#[test]
fn the_hook_path_writes_nothing_and_exits_zero_whatever_arrives() {
    // The exit code is decided in one place, and no test in this crate can run
    // the binary, so the claim is read out of the subcommand itself.
    let body = include_str!("../main.rs")
        .split_once("fn cmd_hook(args: &[String]) {")
        .expect("the hook subcommand")
        .1
        .split_once("\n}\n")
        .expect("the end of it")
        .0;
    for forbidden in ["std::process::exit", "panic!", "eprintln!", ".unwrap()"] {
        assert!(
            !body.contains(forbidden),
            "the hook path can reach {forbidden}, which the session would see"
        );
    }

    for (case, raw) in PAYLOADS.iter().enumerate() {
        // A pane with no state yet, in a tree with no .rex anywhere: the write
        // path never reads a store, which is what keeps it this cheap.
        let dir = scratch(&format!("hook-{case}"));
        assert!(hook_once(&dir, "%54", raw).is_none());
        let after_first = files_in(&dir);

        // Another writer holds the lock for longer than the whole budget.
        let (held, release) = (mpsc::channel(), mpsc::channel());
        let holder = {
            let dir = dir.clone();
            std::thread::spawn(move || {
                state::with_lock(&dir, "%54", |_| {
                    held.0.send(()).unwrap();
                    release.1.recv_timeout(Duration::from_secs(5)).ok();
                    Ok(())
                })
            })
        };
        held.1.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(hook_once(&dir, "%54", raw), Some(FailureClass::Reset));
        release.0.send(()).ok();
        holder.join().unwrap().expect("the holder's own write");
        assert_eq!(
            files_in(&dir),
            after_first,
            "a dropped event wrote something"
        );

        // A state directory nothing may write.
        let locked = scratch(&format!("hook-ro-{case}"));
        let mode = fs::metadata(&locked).unwrap().permissions();
        fs::set_permissions(&locked, perms(0o500)).unwrap();
        assert_eq!(hook_once(&locked, "%77", raw), Some(FailureClass::Halt));
        fs::set_permissions(&locked, mode).unwrap();
        assert!(
            files_in(&locked).is_empty(),
            "an unwritable directory was written"
        );

        for dir in [dir, locked] {
            fs::remove_dir_all(dir).ok();
        }
    }
}

fn perms(mode: u32) -> fs::Permissions {
    use std::os::unix::fs::PermissionsExt;
    fs::Permissions::from_mode(mode)
}
