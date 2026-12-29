use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::Path,
    process::{Child, Command},
    time::Duration,
};

fn cli(path: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_swarmport"));
    cmd.arg("--socket").arg(path);
    cmd
}

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = Command::new("kill")
                .args(["-TERM", &self.0.id().to_string()])
                .status();
            for _ in 0..100 {
                if !matches!(self.0.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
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
    start_with(path, &[])
}

fn start_with(path: &Path, args: &[&str]) -> Daemon {
    let mut daemon = Daemon(cli(path).arg("daemon").args(args).spawn().unwrap());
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

fn upstream(label: &'static str) -> (String, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let task = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\nping") {
            let mut buf = [0; 1024];
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0 && request.len() < 8192);
            request.extend_from_slice(&buf[..n]);
        }
        let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
        assert!(request.starts_with("post /check?q=1 http/1.1"));
        assert!(!request.contains("x-swarmport-"));
        assert!(!request.contains("x-private"));
        assert!(request.contains("authorization: bearer app"));
        write!(
            stream,
            "HTTP/1.1 201 Created\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{label}",
            label.len()
        )
        .unwrap();
    });
    (address, task)
}

fn proxy_call(address: &str, token: &str, service: &str) -> String {
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    write!(stream,"POST /check?q=1 HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\nX-SwarmPort-Token: {token}\r\nX-SwarmPort-Service: {service}\r\nAuthorization: Bearer app\r\nConnection: close, x-private\r\nX-Private: remove\r\n\r\nping").unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    reply
}

