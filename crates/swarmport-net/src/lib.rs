//! Loopback HTTP/1 proxy. Route lookup never calls the control database.
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode, body::Incoming, client, server,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};
use swarmport_protocol::ProxyStats;
use tokio::{net::TcpStream, sync::watch, time::timeout};

#[derive(Default)]
pub struct Routes {
    pub expires_at: Option<i64>,
    pub services: HashMap<String, SocketAddr>,
}

#[derive(Clone, Copy)]
pub struct Grant {
    pub session: i64,
    pub base: Option<i64>,
}

#[derive(Default)]
pub struct Snapshot {
    pub revision: u64,
    pub sessions: HashMap<i64, Routes>,
    pub grants: HashMap<String, Grant>,
}

impl Snapshot {
    fn lookup(&self, token: &str, name: &str, now: i64) -> Result<SocketAddr, StatusCode> {
        let grant = self.grants.get(token).ok_or(StatusCode::UNAUTHORIZED)?;
        self.resolve(*grant, name, now).map(|(_, addr)| addr)
    }

    /// Use the same override and fallback rules for forwarding and diagnostics.
    pub fn resolve(
        &self,
        grant: Grant,
        name: &str,
        now: i64,
    ) -> Result<(&'static str, SocketAddr), StatusCode> {
        let active = |id: &i64| {
            self.sessions
                .get(id)
                .filter(|r| r.expires_at.is_none_or(|end| end > now))
        };
        let session = active(&grant.session).ok_or(StatusCode::UNAUTHORIZED)?;
        if let Some(addr) = session.services.get(name) {
            return Ok(("session", *addr));
        }
        grant
            .base
            .as_ref()
            .and_then(active)
            .and_then(|base| base.services.get(name))
            .map(|addr| ("base", *addr))
            .ok_or(StatusCode::NOT_FOUND)
    }
}

const MAX_BODY: usize = 8 * 1024 * 1024;
type Reply = Response<Full<Bytes>>;

fn strip(headers: &mut HeaderMap) {
    let names: Vec<_> = headers
        .get_all("connection")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|line| line.split(','))
        .map(|name| name.trim().to_owned())
        .collect();
    for name in names {
        headers.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
        "x-swarmport-token",
        "x-swarmport-service",
        "x-swarmport-revision",
    ] {
        headers.remove(name);
    }
}

fn single<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    let mut values = headers.get_all(key).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

async fn forward(
    req: Request<Incoming>,
    routes: watch::Receiver<Snapshot>,
) -> Result<Reply, StatusCode> {
    use StatusCode as Code;
    if req.method() == Method::CONNECT
        || req.uri().authority().is_some()
        || !req.uri().path().starts_with('/')
        || req.headers().contains_key("upgrade")
    {
        return Err(Code::BAD_REQUEST);
    }
    let token = single(req.headers(), "x-swarmport-token").ok_or(Code::UNAUTHORIZED)?;
    let name = single(req.headers(), "x-swarmport-service").ok_or(Code::BAD_REQUEST)?;
    let (address, revision) = {
        let snapshot = routes.borrow();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| Code::INTERNAL_SERVER_ERROR)?
            .as_millis() as i64;
        (snapshot.lookup(token, name, now)?, snapshot.revision)
    };
    if !address.ip().is_loopback() {
        return Err(Code::BAD_GATEWAY);
    }
    let (mut parts, body) = req.into_parts();
    strip(&mut parts.headers);
    parts.headers.insert(
        "host",
        address.to_string().parse().map_err(|_| Code::BAD_GATEWAY)?,
    );
    let bytes = Limited::new(body, MAX_BODY)
        .collect()
        .await
        .map_err(|_| Code::PAYLOAD_TOO_LARGE)?
        .to_bytes();
    let stream = TcpStream::connect(address)
        .await
        .map_err(|_| Code::BAD_GATEWAY)?;
    let (mut sender, connection) = client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| Code::BAD_GATEWAY)?;
    tokio::spawn(connection);
    let response = sender
        .send_request(Request::from_parts(parts, Full::new(bytes)))
        .await
        .map_err(|_| Code::BAD_GATEWAY)?;
    let (mut parts, body) = response.into_parts();
    strip(&mut parts.headers);
    parts.headers.insert(
        "cache-control",
        hyper::header::HeaderValue::from_static("no-store"),
    );
    parts
        .headers
        .insert("x-swarmport-revision", revision.into());
    let bytes = Limited::new(body, MAX_BODY)
        .collect()
        .await
        .map_err(|_| Code::BAD_GATEWAY)?
        .to_bytes();
    Ok(Response::from_parts(parts, Full::new(bytes)))
}

pub async fn serve_connection(
    stream: TcpStream,
    routes: watch::Receiver<Snapshot>,
    stats: Arc<Mutex<ProxyStats>>,
) {
    let service = service_fn(move |req| {
        let routes = routes.clone();
        let stats = stats.clone();
        async move {
            let start = Instant::now();
            let result = timeout(Duration::from_secs(10), forward(req, routes))
                .await
                .unwrap_or(Err(StatusCode::GATEWAY_TIMEOUT));
            if let Ok(mut stats) = stats.lock() {
                let elapsed = start.elapsed().as_micros() as u64;
                stats.requests += 1;
                stats.total_us = stats.total_us.saturating_add(elapsed);
                stats.max_us = stats.max_us.max(elapsed);
                match &result {
                    Ok(_) => stats.forwarded += 1,
                    Err(StatusCode::UNAUTHORIZED) => stats.denied += 1,
                    Err(StatusCode::NOT_FOUND) => stats.missing += 1,
                    Err(_) => stats.failures += 1,
                }
            }
            Ok::<_, Infallible>(result.unwrap_or_else(|code| {
                let mut reply = Response::new(Full::new(Bytes::new()));
                *reply.status_mut() = code;
                reply
            }))
        }
    });
    let connection = server::conn::http1::Builder::new()
        .keep_alive(false)
        .serve_connection(TokioIo::new(stream), service);
    let _ = timeout(Duration::from_secs(15), connection).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expiry_blocks_fallback_at_the_deadline() {
        let mut snapshot = Snapshot::default();
        snapshot.grants.insert(
            "test".into(),
            Grant {
                session: 1,
                base: Some(2),
            },
        );
        snapshot.sessions.insert(
            1,
            Routes {
                expires_at: Some(100),
                ..Default::default()
            },
        );
        let address = "127.0.0.1:9000".parse().unwrap();
        snapshot
            .sessions
            .entry(2)
            .or_default()
            .services
            .insert("api".into(), address);
        assert_eq!(snapshot.lookup("test", "api", 99), Ok(address));
        assert_eq!(
            snapshot.lookup("test", "api", 100),
            Err(StatusCode::UNAUTHORIZED)
        );
    }
}
