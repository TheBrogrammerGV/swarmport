//! Session, binding and process changes addressed by Git worktree.
use crate::{
    sessions::{Error, Store, default_name, insert_session, now},
    workspace::{Launch, worktree},
};
use rusqlite::{OptionalExtension, Row, Transaction, params};
use std::path::Path;
use swarmport_domain::deadline;
use swarmport_protocol::{API_VERSION, Session, SessionCommand, WorktreeCommand, WorktreeReply};

fn session(row: &Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        id: row.get(0)?,
        name: row.get(1)?,
        created_at: row.get(2)?,
        expires_at: row.get(3)?,
    })
}

const BOUND: &str = "SELECT s.id,s.name,s.created_at,s.expires_at FROM sessions s
    JOIN worktrees w ON w.session_id=s.id WHERE w.path=?1";

/// Return the session for the worktree at `root`, binding or creating one if needed.
fn select(
    tx: &Transaction<'_>,
    root: &Path,
    requested: Option<&str>,
    time: i64,
    expires: i64,
) -> Result<i64, Error> {
    let path = root.to_str().ok_or(Error::BadTree)?;
    if let Some(bound) = tx.query_row(BOUND, [path], session).optional()? {
        if requested.is_some_and(|name| name != bound.name) {
            return Err(Error::TreeBusy);
        }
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
    tx.execute(
        "INSERT INTO worktrees(session_id,path) VALUES(?1,?2)",
        params![id, path],
    )?;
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
                let root = worktree(&path)?;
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
                let session = tx.query_row(BOUND, [root.to_str()], session)?;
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
                    session: Some(session),
                    processes: vec![process],
                })
            }
            WorktreeCommand::Down { path } => {
                let root = worktree(&path)?;
                self.sweep()?;
                let bound = self
                    .db
                    .query_row(BOUND, [root.to_str()], session)
                    .optional()?;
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
