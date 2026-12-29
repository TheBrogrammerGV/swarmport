use crate::sessions::{Error, Store, now};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};
use swarmport_protocol::{API_VERSION, Diagnostics, ProxyStats, SessionEvent};

pub struct Telemetry {
    start: Instant,
    pub proxy: Arc<Mutex<ProxyStats>>,
}

impl Telemetry {
    pub fn new(db: &rusqlite::Connection) -> rusqlite::Result<Self> {
        // Temporary triggers track committed mutations, including expiry during a command.
        db.execute_batch("
            CREATE TEMP TABLE events(timestamp_ms INTEGER,session_id INTEGER,action TEXT);
            CREATE TEMP TRIGGER created AFTER INSERT ON sessions BEGIN
                INSERT INTO events VALUES(NEW.created_at,NEW.id,'created');
            END;
            CREATE TEMP TRIGGER renewed AFTER UPDATE OF expires_at ON sessions BEGIN
                INSERT INTO events VALUES(CAST(unixepoch('subsec')*1000 AS INTEGER),NEW.id,'renewed');
            END;
            CREATE TEMP TRIGGER removed AFTER DELETE ON sessions BEGIN
                INSERT INTO events VALUES(CAST(unixepoch('subsec')*1000 AS INTEGER),OLD.id,
                    CASE WHEN OLD.expires_at <= unixepoch('subsec')*1000 THEN 'expired' ELSE 'deleted' END);
            END;
            CREATE TEMP TRIGGER trim_events AFTER INSERT ON events BEGIN
                DELETE FROM events WHERE rowid <= NEW.rowid - 64;
            END;")?;
        Ok(Self {
            start: Instant::now(),
            proxy: Arc::default(),
        })
    }
}

impl Store {
    pub fn diagnostics(&self) -> Result<Diagnostics, Error> {
        let (sessions, services): (u32, u32) = self.db.query_row(
            "SELECT count(DISTINCT s.id),count(r.name) FROM sessions s
             LEFT JOIN registry r ON s.id=r.session_id
             WHERE s.expires_at IS NULL OR s.expires_at>?1",
            [now()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let events = self
            .db
            .prepare("SELECT timestamp_ms,session_id,action FROM events ORDER BY rowid DESC")?
            .query_map([], |row| {
                Ok(SessionEvent {
                    timestamp_ms: row.get(0)?,
                    session_id: row.get(1)?,
                    action: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Diagnostics {
            api_version: API_VERSION,
            uptime_ms: self.telemetry.start.elapsed().as_millis() as u64,
            revision: self.routes.as_ref().map(|r| r.borrow().revision),
            sessions: sessions.into(),
            services: services.into(),
            processes: self.children.len(),
            proxy: self
                .telemetry
                .proxy
                .lock()
                .map_err(|_| Error::Storage)?
                .clone(),
            events,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use swarmport_protocol::SessionCommand;

    #[test]
    fn events_are_bounded_and_track_expiry() {
        let mut db = Store::open(Path::new(":memory:")).unwrap();
        let id = db
            .run(SessionCommand::Create {
                name: "test".into(),
                ttl: Some(60),
            })
            .unwrap()[0]
            .id;
        for _ in 0..80 {
            db.run(SessionCommand::Renew { id, ttl: 60 }).unwrap();
        }
        db.db
            .execute("UPDATE sessions SET expires_at=0", [])
            .unwrap();
        db.sweep().unwrap();
        let report = db.diagnostics().unwrap();
        assert_eq!(report.events.len(), 64);
        assert_eq!(report.events[0].action, "expired");
        assert_eq!(report.events[1].action, "renewed");
        assert_eq!(report.sessions, 0);
    }
}