#[test]
fn proxy_routes_overrides_and_revokes_access() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().join("private/control.sock");
    let daemon = start_with(&path, &["--proxy", "127.0.0.1:0"]);
    let status = cli(&path).args(["status", "--json"]).output().unwrap();
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    let address = json["proxy"].as_str().unwrap();
    let base = session(&path, &["create", "base", "--persistent"])[0]["id"].to_string();
    let feature = session(&path, &["create", "feature"])[0]["id"].to_string();
    let issue = |args: &[&str]| {
        let output = cli(&path).arg("token").args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let (a, first) = upstream("base");
    let (b, second) = upstream("feature");
    service(&path, &base, &["register", "api", &a]).unwrap();
    let old = issue(&[&feature]);
    assert!(proxy_call(address, &old, "api").starts_with("HTTP/1.1 404"));
    let token = issue(&[&feature, "--base", &base]);
    assert!(proxy_call(address, &old, "api").starts_with("HTTP/1.1 401"));
    service(&path, &feature, &["register", "api", &b]).unwrap();
    let custom = proxy_call(address, &token, "api");
    assert!(custom.starts_with("HTTP/1.1 201") && custom.ends_with("feature"));
    assert!(custom.to_lowercase().contains("x-swarmport-revision:"));
    second.join().unwrap();
    service(&path, &feature, &["unregister", "api"]).unwrap();
    assert!(proxy_call(address, &token, "api").ends_with("base"));
    first.join().unwrap();
    session(&path, &["delete", &feature]);
    assert!(proxy_call(address, &token, "api").starts_with("HTTP/1.1 401"));
    let report = cli(&path).args(["diagnostics", "--json"]).output().unwrap();
    let raw = String::from_utf8(report.stdout).unwrap();
    assert!(!raw.contains(&token) && !raw.contains("feature") && !raw.contains(r#""api""#));
    let r: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(r["sessions"], 1);
    assert_eq!(r["services"], 1);
    assert_eq!(r["proxy"]["requests"], 5);
    assert_eq!(r["proxy"]["forwarded"], 2);
    assert_eq!(r["proxy"]["denied"], 2);
    assert_eq!(r["proxy"]["missing"], 1);
    assert_eq!(r["events"][0]["action"], "deleted");
    stop(daemon, &path);
}

fn workspace(path: &Path, id: &str, args: &[&str]) -> Result<serde_json::Value, String> {
    let result = cli(path)
        .args(["workspace", "--session", id, "--json"])
        .args(args)
        .output()
        .unwrap();
    if !result.status.success() {
        return Err(String::from_utf8(result.stderr).unwrap());
    }
    Ok(serde_json::from_slice(&result.stdout).unwrap())
}

fn running(pid: &serde_json::Value) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .output()
        .unwrap()
        .status
        .success()
}

#[test]
fn worktree_ownership_and_process_lifecycle() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().join("private/control.sock");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir.path())
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgSign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "repo"]);
    git(&["-C", "repo", "commit", "--allow-empty", "-m", "initial"]);
    git(&[
        "-C",
        "repo",
        "worktree",
        "add",
        "--detach",
        "../linked",
        "HEAD",
    ]);
    let main = dir.path().join("repo");
    let linked = dir.path().join("linked");
    let daemon = start(&path);
    let a = session(&path, &["create", "a", "--persistent"])[0]["id"].to_string();
    let b = session(&path, &["create", "b"])[0]["id"].to_string();
    let wa = |args: &[&str]| workspace(&path, &a, args);
    let wb = |args: &[&str]| workspace(&path, &b, args);
    assert!(wa(&["bind", dir.path().to_str().unwrap()]).is_err());
    let bind = ["bind", linked.to_str().unwrap()];
    wa(&bind).unwrap();
    assert!(wb(&bind).unwrap_err().contains("worktree_in_use"));
    wb(&["bind", main.to_str().unwrap()]).unwrap();
    let manual = service(&path, &a, &["register", "web", "127.0.0.1:8080"]).unwrap();
    let start_args = [
        "start",
        "api",
        "--http",
        "--",
        "sh",
        "-c",
        r#"printf '%s:%s:%s' "$SWARMPORT_SESSION_ID" "$HOST" "$PORT" > env.txt; exec sleep 60"#,
    ];
    let pa = wa(&start_args).unwrap()["processes"][0].clone();
    assert!(wb(&["stop", "api"]).is_err());
    let pb = wb(&start_args).unwrap()["processes"][0].clone();
    assert!(wa(&["unbind"]).is_err());
    assert!(wa(&start_args).is_err());
    assert!(
        service(&path, &a, &["unregister", "api"])
            .unwrap_err()
            .contains("stop_managed_process_first")
    );
    assert_eq!(
        service(&path, &a, &["resolve", "api"]).unwrap()[0]["address"],
        pa["address"]
    );
    for (tree, id, p) in [(&linked, &a, &pa), (&main, &b, &pb)] {
        let file = tree.join("env.txt");
        for _ in 0..100 {
            if file.metadata().is_ok_and(|m| m.len() > 0) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fs::read_to_string(file).unwrap(),
            format!("{}:{}", id, p["address"].as_str().unwrap())
        );
    }
    session(&path, &["delete", &b]);
    assert!(!running(&pb["pid"]));
    assert!(running(&pa["pid"]));
    let stopped = wa(&["stop", "api"]).unwrap();
    assert_eq!(stopped["completed"][0]["stopped"], true);
    assert!(stopped["completed"][0]["exit_code"].is_null());
    assert!(!running(&pa["pid"]));
    assert_eq!(service(&path, &a, &["list"]).unwrap(), manual);
    let restarted = wa(&start_args).unwrap();
    assert_eq!(restarted["completed"], serde_json::json!([]));
    let pc = restarted["processes"][0].clone();
    stop(daemon, &path);
    assert!(!running(&pc["pid"]));
    let daemon = start(&path);
    let restored = wa(&["list"]).unwrap();
    assert_eq!(
        restored["worktree"],
        linked.canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(restored["processes"], serde_json::json!([]));
    assert_eq!(service(&path, &a, &["list"]).unwrap(), manual);
    assert_eq!(restored["completed"], serde_json::json!([]));
    stop(daemon, &path);
}

#[test]
fn completed_commands_are_bounded_and_scoped_to_the_binding() {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let tree = dir.path().join("repo");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(&tree)
            .status()
            .unwrap()
            .success()
    );
    let path = dir.path().join("private/control.sock");
    let daemon = start(&path);
    let id = session(&path, &["create", "worker"])[0]["id"].to_string();
    let run = |args: &[&str]| workspace(&path, &id, args).unwrap();
    let bind = ["bind", tree.to_str().unwrap()];
    run(&bind);
    for i in 0..17 {
        let name = format!("test-{i}");
        let started = run(&["start", &name, "--", "sh", "-c", "exit 7"]);
        let mut result = run(&["list"]);
        for _ in 0..100 {
            if result["processes"] == serde_json::json!([]) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            result = run(&["list"]);
        }
        let last = &result["completed"][0];
        assert_eq!(last["pid"], started["processes"][0]["pid"]);
        assert_eq!(last["exit_code"], 7);
        assert_eq!(last["stopped"], false);
        assert!(last["signal"].is_null());
    }
    let report = run(&["list"]);
    assert_eq!(report["completed"].as_array().unwrap().len(), 16);
    assert_eq!(report["completed"][15]["name"], "test-1");
    run(&["unbind"]);
    assert_eq!(run(&bind)["completed"], serde_json::json!([]));
    stop(daemon, &path);
}

