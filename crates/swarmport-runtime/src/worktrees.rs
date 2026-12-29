//! Git worktree roots and the sessions bound to them.
use crate::sessions::{Error, session};
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use swarmport_protocol::Session;

/// Resolve the canonical root of the Git worktree containing `path`.
pub(super) fn root(path: &Path) -> Result<PathBuf, Error> {
    if !path.is_absolute() {
        return Err(Error::BadTree);
    }
    let result = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--show-toplevel"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .stdin(Stdio::null())
        .output()
        .map_err(|_| Error::BadTree)?;
    if !result.status.success() {
        return Err(Error::BadTree);
    }
    let root = std::str::from_utf8(&result.stdout).map_err(|_| Error::BadTree)?;
    Path::new(root.trim_end_matches('\n'))
        .canonicalize()
        .map_err(|_| Error::BadTree)
}

fn key(root: &Path) -> Result<&str, Error> {
    root.to_str().ok_or(Error::BadTree)
}

/// Find the session bound to `root`. Fails if `name` is given and differs from its name.
pub(super) fn find(
    db: &Connection,
    root: &Path,
    name: Option<&str>,
) -> Result<Option<Session>, Error> {
    let bound = db
        .query_row(
            "SELECT s.id,s.name,s.created_at,s.expires_at FROM sessions s
             JOIN worktrees w ON w.session_id=s.id WHERE w.path=?1",
            [key(root)?],
            session,
        )
        .optional()?;
    match (&bound, name) {
        (Some(session), Some(name)) if session.name != name => Err(Error::TreeBusy),
        _ => Ok(bound),
    }
}

/// Bind `root` to a session. Fails if either already has a binding.
pub(super) fn bind(db: &Connection, id: i64, root: &Path) -> Result<(), Error> {
    let added = db.execute(
        "INSERT OR IGNORE INTO worktrees(session_id,path) VALUES(?1,?2)",
        params![id, key(root)?],
    )?;
    if added == 0 {
        return Err(Error::TreeBusy);
    }
    Ok(())
}
