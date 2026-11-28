//! Where a session's store file is: the walk up from the pane's own directory,
//! and the main repository behind a worktree, which only git can name.
use std::path::{Path, PathBuf};
use std::process::Command;

/// How many directories up from a pane's own the store is looked for. Deep
/// enough for a worktree inside a monorepo, shallow enough that a pane in a
/// stray directory costs a handful of failed `stat` calls and no more.
const MAX_LEVELS: usize = 16;

pub(super) fn store_file(dir: &Path, session_id: &str) -> PathBuf {
    dir.join(".rex")
        .join("live")
        .join(format!("{session_id}.json"))
}

/// A session id reaches atc from a hook payload, so it is checked before it is
/// put in a path: without this, one carrying `../` would read a file of its
/// choosing.
pub(super) fn is_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.len() <= 64
        && session_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Tests for the file itself at every level rather than stopping at the first
/// `.rex` directory it passes, because the file is named by the session and a
/// hit therefore cannot belong to another one. A pane whose own directory is
/// inside a `.rex` is the ordinary case this answers.
pub(super) fn walk_up(cwd: &Path, session_id: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut dir = cwd;
    for _ in 0..MAX_LEVELS {
        let file = store_file(dir, session_id);
        if file.is_file() {
            return Some(file);
        }
        if home.as_deref() == Some(dir) {
            return None;
        }
        // Lexical, so a symlinked directory is never followed out of the tree
        // the pane is actually in.
        dir = dir.parent()?;
    }
    None
}

pub(super) fn repo_of(cwd: &Path) -> Option<PathBuf> {
    let out = Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--git-common-dir"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let printed = String::from_utf8(out.stdout).ok()?;
    let git_dir = printed.trim();
    if git_dir.is_empty() {
        return None;
    }
    let git_dir = if Path::new(git_dir).is_absolute() {
        PathBuf::from(git_dir)
    } else {
        cwd.join(git_dir)
    };
    git_dir.parent().map(Path::to_path_buf)
}
