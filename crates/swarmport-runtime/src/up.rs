//! Session, binding and process changes addressed by Git worktree.
use crate::{
    sessions::{Error, Store, insert_session, now},
    workspace::Launch,
    worktrees,
};
use rusqlite::{OptionalExtension, Transaction, params};
use std::path::Path;
use swarmport_domain::{deadline, default_name};
use swarmport_protocol::{API_VERSION, SessionCommand, WorktreeCommand, WorktreeReply};

/// Return the session for the worktree at `root`, binding or creating one if needed.
fn select(
    tx: &Transaction<'_>,
    root: &Path,
    requested: Option<&str>,
    time: i64,
    expires: i64,
) -> Result<i64, Error> {
    if let Some(bound) = worktrees::find(tx, root, requested)? {
        return Ok(bound.id);
    }
    let id = if let Some(name) = requested {
        let existing: Option<(i64, bool)> = tx
            .query_row(
                "SELECT id,EXISTS(SELECT 1 FROM worktrees WHERE session_id=sessions.id)
                 FROM sessions WHERE name=?1",
                [name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        match existing {
            Some((_, true)) => return Err(Error::SessionBound),
            Some((id, false)) => id,
            None => insert_session(tx, name, time, Some(expires))?,
        }
    } else {
        insert_session(tx, &default_name(root), time, Some(expires)).map_err(|err| match err {
            Error::Conflict => Error::DefaultNameTaken,
            err => err,
        })?
    };
    worktrees::bind(tx, id, root)?;
    Ok(id)
}

impl Store {
    pub fn worktree(&mut self, command: WorktreeCommand) -> Result<WorktreeReply, Error> {
        match command {
            WorktreeCommand::Up {
                path,
                session: requested,
                ttl,
                name,
                argv,
                http,
            } => {
                let root = worktrees::root(&path)?;
                // Exited processes and expired sessions must not hold names or paths.
                self.sweep()?;
                let time = now();
                let expires = deadline(time, ttl).ok_or(Error::Invalid)?;
                let tx = self.db.transaction()?;
                // Stopping processes in the sweep takes time, and more leases can expire.
                tx.execute("DELETE FROM sessions WHERE expires_at <= ?1", [time])?;
                let id = select(&tx, &root, requested.as_deref(), time, expires)?;
                tx.execute(
                    "UPDATE sessions SET expires_at=?1
                     WHERE id=?2 AND expires_at IS NOT NULL AND expires_at<>?1",
                    params![expires, id],
                )?;
                let session = worktrees::find(&tx, &root, None)?;
                let managed = Launch {
                    session: id,
                    root: &root,
                    name,
                    argv: &argv,
                    http,
                }
                .run(&tx, &self.children)?;
                tx.commit()?;
                let process = managed.info.clone();
                self.children.push(managed);
                self.reap()?;
                self.publish()?;
                Ok(WorktreeReply {
                    api_version: API_VERSION,
                    session,
                    processes: vec![process],
                })
            }
            WorktreeCommand::Down { path } => {
                let root = worktrees::root(&path)?;
                self.sweep()?;
                let bound = worktrees::find(&self.db, &root, None)?;
                let mut processes = Vec::new();
                if let Some(session) = &bound {
                    processes = self.stop_all(session.id)?;
                    if session.expires_at.is_some() {
                        match self.run(SessionCommand::Delete { id: session.id }) {
                            // The lease can expire after the sweep.
                            Ok(_) | Err(Error::Missing) => {}
                            Err(err) => return Err(err),
                        }
                    }
                    self.publish()?;
                }
                Ok(WorktreeReply {
                    api_version: API_VERSION,
                    session: bound,
                    processes,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn leases_that_expire_during_the_sweep_are_not_revived() {
        let dir = std::env::temp_dir().join(format!("swarmport-up-{}", std::process::id()));
        for tree in ["a", "b"] {
            let status = Command::new("git")
                .args(["init", "-q"])
                .arg(dir.join(tree))
                .status()
                .unwrap();
            assert!(status.success());
        }
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let up = |store: &mut Store, tree: &str, name: &str| {
            let reply = store.worktree(WorktreeCommand::Up {
                path: dir.join(tree),
                session: None,
                ttl: 60,
                name: name.into(),
                argv: vec!["sleep".into(), "60".into()],
                http: false,
            });
            reply.map(|r| r.session.unwrap().id)
        };
        let first = up(&mut store, "a", "keep").unwrap();
        for i in 0..10 {
            up(&mut store, "b", &format!("p{i}")).unwrap();
        }
        // Stopping the ten processes in `b` takes at least 500 ms.
        let expire = "UPDATE sessions SET expires_at=?1 WHERE name=?2";
        store.db.execute(expire, params![now() + 250, "a"]).unwrap();
        store.db.execute(expire, params![0, "b"]).unwrap();
        let second = up(&mut store, "a", "keep");
        let children = store.children.len();
        drop(store);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_ne!(first, second.unwrap());
        assert_eq!(children, 1);
    }
}
