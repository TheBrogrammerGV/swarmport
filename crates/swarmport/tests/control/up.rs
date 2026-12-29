use super::*;
use serde_json::{Value, json};
use std::{path::PathBuf, time::Instant};

struct Fixture {
    daemon: Daemon,
    socket: PathBuf,
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new(trees: &[&str]) -> Self {
        Self::with(trees, &[])
    }

    fn with(trees: &[&str], args: &[&str]) -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        for tree in trees {
            let out = Command::new("git")
                .args(["init", "-q"])
                .arg(dir.path().join(tree))
                .status()
                .unwrap();
            assert!(out.success());
        }
        let socket = dir.path().join("private/control.sock");
        Self {
            daemon: start_with(&socket, args),
            socket,
            dir,
        }
    }

    fn run(&self, cwd: &str, args: &[&str]) -> Result<String, String> {
        let out = cli(&self.socket)
            .current_dir(self.dir.path().join(cwd))
            .args(args)
            .output()
            .unwrap();
        if out.status.success() {
            Ok(String::from_utf8(out.stdout).unwrap())
        } else {
            assert!(out.stdout.is_empty(), "failures must not print a result");
            Err(String::from_utf8(out.stderr).unwrap())
        }
    }

    fn up(&self, cwd: &str, args: &[&str]) -> Result<Value, String> {
        self.run(cwd, &[&["up", "--json"], args].concat())
            .map(|out| serde_json::from_str(&out).unwrap())
    }

    fn sessions(&self) -> Value {
        session(&self.socket, &["list"])
    }

    fn list(&self, id: &Value) -> Value {
        workspace(&self.socket, &id.to_string(), &["list"]).unwrap()
    }

    fn stop(self) {
        stop(self.daemon, &self.socket);
    }
}

const SLEEP: [&str; 3] = ["--", "sleep", "60"];

