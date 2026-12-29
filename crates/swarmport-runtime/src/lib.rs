//! Same-user HTTP/1 control plane over Unix domain sockets.
mod workspace;
use swarmport_protocol::{
    ProcessInfo, WORKSPACE_PATH, WorkspaceAction, WorkspaceReply, WorkspaceRequest,
};
mod up;
mod worktrees;
use swarmport_protocol::{WORKTREE_PATH, WorktreeCommand, WorktreeReply};
mod diagnostics;
use swarmport_protocol::{DIAGNOSTICS_PATH, Diagnostics};
mod routing;
use swarmport_protocol::{EXPLAIN_PATH, ExplainRequest, RouteExplanation};
mod services;
use std::net::SocketAddr;
use swarmport_protocol::{TOKEN_PATH, TokenReply, TokenRequest};
use tokio::net::TcpListener;
mod sessions;
use anyhow::{Context, Result, anyhow, bail, ensure};
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Method, Request, Response, StatusCode, client, server, service::service_fn};
use hyper_util::rt::TokioIo;
use sessions::{Error, Store};
use std::sync::{Arc, Mutex};
use std::{
    convert::Infallible,
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::Path,
    time::{Duration, Instant},
};
use swarmport_protocol::{API_VERSION, STATUS_PATH, STOP_PATH, Status};
use swarmport_protocol::{SERVICE_PATH, ServiceCommand, ServiceReply};
use swarmport_protocol::{SESSION_PATH, SessionCommand, SessionReply};
use tokio::{
    net::{TcpStream, UnixListener, UnixStream},
    signal::unix::{SignalKind, signal},
    task::JoinSet,
    time::timeout,
};

const DEADLINE: Duration = Duration::from_secs(5);

fn uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

fn check_directory(path: &Path, create: bool) -> Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if create {
        match fs::DirBuilder::new().mode(0o700).create(dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
    }
    let meta = dir
        .symlink_metadata()
        .context("cannot access socket directory")?;
    ensure!(
        meta.is_dir() && meta.uid() == uid() && meta.mode() & 0o077 == 0,
        "socket directory must be private (0700), owned by this user and not a symlink"
    );
    Ok(())
}

struct SocketGuard<'a> {
    path: &'a Path,
    original: fs::Metadata,
}

impl Drop for SocketGuard<'_> {
    fn drop(&mut self) {
        if self.path.symlink_metadata().is_ok_and(|current| {
            current.dev() == self.original.dev() && current.ino() == self.original.ino()
        }) {
            let _ = fs::remove_file(self.path);
        }
    }
}

