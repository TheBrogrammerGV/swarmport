//! Same-user HTTP/1 control plane over Unix domain sockets.
use anyhow::{Context, Result, ensure};
use bytes::Bytes;
use devmesh_protocol::{API_VERSION, STATUS_PATH, Status};
use http_body_util::{BodyExt, Empty, Full, Limited};
use hyper::{Method, Request, Response, StatusCode, client, server, service::service_fn};
use hyper_util::rt::TokioIo;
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
    eprintln!("DevMesh listening on {}", path.display());
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = interrupt.recv() => break,
            _ = terminate.recv() => break,
            Some(_) = connections.join_next() => {},
            accepted = listener.accept(), if connections.len() < 64 => {
                let (stream, _) = accepted?;
                let authorized = stream.peer_cred().is_ok_and(|peer| peer.uid() == uid());
                connections.spawn(async move {
                    let service = service_fn(move |req: Request<hyper::body::Incoming>| async move {
                        Ok::<_, Infallible>(response(req.method(), req.uri().path(), authorized))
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
        let req = Request::get(STATUS_PATH)
            .header("host", "localhost")
            .body(Empty::<Bytes>::new())?;
        let reply = sender.send_request(req).await?;
        ensure!(
            reply.status() == StatusCode::OK,
            "daemon returned {}",
            reply.status()
        );
        let bytes = Limited::new(reply.into_body(), 16384)
            .collect()
            .await
            .map_err(anyhow::Error::from_boxed)?
            .to_bytes();
        let status: Status = serde_json::from_slice(&bytes).context("invalid status response")?;
        ensure!(
            status.api_version == API_VERSION,
            "unsupported API version {}",
            status.api_version
        );
        Ok(status)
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