#[path = "control/up.rs"]
mod up;

mod mcp {
    use super::*;
    use serde_json::{Value, json};
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
        sync::mpsc,
    };

    struct Client {
        process: Daemon,
        lines: mpsc::Receiver<String>,
        next: u32,
    }
    impl Client {
        fn start(path: &Path, args: &[&str]) -> Self {
            let mut process = Daemon(
                cli(path)
                    .arg("mcp")
                    .args(args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap(),
            );
            let stdout = process.0.stdout.take().unwrap();
            let (send, lines) = mpsc::channel();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    if send.send(line.unwrap()).is_err() {
                        break;
                    }
                }
            });
            let mut client = Self {
                process,
                lines,
                next: 0,
            };
            let init=client.request("initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"integration","version":"1"}}));
            assert_eq!(init["result"]["serverInfo"]["name"], "swarmport");
            client.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
            client
        }
        fn send(&mut self, value: Value) {
            writeln!(self.process.0.stdin.as_mut().unwrap(), "{value}").unwrap();
        }
        fn request(&mut self, method: &str, params: Value) -> Value {
            self.next += 1;
            self.send(json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}));
            let line = self.lines.recv_timeout(Duration::from_secs(8)).unwrap();
            let reply: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(reply["id"], self.next, "{reply}");
            reply
        }
        fn tool(&mut self, name: &str, args: Value) -> Value {
            let response = self.request("tools/call", json!({"name":name,"arguments":args}));
            assert!(response["error"].is_null(), "{response}");
            response["result"].clone()
        }
    }

    #[test]
    fn scoped_stdio_workflow() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let path = dir.path().join("private/control.sock");
        let daemon = start_with(&path, &["--proxy", "127.0.0.1:0"]);
        let mut agent = Client::start(&path, &[]);
        let tools = agent.request("tools/list", json!({}));
        assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 8);
        assert_eq!(agent.tool("list_services", json!({}))["isError"], true);
        let created = agent.tool("create_session", json!({"name":"worker","ttl":60}));
        let id = created["structuredContent"]["sessions"][0]["id"]
            .as_i64()
            .unwrap()
            .to_string();
        assert_eq!(
            agent.tool("create_session", json!({"name":"other"}))["isError"],
            true
        );
        let mut observer = Client::start(&path, &["--session", &id]);
        let catalog = observer.request("tools/list", json!({}));
        assert_eq!(catalog["result"]["tools"].as_array().unwrap().len(), 4);
        let denied = observer.request(
            "tools/call",
            json!({"name":"release_session","arguments":{}}),
        );
        assert!(!denied["error"].is_null() || denied["result"]["isError"] == true);
        let route = json!({"name":"api","address":"127.0.0.1:8100"});
        assert_eq!(
            agent.tool("register_route", route.clone())["structuredContent"]["services"][0],
            route
        );
        assert_eq!(
            agent.tool("register_route", route.clone())["structuredContent"]["error"],
            "name_in_use"
        );
        assert_eq!(
            observer.tool("inspect_session", json!({}))["structuredContent"]["services"][0],
            route
        );
        assert_eq!(
            observer.tool("operation_status", json!({"name":"api"}))["structuredContent"]["running"],
            false
        );
        assert_eq!(
            agent.tool("renew_session", json!({"ttl":120}))["structuredContent"]["sessions"][0]["name"],
            "worker"
        );
        let token = cli(&path).args(["token", &id]).output().unwrap();
        assert!(token.status.success());
        let explanation = agent.tool("explain_route", json!({"name":"api"}));
        assert_eq!(
            explanation["structuredContent"]["decision"], "session",
            "{explanation}"
        );
        assert!(
            !explanation
                .to_string()
                .contains(String::from_utf8(token.stdout).unwrap().trim())
        );
        assert_eq!(
            agent.tool("release_session", json!({}))["structuredContent"]["sessions"][0]["name"],
            "worker"
        );
        assert_eq!(
            observer.tool("list_services", json!({}))["structuredContent"]["error"],
            "session_missing_or_expired"
        );
        stop(daemon, &path);
    }
    #[test]
    fn five_clients_route_the_same_name_independently() {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let path = dir.path().join("private/control.sock");
        let daemon = start_with(&path, &["--proxy", "127.0.0.1:0"]);
        let status = cli(&path).args(["status", "--json"]).output().unwrap();
        let info: Value = serde_json::from_slice(&status.stdout).unwrap();
        let address = info["proxy"].as_str().unwrap();
        let mut clients = Vec::new();
        for label in ["alpha", "bravo", "charlie", "delta", "echo"] {
            let mut client = Client::start(&path, &[]);
            let created = client.tool("create_session", json!({"name":label}));
            let id = created["structuredContent"]["sessions"][0]["id"]
                .as_i64()
                .unwrap()
                .to_string();
            let (endpoint, server) = upstream(label);
            let registered =
                client.tool("register_route", json!({"name":"api","address":endpoint}));
            assert_eq!(
                registered["structuredContent"]["services"][0]["address"],
                endpoint
            );
            let out = cli(&path).args(["token", &id]).output().unwrap();
            assert!(out.status.success());
            clients.push((
                client,
                label,
                endpoint,
                server,
                String::from_utf8(out.stdout).unwrap(),
            ));
        }
        std::thread::scope(|scope| {
            for (client, label, endpoint, _, token) in &mut clients {
                scope.spawn(move || {
                    let route = client.tool("explain_route", json!({"name":"api"}));
                    assert_eq!(route["structuredContent"]["address"], endpoint.as_str());
                    let response = proxy_call(address, token.trim(), "api");
                    assert!(response.starts_with("HTTP/1.1 201") && response.ends_with(*label));
                });
            }
        });
        for (mut client, _, _, server, _) in clients {
            server.join().unwrap();
            assert_ne!(client.tool("release_session", json!({}))["isError"], true);
        }
        assert_eq!(session(&path, &["list"]), json!([]));
        stop(daemon, &path);
    }
}

