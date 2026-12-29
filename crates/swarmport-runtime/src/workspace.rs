//! Existing Git worktrees and daemon-owned foreground process groups.
use crate::sessions::{Error, Store, now};
use rusqlite::{OptionalExtension, Transaction, params};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::{
    net::TcpListener,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::Duration,
};
use swarmport_protocol::{
    API_VERSION, CompletedProcess, ProcessInfo, WorkspaceAction, WorkspaceReply, WorkspaceRequest,
};

pub(super) struct Managed {
    session: i64,
    child: Child,
    pub(super) info: ProcessInfo,
}

impl Managed {
    fn pid(&self) -> Pid {
        Pid::from_child(&self.child)
    }
    // Leave the leader unreaped until the group is signalled, preventing PID reuse.
    fn outcome(&self) -> Option<rustix::process::WaitIdStatus> {
        waitid(
            WaitId::Pid(self.pid()),
            WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
        )
        .ok()
        .flatten()
    }
}

impl Drop for Managed {
    fn drop(&mut self) {
        let _ = kill_process_group(self.pid(), Signal::TERM);
        if self.outcome().is_none() {
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = kill_process_group(self.pid(), Signal::KILL);
        let _ = self.child.wait();
    }
}

pub(super) struct Launch<'a> {
    pub session: i64,
    pub root: &'a Path,
    pub name: String,
    pub argv: &'a [String],
    pub http: bool,
}

impl Launch<'_> {
    /// Hold the returned process across commits.
    pub fn run(self, tx: &Transaction<'_>, children: &[Managed]) -> Result<Managed, Error> {
        let Self {
            session,
            root,
            name,
            argv,
            http,
        } = self;
        if !swarmport_domain::valid_name(&name) || argv.is_empty() {
            return Err(Error::BadCommand);
        }
        if children
            .iter()
            .any(|p| p.session == session && p.info.name == name)
        {
            return Err(Error::Conflict);
        }
        if children.len() >= 64 {
            return Err(Error::ProcessFull);
        }
        let mut command = Command::new(&argv[0]);
        command
            .args(&argv[1..])
            .current_dir(root)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .env_clear()
            .env("SWARMPORT_SESSION_ID", session.to_string());
        for key in ["PATH", "HOME", "LANG", "TMPDIR", "USER"] {
            if let Some(val) = std::env::var_os(key) {
                command.env(key, val);
            }
        }
        let address = if http {
            let (count, used): (i64, bool) = tx.query_row(
                "SELECT count(*),coalesce(max(name=?2),0) FROM registry WHERE session_id=?1",
                params![session, name],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if used {
                return Err(Error::Conflict);
            }
            if count >= 64 {
                return Err(Error::ServiceFull);
            }
            let listener = TcpListener::bind("127.0.0.1:0").map_err(|_| Error::Spawn)?;
            let addr = listener.local_addr().map_err(|_| Error::Spawn)?;
            command
                .env("HOST", "127.0.0.1")
                .env("PORT", addr.port().to_string());
            tx.execute(
                "INSERT INTO managed VALUES(?1,?2,?3)",
                params![session, name, addr.to_string()],
            )?;
            Some(addr)
        } else {
            None
        };
        tx.execute(
            "DELETE FROM completed WHERE session_id=?1 AND name=?2",
            params![session, name],
        )?;
        let child = command.spawn().map_err(|_| Error::Spawn)?;
        let info = ProcessInfo {
            name,
            pid: child.id(),
            address,
        };
        Ok(Managed {
            session,
            child,
            info,
        })
    }
}

