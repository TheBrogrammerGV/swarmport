use crate::sessions::{Error, Store, now};
use swarmport_net::{Grant, Routes, Snapshot};
use swarmport_protocol::TokenRequest;

impl Store {
    // Called under the control mutation lock. On failure withdraw all routes
    // so a stale registration cannot survive a successful database delete.
    pub fn publish(&self) -> Result<(), Error> {
        let Some(sender) = &self.routes else {
            return Ok(());
        };
        let revision = sender.borrow().revision + 1;
        match self.snapshot(revision) {
            Ok(snapshot) => {
                sender.send_replace(snapshot);
                Ok(())
            }
            Err(err) => {
                sender.send_replace(Snapshot {
                    revision,
                    ..Default::default()
                });
                Err(err)
            }
        }
    }

    fn snapshot(&self, revision: u64) -> Result<Snapshot, Error> {
        let mut snapshot = Snapshot {
            revision,
            ..Default::default()
        };
        let mut stmt = self.db.prepare(
            "SELECT s.id,s.expires_at,r.name,r.address FROM sessions s
             LEFT JOIN registry r ON r.session_id=s.id
             WHERE s.expires_at IS NULL OR s.expires_at>?1",
        )?;
        let mut rows = stmt.query([now()])?;
        while let Some(row) = rows.next()? {
            let routes = snapshot.sessions.entry(row.get(0)?).or_insert(Routes {
                expires_at: row.get(1)?,
                ..Default::default()
            });
            if let Some(name) = row.get::<_, Option<String>>(2)? {
                let addr: String = row.get(3)?;
                routes
                    .services
                    .insert(name, addr.parse().map_err(|_| Error::Storage)?);
            }
        }
        if let Some(sender) = &self.routes {
            snapshot.grants = sender.borrow().grants.clone();
            snapshot
                .grants
                .retain(|_, g| snapshot.sessions.contains_key(&g.session));
        }
        Ok(snapshot)
    }

    pub fn issue(&self, req: TokenRequest) -> Result<String, Error> {
        let sender = self.routes.as_ref().ok_or(Error::ProxyDisabled)?;
        let revision = sender.borrow().revision + 1;
        let mut snapshot = self.snapshot(revision)?;
        if !snapshot.sessions.contains_key(&req.session_id)
            || req
                .base
                .is_some_and(|id| !snapshot.sessions.contains_key(&id))
        {
            return Err(Error::Missing);
        }
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| Error::Storage)?;
        let token = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        snapshot
            .grants
            .retain(|_, grant| grant.session != req.session_id);
        snapshot.grants.insert(
            token.clone(),
            Grant {
                session: req.session_id,
                base: req.base,
            },
        );
        sender.send_replace(snapshot);
        Ok(token)
    }
}

impl Store {
    pub fn explain(
        &self,
        req: swarmport_protocol::ExplainRequest,
    ) -> Result<swarmport_protocol::RouteExplanation, Error> {
        let id = req.session_id;
        if !self.active(id)? {
            return Err(Error::Missing);
        }
        if !swarmport_domain::valid_name(&req.name) {
            return Err(Error::InvalidService);
        }
        let mut reply = swarmport_protocol::RouteExplanation {
            api_version: swarmport_protocol::API_VERSION,
            session_id: id,
            name: req.name,
            revision: None,
            decision: "proxy_disabled".into(),
            address: None,
        };
        if let Some(sender) = &self.routes {
            let snapshot = sender.borrow();
            reply.revision = Some(snapshot.revision);
            if let Some(grant) = snapshot.grants.values().find(|g| g.session == id) {
                match snapshot.resolve(*grant, &reply.name, now()) {
                    Ok((source, address)) => {
                        reply.decision = source.into();
                        reply.address = Some(address);
                    }
                    Err(hyper::StatusCode::NOT_FOUND) => reply.decision = "no_route".into(),
                    _ => return Err(Error::Missing),
                }
            } else {
                reply.decision = "no_credential".into();
            }
        }
        Ok(reply)
    }
}