fn response(
    method: &Method,
    path: &str,
    authorized: bool,
    proxy: Option<SocketAddr>,
) -> Response<Full<Bytes>> {
    let (code, body) = if !authorized {
        (StatusCode::FORBIDDEN, r#"{"error":"forbidden"}"#.to_owned())
    } else if path != STATUS_PATH {
        (StatusCode::NOT_FOUND, r#"{"error":"not_found"}"#.to_owned())
    } else if method != Method::GET {
        (
            StatusCode::METHOD_NOT_ALLOWED,
            r#"{"error":"method_not_allowed"}"#.to_owned(),
        )
    } else {
        let status = Status {
            api_version: API_VERSION,
            daemon_version: env!("CARGO_PKG_VERSION").into(),
            pid: std::process::id(),
            proxy,
        };
        (StatusCode::OK, serde_json::json!(status).to_string())
    };
    json_response(code, body)
}

fn json_response(code: StatusCode, body: String) -> Response<Full<Bytes>> {
    let mut builder = Response::builder()
        .status(code)
        .header("content-type", "application/json")
        .header("cache-control", "no-store");
    if code == StatusCode::METHOD_NOT_ALLOWED {
        builder = builder.header("allow", "GET");
    }
    builder
        .body(Full::new(Bytes::from(body)))
        .expect("static response headers")
}

fn failure(code: StatusCode, reason: &str) -> Response<Full<Bytes>> {
    json_response(code, serde_json::json!({"error":reason}).to_string())
}

async fn handle(
    req: Request<hyper::body::Incoming>,
    authorized: bool,
    store: Arc<Mutex<Store>>,
    proxy: Option<SocketAddr>,
    shutdown: Arc<tokio::sync::Notify>,
) -> Response<Full<Bytes>> {
    if authorized && req.uri().path() == STOP_PATH {
        if req.method() != Method::POST {
            return failure(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed");
        }
        shutdown.notify_one();
        return json_response(
            StatusCode::OK,
            serde_json::json!({"stopping":true}).to_string(),
        );
    }
    if authorized && req.uri().path() == DIAGNOSTICS_PATH {
        if req.method() != Method::GET {
            return failure(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed");
        }
        return match tokio::task::spawn_blocking(move || {
            store.lock().map_err(|_| Error::Storage)?.diagnostics()
        })
        .await
        {
            Ok(Ok(report)) => json_response(StatusCode::OK, serde_json::json!(report).to_string()),
            _ => failure(StatusCode::INTERNAL_SERVER_ERROR, "diagnostics_failed"),
        };
    }
    let explain_request = req.uri().path() == EXPLAIN_PATH;
    let workspace_request = req.uri().path() == WORKSPACE_PATH;
    let worktree_request = req.uri().path() == WORKTREE_PATH;
    let token_request = req.uri().path() == TOKEN_PATH;
    let service_request = req.uri().path() == SERVICE_PATH;
    if !authorized
        || (!explain_request
            && !workspace_request
            && !worktree_request
            && !token_request
            && !service_request
            && req.uri().path() != SESSION_PATH)
    {
        return response(req.method(), req.uri().path(), authorized, proxy);
    }
    if req.method() != Method::POST {
        let mut reply = failure(StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed");
        reply
            .headers_mut()
            .insert("allow", hyper::header::HeaderValue::from_static("POST"));
        return reply;
    }
    let Ok(body) = Limited::new(req.into_body(), if service_request { 16384 } else { 4096 })
        .collect()
        .await
    else {
        return failure(StatusCode::PAYLOAD_TOO_LARGE, "request_too_large");
    };
    let body = body.to_bytes();
    let result = tokio::task::spawn_blocking(move || {
        let mut store = store.lock().map_err(|_| Error::Storage)?;
        if explain_request {
            let cmd = serde_json::from_slice(&body).map_err(|_| Error::BadCommand)?;
            Ok(serde_json::json!(store.explain(cmd)?))
        } else if workspace_request {
            let cmd = serde_json::from_slice(&body).map_err(|_| Error::BadCommand)?;
            Ok(serde_json::json!(store.workspace(cmd)?))
        } else if worktree_request {
            let cmd = serde_json::from_slice(&body).map_err(|_| Error::BadCommand)?;
            Ok(serde_json::json!(store.worktree(cmd)?))
        } else if token_request {
            let req = serde_json::from_slice(&body).map_err(|_| Error::BadCommand)?;
            let token = store.issue(req)?;
            Ok(serde_json::json!(TokenReply {
                api_version: API_VERSION,
                token
            }))
        } else if service_request {
            let cmd: ServiceCommand =
                serde_json::from_slice(&body).map_err(|_| Error::BadCommand)?;
            let session_id = cmd.session_id;
            use swarmport_protocol::ServiceAction;
            let mutation = !matches!(
                cmd.command,
                ServiceAction::List | ServiceAction::Resolve { .. }
            );
            let services = store.services(cmd)?;
            if mutation {
                store.publish()?;
            }
            Ok(serde_json::json!(ServiceReply {
                api_version: API_VERSION,
                session_id,
                services
            }))
        } else {
            let cmd = serde_json::from_slice(&body).map_err(|_| Error::BadCommand)?;
            let mutation = !matches!(cmd, SessionCommand::List | SessionCommand::Inspect { .. });
            let sessions = store.run(cmd)?;
            if mutation {
                store.publish()?;
            }
            Ok(serde_json::json!(SessionReply {
                api_version: API_VERSION,
                sessions
            }))
        }
    })
    .await;
    match result {
        Ok(Ok(reply)) => json_response(StatusCode::OK, reply.to_string()),
        Ok(Err(Error::BadTree)) => {
            failure(StatusCode::BAD_REQUEST, "valid_bound_git_worktree_required")
        }
        Ok(Err(Error::TreeBusy)) => failure(StatusCode::CONFLICT, "worktree_in_use"),
        Ok(Err(Error::SessionBound)) => {
            failure(StatusCode::CONFLICT, "session_bound_to_another_worktree")
        }
        Ok(Err(Error::DefaultNameTaken)) => {
            failure(StatusCode::CONFLICT, "default_session_name_in_use")
        }
        Ok(Err(Error::ProcessMissing)) => failure(StatusCode::NOT_FOUND, "process_not_found"),
        Ok(Err(Error::ProcessFull)) => failure(StatusCode::CONFLICT, "process_limit_reached"),
        Ok(Err(Error::Spawn)) => failure(StatusCode::BAD_REQUEST, "cannot_launch_process"),
        Ok(Err(Error::Managed)) => failure(StatusCode::CONFLICT, "stop_managed_process_first"),
        Ok(Err(Error::ProxyDisabled)) => failure(StatusCode::CONFLICT, "proxy_disabled"),
        Ok(Err(Error::BadCommand)) => failure(StatusCode::BAD_REQUEST, "invalid_command"),
        Ok(Err(Error::InvalidService)) => failure(StatusCode::BAD_REQUEST, "invalid_service"),
        Ok(Err(Error::ServiceMissing)) => failure(StatusCode::NOT_FOUND, "service_not_found"),
        Ok(Err(Error::ServiceFull)) => failure(StatusCode::CONFLICT, "service_limit_reached"),
        Ok(Err(Error::Invalid)) => failure(StatusCode::BAD_REQUEST, "invalid_name_or_ttl"),
        Ok(Err(Error::Conflict)) => failure(StatusCode::CONFLICT, "name_in_use"),
        Ok(Err(Error::Missing)) => failure(StatusCode::NOT_FOUND, "session_missing_or_expired"),
        Ok(Err(Error::Persistent)) => failure(StatusCode::CONFLICT, "persistent_session"),
        Ok(Err(Error::Full)) => failure(StatusCode::CONFLICT, "session_limit_reached"),
        _ => failure(StatusCode::INTERNAL_SERVER_ERROR, "storage_failure"),
    }
}

pub async fn serve(path: &Path, bind: Option<SocketAddr>) -> Result<()> {
    let tcp = if let Some(address) = bind {
        ensure!(address.ip().is_loopback(), "proxy must bind to loopback");
        Some(TcpListener::bind(address).await?)
    } else {
        None
    };
    let proxy = tcp.as_ref().map(TcpListener::local_addr).transpose()?;
    let mut traffic = JoinSet::new();
    let (sender, routes) = tokio::sync::watch::channel(swarmport_net::Snapshot::default());
    check_directory(path, true)?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let listener = UnixListener::bind(path).context("cannot bind control socket")?;
    let _guard = SocketGuard {
        path,
        original: path.symlink_metadata()?,
    };
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    let mut db_path = path.as_os_str().to_owned();
    db_path.push(".sqlite3");
    let mut db = Store::open(Path::new(&db_path))?;
    if let Some(address) = proxy {
        db.routes = Some(sender);
        db.publish()
            .map_err(|_| anyhow::anyhow!("cannot load routing table"))?;
        eprintln!("SwarmPort proxy on {address}");
    }
    let stats = db.telemetry.proxy.clone();
    let store = Arc::new(Mutex::new(db));
    let mut sweep = tokio::time::interval(Duration::from_secs(1));
    eprintln!("SwarmPort listening on {}", path.display());
    let mut connections = JoinSet::new();
    let shutdown = Arc::new(tokio::sync::Notify::new());
    loop {
        tokio::select! {
            _ = shutdown.notified() => break,
            _ = interrupt.recv() => break,
            _ = terminate.recv() => break,
            _ = sweep.tick() => {
                let store=store.clone();
                tokio::task::spawn_blocking(move || store.lock().expect("session store").sweep()).await?.map_err(|_|anyhow::anyhow!("session cleanup failed"))?;
            }
            Some(_) = traffic.join_next()=>{},
            accepted=async {tcp.as_ref().expect("enabled proxy").accept().await}, if tcp.is_some() && traffic.len()<128=>{
                let (stream,_)=accepted?;
                traffic.spawn(swarmport_net::serve_connection(stream,routes.clone(),stats.clone()));
            }
            Some(_) = connections.join_next() => {},
            accepted = listener.accept(), if connections.len() < 64 => {
                let (stream, _) = accepted?;
                let authorized = stream.peer_cred().is_ok_and(|peer| peer.uid() == uid());
                let store=store.clone();
                let shutdown=shutdown.clone();
                connections.spawn(async move {
                    let service = service_fn(move |req: Request<hyper::body::Incoming>| { let store=store.clone(); let shutdown=shutdown.clone(); async move {
                        Ok::<_, Infallible>(handle(req,authorized,store,proxy,shutdown).await) }
                    });
                    let connection = server::conn::http1::Builder::new()
                        .keep_alive(false).serve_connection(TokioIo::new(stream), service);
                    let _ = timeout(DEADLINE, connection).await;
                });
            }
        }
    }
    drop(listener);
    drop(tcp);
    while traffic.join_next().await.is_some() {}
    while connections.join_next().await.is_some() {}
    Ok(())
}

pub async fn stop(path: &Path) -> Result<()> {
    request(
        path,
        Request::post(STOP_PATH).body(Full::new(Bytes::new()))?,
    )
    .await?;
    timeout(Duration::from_secs(25), async {
        while path.try_exists()? {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok::<(), std::io::Error>(())
    })
    .await
    .context("daemon is still draining connections")??;
    Ok(())
}

pub async fn diagnostics(path: &Path) -> Result<Diagnostics> {
    let bytes = request(
        path,
        Request::get(DIAGNOSTICS_PATH).body(Full::new(Bytes::new()))?,
    )
    .await?;
    let report: Diagnostics = serde_json::from_slice(&bytes)?;
    ensure!(report.api_version == API_VERSION, "unsupported API version");
    Ok(report)
}

pub async fn status(path: &Path) -> Result<Status> {
    let bytes = request(
        path,
        Request::get(STATUS_PATH).body(Full::new(Bytes::new()))?,
    )
    .await?;
    let status: Status = serde_json::from_slice(&bytes).context("invalid status response")?;
    ensure!(
        status.api_version == API_VERSION,
        "unsupported API version {}",
        status.api_version
    );
    Ok(status)
}

pub async fn service(path: &Path, command: ServiceCommand) -> Result<ServiceReply> {
    let req = Request::post(SERVICE_PATH)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(serde_json::to_vec(&command)?)))?;
    let reply: ServiceReply = serde_json::from_slice(&request(path, req).await?)?;
    ensure!(
        reply.api_version == API_VERSION && reply.session_id == command.session_id,
        "unexpected service reply"
    );
    Ok(reply)
}

pub async fn explain(path: &Path, command: ExplainRequest) -> Result<RouteExplanation> {
    let req = Request::post(EXPLAIN_PATH)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(serde_json::to_vec(&command)?)))?;
    let reply: RouteExplanation = serde_json::from_slice(&request(path, req).await?)?;
    ensure!(
        reply.api_version == API_VERSION
            && reply.session_id == command.session_id
            && reply.name == command.name,
        "unexpected route reply"
    );
    Ok(reply)
}

#[derive(Debug)]
pub struct ControlError {
    pub code: String,
    status: StatusCode,
}
impl std::fmt::Display for ControlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "daemon returned {}: {}", self.status, self.code)
    }
}
impl std::error::Error for ControlError {}