#[test]
fn up_reuses_the_worktree_session_and_down_is_scoped() {
    let f = Fixture::new(&["one", "two"]);
    let nested = f.dir.path().join("one/nested");
    fs::create_dir(&nested).unwrap();
    let api = f
        .up(
            "one/nested",
            &[
                "api",
                "--http",
                "--",
                "sh",
                "-c",
                "touch here; exec sleep 60",
            ],
        )
        .unwrap();
    let marker = f.dir.path().join("one/here");
    for _ in 0..250 {
        if marker.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(marker.exists(), "the command runs from the worktree root");
    let web = f.up("one", &[&["web"], &SLEEP[..]].concat()).unwrap();
    let other = f
        .up("two", &[&["api", "--http"], &SLEEP[..]].concat())
        .unwrap();
    assert_eq!(api["session_id"], web["session_id"]);
    assert_ne!(api["session_id"], other["session_id"]);
    assert_ne!(api["address"], other["address"]);
    assert!(web["address"].is_null());
    let sessions = f.sessions();
    assert_eq!(sessions[0]["name"], "one");
    assert_eq!(sessions[1]["name"], "two");
    assert!(sessions[0]["expires_at"].is_i64());
    assert_eq!(
        f.list(&api["session_id"])["worktree"],
        f.dir
            .path()
            .join("one")
            .canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
    );
    let id = api["session_id"].to_string();
    assert_eq!(
        service(&f.socket, &id, &["resolve", "api"]).unwrap()[0]["address"],
        api["address"]
    );

    let out = f.run("one/nested", &["down"]).unwrap();
    assert!(out.contains("deleted"), "{out}");
    for process in [&api, &web] {
        let name = process["name"].as_str().unwrap();
        assert!(out.contains(&format!("{name}  PID {}  stopped", process["pid"])));
    }
    assert!(!running(&api["pid"]) && !running(&web["pid"]));
    assert!(running(&other["pid"]));
    assert_eq!(f.sessions().as_array().unwrap().len(), 1);
    assert!(f.run("one", &["down"]).unwrap().contains("No session"));
    f.stop();
}

#[test]
fn failed_up_changes_nothing() {
    let f = Fixture::new(&["one"]);
    let missing = ["bad", "--http", "--", "/nonexistent/swarmport-test"];
    assert!(
        f.up("one", &missing)
            .unwrap_err()
            .contains("cannot_launch_process")
    );
    assert_eq!(f.sessions(), json!([]));
    assert!(f.run("one", &["down"]).unwrap().contains("No session"));

    let api = f
        .up("one", &[&["api", "--ttl", "600"], &SLEEP[..]].concat())
        .unwrap();
    let sessions = f.sessions();
    let state = f.list(&api["session_id"]);
    assert!(f.up("one", &missing).is_err());
    assert!(
        f.up("one", &[&["api"], &SLEEP[..]].concat())
            .unwrap_err()
            .contains("name_in_use")
    );
    assert!(
        f.up("one", &[&["web", "--ttl", "0"], &SLEEP[..]].concat())
            .is_err()
    );
    assert_eq!(f.sessions(), sessions);
    assert_eq!(f.list(&api["session_id"]), state);

    // An unbound session adopted by name must be released again.
    session(&f.socket, &["create", "spare", "--ttl", "600"]);
    f.run("one", &["down"]).unwrap();
    let sessions = f.sessions();
    let adopt = [&["--session-name", "spare"], &missing[..]].concat();
    assert!(f.up("one", &adopt).is_err());
    assert_eq!(f.sessions(), sessions);
    assert!(f.list(&sessions[0]["id"])["worktree"].is_null());
    f.stop();
}

#[test]
fn session_selection_is_explicit() {
    let f = Fixture::new(&["one", "two", "repo.v2"]);
    let up = |tree: &str, args: &[&str]| f.up(tree, &[args, &SLEEP[..]].concat());
    let fails = |tree: &str, args: &[&str], code: &str| {
        let err = up(tree, args).unwrap_err();
        assert!(err.contains(code), "{err}");
    };
    fails("private", &["api"], "valid_bound_git_worktree_required");

    session(&f.socket, &["create", "two"]);
    fails("two", &["api"], "default_session_name_in_use");
    fails("two", &["api"], "--session-name");
    let adopted = up("two", &["api", "--session-name", "two"]).unwrap();
    let created = up("repo.v2", &["api"]).unwrap();
    assert_ne!(adopted["session_id"], created["session_id"]);
    assert_eq!(f.sessions()[1]["name"], "repo-v2");
    fails(
        "one",
        &["api", "--session-name", "two"],
        "session_bound_to_another_worktree",
    );
    fails("two", &["web", "--session-name", "one"], "worktree_in_use");
    assert_eq!(f.sessions().as_array().unwrap().len(), 2);
    f.stop();
}

#[test]
fn down_keeps_an_initialized_session_and_its_services() {
    let f = Fixture::new(&["one", "two"]);
    let init: Value = serde_json::from_str(&f.run("one", &["init", "--json"]).unwrap()).unwrap();
    let id = init["sessions"][0]["id"].to_string();
    let manual = service(&f.socket, &id, &["register", "db", "127.0.0.1:5432"]).unwrap();
    let other = f.up("two", &[&["api"], &SLEEP[..]].concat()).unwrap();
    for _ in 0..2 {
        let api = f
            .up("one", &[&["api", "--http"], &SLEEP[..]].concat())
            .unwrap();
        let web = f.up("one", &[&["web"], &SLEEP[..]].concat()).unwrap();
        assert_eq!(api["session_id"], init["sessions"][0]["id"]);
        assert_eq!(f.sessions()[0], init["sessions"][0]);

        let out = f.run("one", &["down"]).unwrap();
        assert!(out.contains("kept (persistent)"), "{out}");
        assert!(!running(&api["pid"]) && !running(&web["pid"]));
        assert!(running(&other["pid"]));
        assert_eq!(f.sessions()[0], init["sessions"][0]);
        assert_eq!(service(&f.socket, &id, &["list"]).unwrap(), manual);
        let state = f.list(&api["session_id"]);
        assert_eq!(state["processes"], json!([]));
        assert!(state["worktree"].is_string());
        for result in state["completed"].as_array().unwrap() {
            assert_eq!(result["stopped"], true);
        }
    }
    f.stop();
}

#[test]
fn up_and_down_explain_a_missing_daemon() {
    let f = Fixture::new(&["one"]);
    let absent = f.dir.path().join("absent/control.sock");
    for args in [&["up", "api", "--", "true"][..], &["down"]] {
        let out = cli(&absent)
            .current_dir(f.dir.path().join("one"))
            .args(args)
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("swarmport start"));
    }
    f.stop();
}

