//! Checks atc's own installation. A check that says "ok" about a configuration
//! which never actually runs is worse than no check at all, so each one here
//! reports only what it was able to verify, and says so when it cannot tell.
//!
//! Each check prints its own line and returns how many problems it found, so
//! doctor reads as the list of checks it runs.
use crate::agent::Tool;
use crate::rex::{self, Snapshot, StoreError};
use crate::state::PaneState;
use crate::tmux::PaneInfo;
use crate::{process, state, tmux};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub(crate) fn run() {
    let tracked = state::all();
    let panes = tmux::list_panes();
    let problems = check_tmux()
        + check_state_dir()
        + check_state_files()
        + check_agents(&tracked)
        + check_stores(&tracked, &panes);

    match tmux::current_pane() {
        Some(p) => println!("ok    running inside tmux pane {p}"),
        None => println!("WARN  not inside tmux, so panes cannot be identified"),
    }
    println!("ok    {} tracked pane(s)", tracked.len());

    if problems > 0 {
        std::process::exit(1);
    }
}

fn check_tmux() -> u32 {
    if tmux::available() {
        println!("ok    tmux found");
        return 0;
    }
    println!("FAIL  tmux not on PATH");
    1
}

fn check_state_dir() -> u32 {
    let dir = state::dir();
    match std::fs::create_dir_all(&dir) {
        Ok(()) => {
            println!("ok    state dir {}", dir.display());
            0
        }
        Err(e) => {
            println!("FAIL  state dir {}: {e}", dir.display());
            1
        }
    }
}

/// A state file atc cannot read is skipped in silence everywhere else, which
/// makes a session look as though it never reported at all.
fn check_state_files() -> u32 {
    let Ok(entries) = std::fs::read_dir(state::dir()) else {
        return 0;
    };
    let unreadable = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter(|p| !holds_a_pane_state(p))
        .count();
    if unreadable == 0 {
        return 0;
    }
    println!("WARN  {unreadable} state file(s) could not be read, so those panes look unreported");
    1
}

fn holds_a_pane_state(path: &std::path::Path) -> bool {
    std::fs::read_to_string(path).is_ok_and(|raw| serde_json::from_str::<PaneState>(&raw).is_ok())
}

/// The store versions atc was written against. One it has not seen is read and
/// reported rather than refused: the handful of fields atc takes most likely
/// survive a bump, and refusing would drop the feature instead of degrading it.
const KNOWN_VERSIONS: [u64; 1] = [1];

/// Whether the SuperRex store resolved for each tracked pane, and why not when
/// it did not. Every other surface stays quiet about a store it could not use,
/// so this is the only place a person can see what happened.
fn check_stores(tracked: &[PaneState], panes: &[PaneInfo]) -> u32 {
    let (lines, problems) = store_report(tracked, panes);
    for line in lines {
        println!("{line}");
    }
    problems
}