pub(super) fn worktree(path: &Path) -> Result<PathBuf, Error> {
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

impl Store {
    pub fn reap(&mut self) -> Result<(), Error> {
        let mut changed = false;
        for index in (0..self.children.len()).rev() {
            let p = &self.children[index];
            let outcome = p.outcome();
            let active = self.active(p.session)?;
            if outcome.is_some() || !active {
                if active {
                    self.record(index, outcome)?;
                }
                self.remove_child(index)?;
                changed = true;
            }
        }
        if changed {
            self.publish()?;
        }
        Ok(())
    }

    pub(super) fn active(&self, id: i64) -> Result<bool, Error> {
        Ok(self.db.query_row("SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND (expires_at IS NULL OR expires_at>?2))",params![id,now()],|row|row.get(0))?)
    }

    // Explicit stops are distinct from jobs that exited successfully.
    fn record(
        &self,
        index: usize,
        outcome: Option<rustix::process::WaitIdStatus>,
    ) -> Result<(), Error> {
        let p = &self.children[index];
        let code = outcome.as_ref().and_then(|s| s.exit_status());
        let signal = outcome.as_ref().and_then(|s| s.terminating_signal());
        self.db.execute(
            "INSERT OR REPLACE INTO completed(session_id,name,pid,exit_code,signal,stopped)
            VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                p.session,
                p.info.name,
                p.info.pid,
                code,
                signal,
                outcome.is_none()
            ],
        )?;
        self.db.execute("DELETE FROM completed WHERE rowid IN
            (SELECT rowid FROM completed WHERE session_id=?1 ORDER BY rowid DESC LIMIT -1 OFFSET 16)",[p.session])?;
        Ok(())
    }

    fn remove_child(&mut self, index: usize) -> Result<(), Error> {
        let p = &self.children[index];
        self.db.execute(
            "DELETE FROM managed WHERE session_id=?1 AND name=?2",
            params![p.session, p.info.name],
        )?;
        self.children.swap_remove(index);
        Ok(())
    }

    /// Stop every managed process in a session and return them sorted by name.
    pub(super) fn stop_all(&mut self, session: i64) -> Result<Vec<ProcessInfo>, Error> {
        let mut stopped = Vec::new();
        for index in (0..self.children.len()).rev() {
            if self.children[index].session == session {
                stopped.push(self.children[index].info.clone());
                self.record(index, None)?;
                self.remove_child(index)?;
            }
        }
        stopped.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(stopped)
    }

    pub fn workspace(&mut self, request: WorkspaceRequest) -> Result<WorkspaceReply, Error> {
        use WorkspaceAction::*;
        self.reap()?;
        let id = request.session_id;
        if !self.active(id)? {
            return Err(Error::Missing);
        }
        let mut root = self
            .db
            .query_row(
                "SELECT path FROM worktrees WHERE session_id=?1",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(PathBuf::from);
        match request.command {
            Bind { path } => {
                let tree = worktree(&path)?;
                if root.as_ref() != Some(&tree)
                    && self.db.execute(
                        "INSERT OR IGNORE INTO worktrees(session_id,path) VALUES(?1,?2)",
                        params![id, tree.to_str().ok_or(Error::BadTree)?],
                    )? == 0
                {
                    return Err(Error::TreeBusy);
                }
                root = Some(tree);
            }
            Unbind => {
                if self.children.iter().any(|p| p.session == id) {
                    return Err(Error::TreeBusy);
                }
                self.db
                    .execute("DELETE FROM worktrees WHERE session_id=?1", [id])?;
                root = None;
            }
            List => {}
            Stop { name } => {
                let index = self
                    .children
                    .iter()
                    .position(|p| p.session == id && p.info.name == name)
                    .ok_or(Error::ProcessMissing)?;
                self.record(index, None)?;
                self.remove_child(index)?;
                self.publish()?;
            }
            Start { name, argv, http } => {
                let path = root.as_deref().ok_or(Error::BadTree)?;
                if worktree(path)? != path {
                    return Err(Error::BadTree);
                }
                let tx = self.db.transaction()?;
                let managed = Launch {
                    session: id,
                    root: path,
                    name,
                    argv: &argv,
                    http,
                }
                .run(&tx, &self.children)?;
                tx.commit()?;
                self.children.push(managed);
                self.publish()?;
            }
        }
        let processes = self
            .children
            .iter()
            .filter(|p| p.session == id)
            .map(|p| p.info.clone())
            .collect();
        let completed = self
            .db
            .prepare(
                "SELECT name,pid,exit_code,signal,stopped FROM completed
            WHERE session_id=?1 ORDER BY rowid DESC",
            )?
            .query_map([id], |row| {
                Ok(CompletedProcess {
                    name: row.get(0)?,
                    pid: row.get(1)?,
                    exit_code: row.get(2)?,
                    signal: row.get(3)?,
                    stopped: row.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(WorkspaceReply {
            completed,
            api_version: API_VERSION,
            session_id: id,
            worktree: root,
            processes,
        })
    }
}