pub async fn workspace(path: &Path, command: WorkspaceRequest) -> Result<WorkspaceReply> {
    let req = Request::post(WORKSPACE_PATH)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(serde_json::to_vec(&command)?)))?;
    let reply: WorkspaceReply = serde_json::from_slice(&request(path, req).await?)?;
    ensure!(
        reply.api_version == API_VERSION && reply.session_id == command.session_id,
        "unexpected workspace reply"
    );
    Ok(reply)
}

/// Resolve a worktree root by the same rules as the daemon.
pub fn worktree_root(path: &Path) -> Option<std::path::PathBuf> {
    worktrees::root(path).ok()
}

pub async fn worktree(path: &Path, command: WorktreeCommand) -> Result<WorktreeReply> {
    let req = Request::post(WORKTREE_PATH)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(serde_json::to_vec(&command)?)))?;
    let reply: WorktreeReply = serde_json::from_slice(&request(path, req).await?)?;
    ensure!(reply.api_version == API_VERSION, "unsupported API version");
    Ok(reply)
}

/// Wait until `process` accepts a TCP connection at its assigned address.
/// Stops the process on failure, SIGINT or SIGTERM and leaves its session in place.
pub async fn wait_ready(
    path: &Path,
    session_id: i64,
    process: &ProcessInfo,
    limit: Duration,
) -> Result<()> {
    let address = process.address.context("process has no assigned address")?;
    let list = || {
        workspace(
            path,
            WorkspaceRequest {
                session_id,
                command: WorkspaceAction::List,
            },
        )
    };
    let owned = |reply: &WorkspaceReply| {
        reply
            .processes
            .iter()
            .any(|p| (&p.name, p.pid) == (&process.name, process.pid))
    };
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let end = Instant::now() + limit;
    let error = loop {
        // Connecting to an unused ephemeral port can pick that port as the source
        // and reach itself.
        let connected = timeout(Duration::from_millis(250), TcpStream::connect(address))
            .await
            .is_ok_and(|stream| {
                stream.is_ok_and(|s| s.local_addr().is_ok_and(|local| local != address))
            });
        // Another program can claim the port after the handoff, so a connection
        // counts only while the launched process is alive.
        let reply = match list().await {
            Ok(reply) => reply,
            Err(err) => break err,
        };
        if !owned(&reply) {
            let outcome = reply
                .completed
                .iter()
                .find(|p| (&p.name, p.pid) == (&process.name, process.pid))
                .map_or_else(|| "unknown outcome".into(), |p| p.outcome());
            bail!(
                "{} ended before accepting connections ({outcome})",
                process.name
            );
        }
        if connected {
            return Ok(());
        }
        if Instant::now() >= end {
            break anyhow!(
                "{} did not accept connections on {address} within {} seconds",
                process.name,
                limit.as_secs()
            );
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(100)) => {}
            _ = interrupt.recv() => break anyhow!("interrupted before {} was ready", process.name),
            _ = terminate.recv() => break anyhow!("terminated before {} was ready", process.name),
        }
    };
    // The name may belong to a newer process by now.
    if list().await.is_ok_and(|reply| owned(&reply)) {
        workspace(
            path,
            WorkspaceRequest {
                session_id,
                command: WorkspaceAction::Stop {
                    name: process.name.clone(),
                },
            },
        )
        .await
        .with_context(|| format!("{error:#}, and {} could not be stopped", process.name))?;
    }
    Err(error)
}