/// One line per tracked pane, then the count of files that were there and could
/// not be used. A pane with no store at all is information, not a problem: most
/// panes are not flights, and a repo that never ran 'rex init' has nothing
/// wrong with it.
fn store_report(tracked: &[PaneState], panes: &[PaneInfo]) -> (Vec<String>, u32) {
    let dirs: HashMap<&str, &str> = panes
        .iter()
        .map(|info| (info.pane_id.as_str(), info.path.as_str()))
        .collect();
    let mut ordered: Vec<&PaneState> = tracked.iter().collect();
    ordered.sort_by(|a, b| a.pane_id.cmp(&b.pane_id));

    // Doctor reports on every tracked pane, and the lookup it needs runs git,
    // so a directory several panes share is asked about once. Nothing is kept
    // once this call returns.
    let answered: RefCell<HashMap<PathBuf, Option<PathBuf>>> = RefCell::new(HashMap::new());
    let once = |dir: &Path| {
        if let Some(known) = answered.borrow().get(dir) {
            return known.clone();
        }
        let found = rex::repo_of(dir);
        answered
            .borrow_mut()
            .insert(dir.to_path_buf(), found.clone());
        found
    };

    let mut lines = Vec::new();
    let mut unusable = 0;
    for pane in ordered {
        let id = &pane.pane_id;
        let Some(session) = pane.session_id.as_deref() else {
            lines.push(format!(
                "      {id} no session id reported, so no store is looked for"
            ));
            continue;
        };
        let Some(dir) = pane
            .cwd
            .as_deref()
            .or_else(|| dirs.get(id.as_str()).copied())
        else {
            lines.push(format!(
                "      {id} no directory to look in, so no store is looked for"
            ));
            continue;
        };
        let found = rex::claim(pane, tracked)
            .and_then(|()| rex::snapshot_with(Path::new(dir), session, &once));
        unusable += u32::from(could_not_be_used(&found));
        lines.push(store_line(id, &found));
    }
    if lines.is_empty() {
        return (lines, 0);
    }
    lines.push(match unusable {
        0 => "ok    every store file atc found could be read".to_string(),
        n => format!("WARN  {n} store file(s) could not be read or were not snapshots"),
    });
    (lines, unusable)
}

/// A file that is there and cannot be used is the case worth a person's
/// attention. No file at all is not.
fn could_not_be_used(found: &Result<Snapshot, StoreError>) -> bool {
    matches!(
        found,
        Err(StoreError::Unreadable { .. }
            | StoreError::Malformed { .. }
            | StoreError::SessionMismatch { .. })
    )
}

fn store_line(pane_id: &str, found: &Result<Snapshot, StoreError>) -> String {
    match found {
        Ok(snapshot) => format!(
            "ok    {pane_id} store by {}, session matched, {}, {} open run(s)",
            snapshot.route.label(),
            version_note(snapshot.version),
            snapshot.open_runs().count()
        ),
        Err(StoreError::Absent { .. }) => {
            format!("      {pane_id} no store file, as in every repo with no 'rex init'")
        }
        Err(StoreError::SessionClaimed { by }) => {
            format!("      {pane_id} store left to {by}, which holds the same session")
        }
        Err(
            refused @ (StoreError::Unreadable { .. }
            | StoreError::Malformed { .. }
            | StoreError::SessionMismatch { .. }),
        ) => format!("WARN  {pane_id} {refused}"),
    }
}

fn version_note(version: Option<u64>) -> String {
    match version {
        Some(v) if KNOWN_VERSIONS.contains(&v) => format!("version {v}"),
        Some(v) => format!("version {v} (not one atc has seen)"),
        None => "no version in the file".to_string(),
    }
}

fn check_agents(tracked: &[PaneState]) -> u32 {
    Tool::ALL
        .into_iter()
        .map(|tool| check_agent(tool, tracked))
        .sum()
}

fn check_agent(tool: Tool, tracked: &[PaneState]) -> u32 {
    let id = tool.id();
    let reported = tracked.iter().filter(|s| s.source == id).count();
    if !process::on_path(id) {
        // State outlives the agent that wrote it, and an agent can be run from
        // somewhere other than PATH, so what has reported is worth saying
        // either way.
        match reported {
            0 => println!("      {id:<8} not installed"),
            n => println!("      {id:<8} not on PATH, yet {n} pane(s) have reported through it"),
        }
        return 0;
    }
    let shown = tool.config_path();
    let problems = match registration(tool) {
        Registration::Complete => {
            println!("ok    {id:<8} all {} hooks registered", tool.hooks().len());
            0
        }
        Registration::Partial(missing) => {
            println!(
                "WARN  {id:<8} {} of {} hooks registered in {shown} — missing {}",
                tool.hooks().len() - missing.len(),
                tool.hooks().len(),
                missing.join(", ")
            );
            1
        }
        Registration::Absent => {
            println!("WARN  {id:<8} nothing in {shown} runs atc — try 'atc install --tool {id}'");
            1
        }
        Registration::Disabled => {
            println!("WARN  {id:<8} hooks are switched off in {shown}, so none of them run");
            1
        }
        Registration::NoFile => {
            println!("WARN  {id:<8} no {shown} — try 'atc install --tool {id}'");
            1
        }
        Registration::Unreadable(why) => {
            println!("WARN  {id:<8} cannot read {shown}, so its hooks cannot be checked: {why}");
            1
        }
    };
    report_delivery(reported);
    problems
}

