use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use swarmport_domain::{deadline, valid_name};
use swarmport_protocol::{Session, SessionCommand};

pub struct Store {
    pub(super) telemetry: crate::diagnostics::Telemetry,
    pub(super) children: Vec<crate::workspace::Managed>,
    pub(super) db: Connection,
    pub(super) routes: Option<tokio::sync::watch::Sender<swarmport_net::Snapshot>>,
}

#[derive(Debug)]
pub enum Error {
    Invalid,
    Conflict,
    Missing,
    Persistent,
    Full,
    BadCommand,
    InvalidService,
    ServiceMissing,
    ServiceFull,
    Storage,
    ProxyDisabled,
    BadTree,
    TreeBusy,
    ProcessMissing,
    ProcessFull,
    Spawn,
    Managed,
}

impl From<rusqlite::Error> for Error {
    fn from(err: rusqlite::Error) -> Self {
        eprintln!("session database error: {err}");
        Self::Storage
    }
}

pub(super) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn insert_session(
    tx: &rusqlite::Transaction<'_>,
    name: &str,
    time: i64,
    expires: Option<i64>,
) -> Result<i64, Error> {
    if !valid_name(name) {
        return Err(Error::Invalid);
    }
    if tx.query_row("SELECT count(*) FROM sessions", [], |r| r.get::<_, i64>(0))? >= 64 {
        return Err(Error::Full);
    }
    if tx.execute("INSERT INTO sessions(name,created_at,expires_at) VALUES (?1,?2,?3) ON CONFLICT(name) DO NOTHING",params![name,time,expires])?==0 {return Err(Error::Conflict);}
    Ok(tx.last_insert_rowid())
}

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA foreign_keys = ON;
            CREATE TABLE IF NOT EXISTS sessions (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL UNIQUE,
            created_at INTEGER NOT NULL,
            expires_at INTEGER
        );
        CREATE TABLE IF NOT EXISTS services (
            session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            address TEXT NOT NULL,
            PRIMARY KEY(session_id, name)
        );
        CREATE TABLE IF NOT EXISTS worktrees(
            session_id INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
            path TEXT NOT NULL UNIQUE
        );
        CREATE TEMP TABLE completed(
            session_id INTEGER, name TEXT, pid INTEGER, exit_code INTEGER, signal INTEGER,
            stopped INTEGER, UNIQUE(session_id,name)
        );
        CREATE TEMP TRIGGER forget_results AFTER DELETE ON worktrees BEGIN
            DELETE FROM completed WHERE session_id=OLD.session_id;
        END;
        CREATE TEMP TABLE managed(session_id INTEGER,name TEXT,address TEXT,PRIMARY KEY(session_id,name));
        CREATE TEMP VIEW registry AS SELECT session_id,name,address FROM services UNION ALL SELECT session_id,name,address FROM managed;
        DELETE FROM sessions WHERE expires_at IS NOT NULL;",
        )?;
        Ok(Self {
            telemetry: crate::diagnostics::Telemetry::new(&db)?,
            db,
            routes: None,
            children: Vec::new(),
        })
    }

    pub fn sweep(&mut self) -> Result<(), Error> {
        if self
            .db
            .execute("DELETE FROM sessions WHERE expires_at <= ?1", [now()])?
            > 0
        {
            self.publish()?;
        }
        self.reap()
    }

    pub fn run(&mut self, command: SessionCommand) -> Result<Vec<Session>, Error> {
        let reply = self.execute(command, now())?;
        self.reap()?;
        Ok(reply)
    }

    fn execute(&mut self, command: SessionCommand, time: i64) -> Result<Vec<Session>, Error> {
        use SessionCommand::*;
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM sessions WHERE expires_at <= ?1", [time])?;
        let lease = |ttl| deadline(time, ttl).ok_or(Error::Invalid);
        let target = match &command {
            Init { path, name } => {
                let root = crate::workspace::worktree(path)?;
                let path = root.to_str().ok_or(Error::BadTree)?;
                let existing=tx.query_row("SELECT s.id,s.name FROM worktrees w JOIN sessions s ON w.session_id=s.id WHERE w.path=?1",[path],|row|Ok((row.get::<_,i64>(0)?,row.get::<_,String>(1)?))).optional()?;
                if let Some((id, bound)) = existing {
                    if name.as_ref().is_some_and(|n| *n != bound) {
                        return Err(Error::TreeBusy);
                    }
                    Some(id)
                } else {
                    let default_name = root
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("project")
                        .chars()
                        .take(63)
                        .map(|c| {
                            if c.is_ascii_alphanumeric() || c == '_' {
                                c
                            } else {
                                '-'
                            }
                        })
                        .collect::<String>();
                    let id =
                        insert_session(&tx, name.as_deref().unwrap_or(&default_name), time, None)?;
                    tx.execute(
                        "INSERT INTO worktrees(session_id,path) VALUES(?1,?2)",
                        params![id, path],
                    )?;
                    Some(id)
                }
            }
            Create { name, ttl } => Some(insert_session(
                &tx,
                name,
                time,
                ttl.map(lease).transpose()?,
            )?),
            List => None,
            Inspect { id } | Delete { id } => Some(*id),
            Renew { id, ttl } => {
                tx.execute(
                    "UPDATE sessions SET expires_at=?1 WHERE id=?2 AND expires_at IS NOT NULL",
                    params![lease(*ttl)?, id],
                )?;
                Some(*id)
            }
        };
        let sessions=tx.prepare("SELECT id,name,created_at,expires_at FROM sessions WHERE ?1 IS NULL OR id=?1 ORDER BY id")?
            .query_map([target],|r|Ok(Session{id:r.get(0)?,name:r.get(1)?,created_at:r.get(2)?,expires_at:r.get(3)?}))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if target.is_some() && sessions.is_empty() {
            return Err(Error::Missing);
        }
        match command {
            Delete { id } => {
                tx.execute("DELETE FROM sessions WHERE id=?1", [id])?;
            }
            Renew { .. } if sessions[0].expires_at.is_none() => return Err(Error::Persistent),
            _ => {}
        }
        tx.commit()?;
        Ok(sessions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SessionCommand::*;
    #[test]
    fn expiry_prevents_renewal_and_id_reuse() {
        let mut db = Store::open(Path::new(":memory:")).unwrap();
        let create = || Create {
            name: "one".into(),
            ttl: Some(1),
        };
        let id = db.execute(create(), 100).unwrap()[0].id;
        assert!(db.execute(Inspect { id }, 1099).is_ok());
        assert!(matches!(
            db.execute(Renew { id, ttl: 10 }, 1100),
            Err(Error::Missing)
        ));
        let new_id = db.execute(create(), 1100).unwrap()[0].id;
        assert_ne!(id, new_id);
        assert!(matches!(
            db.execute(Delete { id }, 1101),
            Err(Error::Missing)
        ));
        assert_eq!(db.execute(List, 1101).unwrap()[0].id, new_id);
    }
}
