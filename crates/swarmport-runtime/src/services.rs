use crate::sessions::{Error, Store, now};
use rusqlite::{Transaction, params};
use std::collections::HashSet;
use swarmport_domain::{valid_endpoint, valid_name};
use swarmport_protocol::{Service, ServiceAction, ServiceCommand};

fn managed(tx: &Transaction<'_>, id: i64, name: &str) -> Result<bool, Error> {
    Ok(tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM managed WHERE session_id=?1 AND name=?2)",
        params![id, name],
        |r| r.get(0),
    )?)
}

fn put(tx: &Transaction<'_>, id: i64, service: &Service, update: bool) -> Result<(), Error> {
    if !valid_name(&service.name) || !valid_endpoint(service.address) {
        return Err(Error::InvalidService);
    }
    if managed(tx, id, &service.name)? {
        return Err(Error::Managed);
    }
    let changed = tx.execute(
        "INSERT INTO services(session_id,name,address) VALUES (?1,?2,?3)
         ON CONFLICT(session_id,name) DO UPDATE SET address=excluded.address WHERE ?4",
        params![id, service.name, service.address.to_string(), update],
    )?;
    if changed == 0 {
        return Err(Error::Conflict);
    }
    Ok(())
}

impl Store {
    pub fn services(&mut self, request: ServiceCommand) -> Result<Vec<Service>, Error> {
        use ServiceAction::*;
        let id = request.session_id;
        let tx = self.db.transaction()?;
        let active=tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND (expires_at IS NULL OR expires_at>?2))",
            params![id,now()],|row|row.get::<_,bool>(0))?;
        if !active {
            return Err(Error::Missing);
        }
        let filter = match &request.command {
            Register { service } => {
                put(&tx, id, service, false)?;
                Some(&service.name)
            }
            Apply { services } => {
                let mut names = HashSet::new();
                if services.is_empty() {
                    return Err(Error::InvalidService);
                }
                for service in services {
                    if !names.insert(&service.name) {
                        return Err(Error::InvalidService);
                    }
                    put(&tx, id, service, true)?;
                }
                None
            }
            Resolve { name } | Unregister { name } => Some(name),
            List => None,
        };
        if filter.is_some_and(|name| !valid_name(name)) {
            return Err(Error::InvalidService);
        }
        let count: i64 = tx.query_row(
            "SELECT count(*) FROM registry WHERE session_id=?1",
            [id],
            |r| r.get(0),
        )?;
        if count > 64 {
            return Err(Error::ServiceFull);
        }
        let services=tx.prepare(
            "SELECT name,address FROM registry WHERE session_id=?1 AND (?2 IS NULL OR name=?2) ORDER BY name"
        )?.query_map(params![id,filter],|row| {
            let address:String=row.get(1)?;
            Ok(Service{name:row.get(0)?,address:address.parse().map_err(|_|rusqlite::Error::InvalidQuery)?})
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        if filter.is_some() && services.is_empty() {
            return Err(Error::ServiceMissing);
        }
        if let Unregister { name } = &request.command {
            if managed(&tx, id, name)? {
                return Err(Error::Managed);
            }
            tx.execute(
                "DELETE FROM services WHERE session_id=?1 AND name=?2",
                params![id, filter],
            )?;
        }
        tx.commit()?;
        Ok(services)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use swarmport_protocol::SessionCommand;

    #[test]
    fn expired_sessions_are_inaccessible_before_sweep_and_cascade_afterward() {
        let mut db = Store::open(Path::new(":memory:")).unwrap();
        let session_id = db
            .run(SessionCommand::Create {
                name: "test".into(),
                ttl: Some(60),
            })
            .unwrap()[0]
            .id;
        let command = |command| ServiceCommand {
            session_id,
            command,
        };
        db.services(command(ServiceAction::Register {
            service: Service {
                name: "web".into(),
                address: "127.0.0.1:8000".parse().unwrap(),
            },
        }))
        .unwrap();
        db.db
            .execute("UPDATE sessions SET expires_at=0", [])
            .unwrap();
        assert!(matches!(
            db.services(command(ServiceAction::List)),
            Err(Error::Missing)
        ));
        db.sweep().unwrap();
        assert_eq!(
            db.db
                .query_row("SELECT count(*) FROM registry", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
