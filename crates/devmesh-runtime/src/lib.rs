//! Same-user HTTP/1 control plane over Unix domain sockets.
mod services;
mod sessions;
use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use devmesh_protocol::{API_VERSION, STATUS_PATH, Status};
use devmesh_protocol::{SERVICE_PATH, ServiceCommand, ServiceReply};
use devmesh_protocol::{SESSION_PATH, SessionCommand, SessionReply};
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
    time::Duration,
};
use tokio::{
    net::{UnixListener, UnixStream},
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

fn response(method: &Method, path: &str, authorized: bool) -> Response<Full<Bytes>> {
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
        };
        (StatusCode::OK, serde_json::json!(status).to_string())
    };
    json_response(code, body)
}

fn json_response(code: StatusCode, body: String) -> Response<Full<Bytes>> {
    let mut builder = Response::builder()
        .status(code)
        .header("content-type", "application/json");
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
) -> Response<Full<Bytes>> {
    let service_request = req.uri().path() == SERVICE_PATH;
    if !authorized || (!service_request && req.uri().path() != SESSION_PATH) {
        return response(req.method(), req.uri().path(), authorized);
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
        if service_request {
            let cmd: ServiceCommand =
                serde_json::from_slice(&body).map_err(|_| Error::BadCommand)?;
            let session_id = cmd.session_id;
            let services = store.services(cmd)?;
            Ok(serde_json::json!(ServiceReply {
                api_version: API_VERSION,
                session_id,
                services
            }))
        } else {
            let cmd = serde_json::from_slice(&body).map_err(|_| Error::BadCommand)?;
            let sessions = store.run(cmd)?;
            Ok(serde_json::json!(SessionReply {
                api_version: API_VERSION,
                sessions
            }))
        }
    })
    .await;
    match result {
        Ok(Ok(reply)) => json_response(StatusCode::OK, reply.to_string()),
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

pub async fn serve(path: &Path) -> Result<()> {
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
    let store = Arc::new(Mutex::new(Store::open(Path::new(&db_path))?));
    let mut sweep = tokio::time::interval(Duration::from_secs(1));
    eprintln!("DevMesh listening on {}", path.display());
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = interrupt.recv() => break,
            _ = terminate.recv() => break,
            _ = sweep.tick() => {
                let store=store.clone();
                tokio::task::spawn_blocking(move || store.lock().expect("session store").sweep()).await??;
            }
            Some(_) = connections.join_next() => {},
            accepted = listener.accept(), if connections.len() < 64 => {
                let (stream, _) = accepted?;
                let authorized = stream.peer_cred().is_ok_and(|peer| peer.uid() == uid());
                let store=store.clone();
                connections.spawn(async move {
                    let service = service_fn(move |req: Request<hyper::body::Incoming>| { let store=store.clone(); async move {
                        Ok::<_, Infallible>(handle(req,authorized,store).await) }
                    });
                    let connection = server::conn::http1::Builder::new()
                        .keep_alive(false).serve_connection(TokioIo::new(stream), service);
                    let _ = timeout(DEADLINE, connection).await;
                });
            }
        }
    }
    drop(listener);
    while connections.join_next().await.is_some() {}
    Ok(())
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
            .context("cannot connect. Is devmesh daemon running?")?;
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
        ensure!(
            code == StatusCode::OK,
            "daemon returned {code}: {}",
            String::from_utf8_lossy(&bytes)
        );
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
            response(&Method::GET, STATUS_PATH, false).status(),
            StatusCode::FORBIDDEN
        );
    }
}