#[test]
fn expired_sessions_and_exited_processes_do_not_block_up() {
    let f = Fixture::new(&["one"]);
    let first = f
        .up("one", &[&["api", "--ttl", "1"], &SLEEP[..]].concat())
        .unwrap();
    std::thread::sleep(Duration::from_millis(1050));
    let second = f.up("one", &["api", "--", "true"]).unwrap();
    assert_ne!(first["session_id"], second["session_id"]);
    assert!(!running(&first["pid"]));
    let mut third = f.up("one", &["api", "--", "true"]);
    for _ in 0..100 {
        if third.is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        third = f.up("one", &["api", "--", "true"]);
    }
    let third = third.unwrap();
    assert_eq!(second["session_id"], third["session_id"]);
    f.stop();
}

#[test]
fn parallel_up_shares_one_session_despite_a_failure() {
    let f = Fixture::new(&["one"]);
    let results: Vec<_> = std::thread::scope(|scope| {
        let tasks: Vec<_> = (0..8)
            .map(|i| {
                let f = &f;
                scope.spawn(move || {
                    let name = format!("p{i}");
                    let program = if i % 4 == 0 { "/nonexistent" } else { "sleep" };
                    f.up("one", &[&name, "--", program, "60"])
                })
            })
            .collect();
        tasks.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let mut started = Vec::new();
    for (i, result) in results.into_iter().enumerate() {
        if i % 4 == 0 {
            assert!(result.unwrap_err().contains("cannot_launch_process"));
        } else {
            started.push(result.unwrap());
        }
    }
    assert_eq!(f.sessions().as_array().unwrap().len(), 1);
    for process in &started {
        assert_eq!(process["session_id"], started[0]["session_id"]);
        assert!(running(&process["pid"]));
    }
    f.stop();
}

#[test]
fn wait_reports_readiness_timeout_and_early_exit() {
    let f = Fixture::new(&["one"]);
    let inner = f.dir.path().join("inner/control.sock");
    let ready = f
        .up(
            "one",
            &[
                "api",
                "--http",
                "--wait",
                "30",
                "--",
                "sh",
                "-c",
                r#"sleep 0.5; exec "$0" --socket "$1" daemon --proxy "$HOST:$PORT""#,
                env!("CARGO_BIN_EXE_swarmport"),
                inner.to_str().unwrap(),
            ],
        )
        .unwrap();
    std::net::TcpStream::connect(ready["address"].as_str().unwrap()).unwrap();

    let wait = |name, seconds, command: &[&str]| {
        f.up(
            "one",
            &[&[name, "--http", "--wait", seconds, "--"], command].concat(),
        )
        .unwrap_err()
    };
    let err = wait("slow", "1", &["sleep", "60"]);
    assert!(err.contains("did not accept connections"), "{err}");
    let begin = Instant::now();
    let err = wait("crash", "30", &["sh", "-c", "exit 7"]);
    assert!(err.contains("exit 7"), "{err}");
    assert!(begin.elapsed() < Duration::from_secs(10));

    let state = f.list(&ready["session_id"]);
    assert_eq!(state["processes"].as_array().unwrap().len(), 1);
    assert_eq!(state["processes"][0]["pid"], ready["pid"]);
    let slow = &state["completed"][1];
    assert_eq!(
        (&slow["name"], &slow["stopped"]),
        (&json!("slow"), &json!(true))
    );
    assert!(!running(&slow["pid"]));
    assert!(
        f.run("one", &["up", "api", "--wait", "1", "--", "true"])
            .unwrap_err()
            .contains("--http")
    );
    f.stop();
}

#[test]
fn up_resets_the_lease_and_leases_named_sessions() {
    let f = Fixture::new(&["one", "two"]);
    let expires = |index: usize| f.sessions()[index]["expires_at"].as_i64().unwrap();
    let mut leases = Vec::new();
    for (name, ttl) in [("a", "600"), ("b", "60"), ("c", "1200")] {
        f.up("one", &[&[name, "--ttl", ttl], &SLEEP[..]].concat())
            .unwrap();
        leases.push(expires(0));
    }
    assert!(leases[1] < leases[0] - 400_000);
    assert!(leases[2] > leases[1] + 1_000_000);
    f.run("one", &["down"]).unwrap();

    session(&f.socket, &["create", "spare", "--ttl", "60"]);
    for (tree, name) in [("one", "spare"), ("two", "fresh")] {
        let args = ["api", "--session-name", name];
        f.up(tree, &[&args, &SLEEP[..]].concat()).unwrap();
    }
    assert_eq!(f.sessions()[1]["name"], "fresh");
    assert!(expires(0) > 0 && expires(1) > 0);
    assert!(f.run("two", &["down"]).unwrap().contains("deleted"));
    f.stop();
}

#[test]
fn up_and_down_update_proxy_routes() {
    let f = Fixture::with(&["one"], &["--proxy", "127.0.0.1:0"]);
    let status: Value =
        serde_json::from_str(&f.run("one", &["status", "--json"]).unwrap()).unwrap();
    let proxy = status["proxy"].as_str().unwrap();
    f.run("one", &["init"]).unwrap();
    let id = f.sessions()[0]["id"].to_string();
    let token = f.run("one", &["token", &id]).unwrap();
    let code = || proxy_call(proxy, token.trim(), "api")[9..12].to_owned();
    assert_eq!(code(), "404");
    f.up("one", &[&["api", "--http"], &SLEEP[..]].concat())
        .unwrap();
    assert_eq!(code(), "502", "routed, but nothing is listening");
    f.run("one", &["down"]).unwrap();
    assert_eq!(code(), "404");
    f.stop();
}

#[test]
fn wait_ignores_connections_to_another_process() {
    let f = Fixture::new(&["one"]);
    let api = f.up("one", &[&["api"], &SLEEP[..]].concat()).unwrap();
    let foreign = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let process = swarmport_protocol::ProcessInfo {
        name: "api".into(),
        pid: api["pid"].as_u64().unwrap() as u32 + 1,
        address: Some(foreign.local_addr().unwrap()),
    };
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(swarmport_runtime::wait_ready(
            &f.socket,
            api["session_id"].as_i64().unwrap(),
            &process,
            Duration::from_secs(5),
        ));
    assert!(result.is_err());
    assert!(running(&api["pid"]));
    f.stop();
}

#[test]
fn interrupted_wait_stops_the_process() {
    let f = Fixture::new(&["one"]);
    f.run("one", &["init"]).unwrap();
    let id = f.sessions()[0]["id"].clone();
    for signal in ["-INT", "-TERM"] {
        let child = cli(&f.socket)
            .current_dir(f.dir.path().join("one"))
            .args(["up", "api", "--http", "--wait", "60"])
            .args(SLEEP)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut state = f.list(&id);
        for _ in 0..250 {
            if state["processes"][0]["pid"].is_u64() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
            state = f.list(&id);
        }
        // The CLI installs its handlers after the daemon reports the process.
        std::thread::sleep(Duration::from_millis(300));
        let kill = Command::new("kill")
            .args([signal, &child.id().to_string()])
            .status()
            .unwrap();
        assert!(kill.success());
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("before api was ready"));
        assert!(!running(&state["processes"][0]["pid"]));
        assert_eq!(f.list(&id)["processes"], json!([]));
    }
    f.stop();
}

#[test]
fn name_conflicts_explain_registered_services() {
    let f = Fixture::new(&["one"]);
    f.run("one", &["init"]).unwrap();
    let id = f.sessions()[0]["id"].to_string();
    service(&f.socket, &id, &["register", "api", "127.0.0.1:5432"]).unwrap();
    let err = f
        .up("one", &[&["api", "--http"], &SLEEP[..]].concat())
        .unwrap_err();
    assert!(err.contains("registered service") && err.contains("name_in_use"));
    f.stop();
}