#[test]
fn alpha_onboarding_is_atomic_and_repeatable() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let path = tmp.path().join("private/control.sock");
    let project = tmp.path().join("hello world");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .arg(&project)
            .status()
            .unwrap()
            .success()
    );
    let run = |args: &[&str]| {
        cli(&path)
            .current_dir(&project)
            .args(args)
            .output()
            .unwrap()
    };
    let json = |args: &[&str]| {
        let out = run(args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let advice = || {
        let out = run(&["doctor", "--json"]);
        assert!(!out.status.success());
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        report["message"].as_str().unwrap().to_owned()
    };
    assert!(advice().contains("Run swarmport start"));
    fs::create_dir(path.parent().unwrap()).unwrap();
    fs::set_permissions(path.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&path, "keep this file").unwrap();
    assert!(advice().contains("Choose a different --socket path"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "keep this file");
    fs::remove_file(&path).unwrap();
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
    assert!(advice().contains("only after confirming it is stale"));
    fs::remove_file(&path).unwrap();
    let daemon = start(&path);
    assert!(json(&["doctor", "--json"])["healthy"].as_bool().unwrap());
    assert!(run(&["start"]).status.success());
    assert!(!run(&["start", "--proxy", "127.0.0.1:0"]).status.success());
    let first = json(&["init", "--json"]);
    assert_eq!(first["sessions"][0]["name"], "hello-world");
    assert!(first["sessions"][0]["expires_at"].is_null());
    assert_eq!(json(&["init", "--json"]), first);
    assert!(!run(&["init", "--name", "other"]).status.success());
    assert!(
        !cli(&path)
            .current_dir(tmp.path())
            .arg("init")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(json(&["session", "list", "--json"]), first);
    let config = json(&["mcp-config", "claude", "--session", "1"]);
    let server = &config["mcpServers"]["swarmport"];
    assert_eq!(
        server["args"],
        serde_json::json!(["--socket", path, "mcp", "--session", "1"])
    );
    assert!(Path::new(server["command"].as_str().unwrap()).is_absolute());
    assert!(run(&["stop"]).status.success());
    assert!(!path.exists());
    drop(daemon);
}