/// Registration only says the configuration looks right. The proof is a pane
/// that has actually reported, which is the difference between a hook that is
/// written down and one that runs.
fn report_delivery(reported: usize) {
    const INDENT: &str = "               ";
    let note = match reported {
        0 => "no pane has reported through it yet".to_string(),
        1 => "1 pane has reported through it".to_string(),
        n => format!("{n} panes have reported through it"),
    };
    println!("{INDENT}{note}");
}

/// How completely a tool's own config file registers atc's hooks.
#[derive(Debug, PartialEq, Eq)]
enum Registration {
    Complete,
    /// Wired for some events and not others, which is the shape a half-finished
    /// install leaves behind.
    Partial(Vec<&'static str>),
    /// The file is readable but nothing in it reaches atc.
    Absent,
    /// Codex only: its hooks are turned off, so the rest of the file is moot.
    Disabled,
    NoFile,
    Unreadable(String),
}

fn registration(tool: Tool) -> Registration {
    let Some(path) = expand_home(tool.config_path()) else {
        return Registration::Unreadable("no home directory".into());
    };
    let body = match std::fs::read_to_string(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Registration::NoFile,
        Err(e) => return Registration::Unreadable(e.to_string()),
    };
    match parse_config(tool, &body) {
        Ok(tree) => classify(tool, &tree),
        Err(unreadable) => unreadable,
    }
}

/// What a config says about atc's hooks, judged apart from reading it, so the
/// judgement can be tested without a home directory to put a file in.
fn classify(tool: Tool, tree: &serde_json::Value) -> Registration {
    if hooks_switched_off(tree) {
        return Registration::Disabled;
    }
    let wired = events_reaching_atc(tree);
    if wired.is_empty() {
        return Registration::Absent;
    }
    let missing: Vec<&'static str> = tool
        .hooks()
        .iter()
        .map(|spec| spec.event)
        .filter(|event| !wired.contains(*event))
        .collect();
    if missing.is_empty() {
        Registration::Complete
    } else {
        Registration::Partial(missing)
    }
}

/// Codex writes TOML and the rest write JSON, but both describe the same
/// shape, so reading them into one tree means the check below is written once.
///
/// The two formats fail with unrelated error types that nothing here could act
/// on differently, so a failure becomes the reason to report and nothing more.
fn parse_config(tool: Tool, body: &str) -> Result<serde_json::Value, Registration> {
    let parsed = match tool {
        Tool::Codex => toml::from_str(body).map_err(|e| e.to_string()),
        _ => serde_json::from_str(body).map_err(|e| e.to_string()),
    };
    parsed.map_err(Registration::Unreadable)
}

fn hooks_switched_off(tree: &serde_json::Value) -> bool {
    tree.get("features").and_then(|f| f.get("hooks")) == Some(&serde_json::Value::Bool(false))
}

/// The events whose handlers genuinely reach `atc hook`.
///
/// Each event holds an array of matcher groups, and the handlers live in an
/// array inside each group. Collapsing that to one handler per event produces a
/// group with nothing in it, which the agents read without complaint and then
/// never run — so this walks the full depth rather than searching the text.
fn events_reaching_atc(tree: &serde_json::Value) -> BTreeSet<&str> {
    let Some(events) = tree.get("hooks").and_then(|h| h.as_object()) else {
        return BTreeSet::new();
    };
    events
        .iter()
        .filter(|(_, groups)| {
            groups
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|group| group.get("hooks").and_then(|h| h.as_array()))
                .flatten()
                .filter_map(|handler| handler.get("command").and_then(|c| c.as_str()))
                .any(|command| command.contains("atc hook"))
        })
        .map(|(event, _)| event.as_str())
        .collect()
}