pub async fn token(path: &Path, command: TokenRequest) -> Result<String> {
    let req = Request::post(TOKEN_PATH)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(serde_json::to_vec(&command)?)))?;
    let reply: TokenReply = serde_json::from_slice(&request(path, req).await?)?;
    ensure!(reply.api_version == API_VERSION, "unsupported API version");
    Ok(reply.token)
}

pub async fn session(path: &Path, command: SessionCommand) -> Result<SessionReply> {
    let req = Request::post(SESSION_PATH)
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(serde_json::to_vec(&command)?)))?;
    let reply: SessionReply = serde_json::from_slice(&request(path, req).await?)?;
    ensure!(
        reply.api_version == API_VERSION,
        "unsupported API version {}",
        reply.api_version
    );
    Ok(reply)
}

async fn request(path: &Path, mut req: Request<Full<Bytes>>) -> Result<Bytes> {
    req.headers_mut()
        .insert("host", hyper::header::HeaderValue::from_static("localhost"));
    check_directory(path, false)?;
    timeout(DEADLINE, async {
        let stream = UnixStream::connect(path)
            .await
            .context("cannot connect. Is swarmport daemon running?")?;
        ensure!(
            stream.peer_cred()?.uid() == uid(),
            "unexpected daemon owner"
        );
        let (mut sender, connection) = client::conn::http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(connection);
        let reply = sender.send_request(req).await?;
        let code = reply.status();
        let bytes = Limited::new(reply.into_body(), 16384)
            .collect()
            .await
            .map_err(anyhow::Error::from_boxed)?
            .to_bytes();
        if code != StatusCode::OK {
            let body: serde_json::Value = serde_json::from_slice(&bytes)?;
            let reason = body["error"]
                .as_str()
                .filter(|s| s.len() <= 64 && s.bytes().all(|c| c.is_ascii_lowercase() || c == b'_'))
                .unwrap_or("control_error");
            return Err(ControlError {
                status: code,
                code: reason.into(),
            }
            .into());
        }
        Ok(bytes)
    })
    .await
    .context("daemon request timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unauthorized_peers_cannot_read_status() {
        assert_eq!(
            response(&Method::GET, STATUS_PATH, false, None).status(),
            StatusCode::FORBIDDEN
        );
    }
}
