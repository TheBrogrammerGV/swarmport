use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::{Child, Command},
    time::Duration,
};

fn cli(path: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_devmesh"));
    cmd.arg("--socket").arg(path);
    cmd
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn daemon_lifecycle() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().join("private/control.sock");
    let daemon = start(&path);
    let output = cli(&path).args(["status", "--json"]).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["api_version"], 1);
    assert_eq!(status["pid"], daemon.0.id());
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!cli(&path).arg("daemon").output().unwrap().status.success());
    for (request, code) in [("POST /v1/status", 405), ("GET /v2/status", 404)] {
        let mut socket = UnixStream::connect(&path).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        write!(socket, "{request} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
        let mut reply = String::new();
        socket.read_to_string(&mut reply).unwrap();
        assert!(reply.starts_with(&format!("HTTP/1.1 {code} ")), "{reply}");
    }
    stop(daemon, &path);
}

fn start(path: &Path) -> Daemon {
    let mut daemon = Daemon(cli(path).arg("daemon").spawn().unwrap());
    for _ in 0..250 {
        if path.exists() {
            break;
        }
        assert!(daemon.0.try_wait().unwrap().is_none());
        std::thread::sleep(Duration::from_millis(20));
    }
    daemon
}

fn stop(mut daemon: Daemon, path: &Path) {
    assert!(
        Command::new("kill")
            .args(["-TERM", &daemon.0.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    for _ in 0..300 {
        if let Some(exit) = daemon.0.try_wait().unwrap() {
            assert!(exit.success());
            assert!(!path.exists());
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("daemon did not exit");
}

#[test]
fn missing_socket_and_insecure_directory() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("absent.sock");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let missing = cli(&path).arg("status").output().unwrap();
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("cannot connect"));
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    let denied = cli(&path).arg("daemon").output().unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("private"));
    assert!(!path.exists());
}

fn session(path: &Path, args: &[&str]) -> serde_json::Value {
    let output = cli(path)
        .args(["session", "--json"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["api_version"], 1);
    json["sessions"].clone()
}

#[test]
fn session_restart_and_isolation() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().join("private/control.sock");
    let daemon = start(&path);
    let persistent = session(&path, &["create", "base", "--persistent"]);
    let leased = session(&path, &["create", "feature", "--ttl", "60"]);
    let id = leased[0]["id"].to_string();
    let base = persistent[0]["id"].to_string();
    for args in [
        vec!["create", "feature"],
        vec!["renew", &base, "--ttl", "60"],
        vec!["create", "invalid/name"],
    ] {
        assert!(
            !cli(&path)
                .arg("session")
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    let updated = session(&path, &["renew", &id, "--ttl", "120"]);
    assert!(updated[0]["expires_at"].as_i64().unwrap() > leased[0]["expires_at"].as_i64().unwrap());
    assert_eq!(session(&path, &["inspect", &id]), updated);
    assert_eq!(session(&path, &["inspect", &base]), persistent);
    stop(daemon, &path);
    let daemon = start(&path);
    assert_eq!(session(&path, &["list"]), persistent);
    assert_eq!(session(&path, &["delete", &base]), persistent);
    assert_eq!(session(&path, &["list"]), serde_json::json!([]));
    stop(daemon, &path);
}

fn service(path: &Path, id: &str, args: &[&str]) -> Result<serde_json::Value, String> {
    let result = cli(path)
        .args(["service", "--session", id, "--json"])
        .args(args)
        .output()
        .unwrap();
    if !result.status.success() {
        return Err(String::from_utf8(result.stderr).unwrap());
    }
    let reply: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(reply["session_id"].to_string(), id);
    Ok(reply["services"].clone())
}

#[test]
fn service_discovery_is_scoped_and_atomic() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().join("private/control.sock");
    let daemon = start(&path);
    let a = session(&path, &["create", "a", "--persistent"])[0]["id"].to_string();
    let b = session(&path, &["create", "b"])[0]["id"].to_string();
    let register = ["register", "api", "127.0.0.1:8100"];
    let resolve = ["resolve", "api"];
    let initial = service(&path, &a, &register).unwrap();
    assert!(
        service(&path, &a, &register)
            .unwrap_err()
            .contains("name_in_use")
    );
    assert!(
        service(&path, &b, &resolve)
            .unwrap_err()
            .contains("service_not_found")
    );
    let other = service(&path, &b, &["register", "api", "[::1]:8200"]).unwrap();
    let manifest = dir.path().join("services.json");
    let apply = ["apply", manifest.to_str().unwrap()];
    fs::write(
        &manifest,
        r#"[{"name":"api","address":"127.0.0.1:8300"},{"name":"web","address":"0.0.0.0:8080"}]"#,
    )
    .unwrap();
    assert!(
        service(&path, &a, &apply)
            .unwrap_err()
            .contains("invalid_service")
    );
    assert_eq!(service(&path, &a, &resolve).unwrap(), initial);
    fs::write(
        &manifest,
        r#"[{"name":"api","address":"127.0.0.1:8300"},{"name":"web","address":"127.0.0.1:8080"}]"#,
    )
    .unwrap();
    let updated = service(&path, &a, &apply).unwrap();
    assert_eq!(updated[0]["address"], "127.0.0.1:8300");
    assert_eq!(updated[1]["name"], "web");
    assert_eq!(service(&path, &b, &resolve).unwrap(), other);
    service(&path, &b, &["unregister", "api"]).unwrap();
    assert_eq!(
        service(&path, &b, &["list"]).unwrap(),
        serde_json::json!([])
    );
    stop(daemon, &path);
    let daemon = start(&path);
    assert_eq!(service(&path, &a, &["list"]).unwrap(), updated);
    session(&path, &["delete", &a]);
    assert!(
        service(&path, &a, &resolve)
            .unwrap_err()
            .contains("session_missing_or_expired")
    );
    stop(daemon, &path);
}