fn expand_home(path: &str) -> Option<std::path::PathBuf> {
    let rest = path.strip_prefix("~/")?;
    Some(std::path::PathBuf::from(std::env::var("HOME").ok()?).join(rest))
}

#[cfg(test)]
#[path = "doctor_scenarios.rs"]
mod doctor_scenarios;
#[cfg(test)]
mod tests {
    use super::*;

    fn tree(body: &str) -> serde_json::Value {
        serde_json::from_str(body).expect("valid json")
    }

    #[test]
    fn a_handler_inside_its_group_counts_as_wired() {
        let t = tree(
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"atc hook Stop"}]}]}}"#,
        );
        assert!(events_reaching_atc(&t).contains("Stop"));
    }

    #[test]
    fn a_group_with_no_handler_array_is_not_wired() {
        let t = tree(r#"{"hooks":{"Stop":[{"type":"command","command":"atc hook Stop"}]}}"#);
        assert!(
            events_reaching_atc(&t).is_empty(),
            "this shape is read without complaint and never runs, so it must not pass"
        );
    }

    #[test]
    fn another_tools_hooks_do_not_count_as_ours() {
        let t =
            tree(r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"notify-send"}]}]}}"#);
        assert!(events_reaching_atc(&t).is_empty());
    }

    #[test]
    fn the_generated_codex_config_registers_every_codex_hook() {
        let body = crate::codex_hooks_toml();
        let t = parse_config(Tool::Codex, &body).expect("generated toml must parse");
        let wired = events_reaching_atc(&t);
        for spec in Tool::Codex.hooks() {
            assert!(
                wired.contains(spec.event),
                "codex/{} is not wired",
                spec.event
            );
        }
        assert!(!hooks_switched_off(&t));
    }

    #[test]
    fn the_generated_codex_config_is_complete() {
        let tree = parse_config(Tool::Codex, &crate::codex_hooks_toml()).expect("valid toml");
        assert_eq!(classify(Tool::Codex, &tree), Registration::Complete);
    }

    #[test]
    fn the_shape_atc_used_to_generate_registers_nothing() {
        let flat = "[features]\nhooks = true\n\n[hooks]\n\
                    Stop = [{ type = \"command\", command = \"atc hook --tool codex Stop\" }]\n";
        let tree = parse_config(Tool::Codex, flat).expect("valid toml");
        assert_eq!(
            classify(Tool::Codex, &tree),
            Registration::Absent,
            "codex reads this without complaint and never runs it, so it must not pass"
        );
    }

    #[test]
    fn a_half_finished_install_names_what_is_missing() {
        let tree = parse_config(
            Tool::Codex,
            "[[hooks.Stop]]\n\n[[hooks.Stop.hooks]]\n\
             type = \"command\"\ncommand = \"atc hook --tool codex Stop\"\n",
        )
        .expect("valid toml");
        let Registration::Partial(missing) = classify(Tool::Codex, &tree) else {
            panic!("one hook of many registered is a partial install");
        };
        assert!(missing.contains(&"SessionStart"));
        assert!(!missing.contains(&"Stop"));
    }

    #[test]
    fn hooks_turned_off_outrank_whatever_else_is_in_the_file() {
        let mut body = String::from("[features]\nhooks = false\n");
        body.push_str(&crate::codex_hooks_toml().replace("[features]\nhooks = true\n", ""));
        let tree = parse_config(Tool::Codex, &body).expect("valid toml");
        assert_eq!(classify(Tool::Codex, &tree), Registration::Disabled);
    }

    #[test]
    fn switched_off_hooks_are_spotted() {
        let t = parse_config(Tool::Codex, "[features]\nhooks = false\n").expect("toml");
        assert!(hooks_switched_off(&t));
    }
}
