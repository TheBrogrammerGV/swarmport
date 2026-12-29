use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    net::SocketAddr,
    os::unix::fs::FileTypeExt,
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use swarmport_protocol::SessionCommand;
use swarmport_runtime as runtime;

pub async fn start(path: &Path, proxy: Option<SocketAddr>) -> Result<()> {
    if let Ok(status) = runtime::status(path).await {
        ensure!(
            proxy.is_none_or(
                |requested| status.proxy.is_some_and(|actual| actual == requested
                    || (requested.port() == 0 && requested.ip() == actual.ip()))
            ),
            "daemon already running with a different proxy configuration"
        );
        println!("Already running (PID {})", status.pid);
        return Ok(());
    }
    ensure!(
        !path.try_exists()?,
        "socket exists but did not answer. Run swarmport doctor"
    );
    if let Some(addr) = proxy {
        ensure!(addr.ip().is_loopback(), "proxy must bind to loopback");
    }
    let absolute = std::path::absolute(path)?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.arg("--socket")
        .arg(&absolute)
        .arg("daemon")
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    if let Some(addr) = proxy {
        cmd.arg("--proxy").arg(addr.to_string());
    }
    let mut child = cmd.spawn().context("cannot launch background daemon")?;
    for _ in 0..100 {
        if let Some(exit) = child.try_wait()? {
            bail!(
                "daemon exited ({exit}). Run swarmport daemon in the foreground with the same options for details"
            );
        }
        if let Ok(status) = runtime::status(path).await
            && status.pid == child.id()
        {
            println!(
                "SwarmPort {} started (PID {})",
                status.daemon_version, status.pid
            );
            if let Some(address) = status.proxy {
                println!("Proxy {address}");
            }
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let _ = child.kill();
    let _ = child.wait();
    bail!("daemon did not become ready. Check the socket with swarmport doctor")
}

pub async fn init(path: &Path, name: Option<String>, json: bool) -> Result<()> {
    let reply = runtime::session(
        path,
        SessionCommand::Init {
            path: std::env::current_dir()?,
            name,
        },
    )
    .await
    .context("init needs a running daemon and a Git worktree. For a name conflict use --name")?;
    let session = reply
        .sessions
        .first()
        .context("daemon did not return a session")?;
    if json {
        println!("{}", serde_json::json!(reply));
    } else {
        println!(
            "Session {} ({}) is bound to this worktree.",
            session.id, session.name
        );
        println!(
            "Inspect with swarmport workspace --session {} list",
            session.id
        );
    }
    Ok(())
}

pub async fn doctor(path: &Path, json: bool) -> Result<()> {
    let git = Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    let tree = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned());
    let status = runtime::status(path).await;
    let version = env!("CARGO_PKG_VERSION");
    let healthy = git && status.as_ref().is_ok_and(|s| s.daemon_version == version);
    let message = match &status {
        Err(err) => {
            let advice = match fs::symlink_metadata(path) {
                Ok(meta) if meta.file_type().is_socket() => {
                    "Check whether the daemon is running. Remove the socket only after confirming it is stale."
                }
                Ok(_) => "The path is occupied by another file. Choose a different --socket path.",
                Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => {
                    "Run swarmport start to create the socket."
                }
                Err(_) => "Check permissions on the socket directory.",
            };
            format!("{err:#}\n{advice}")
        }
        Ok(s) if s.daemon_version != version => format!(
            "Daemon {} differs from CLI {version}. Restart the daemon.",
            s.daemon_version
        ),
        Ok(s) => format!("Connected to daemon {} (PID {})", s.daemon_version, s.pid),
    };
    if json {
        println!(
            "{}",
            serde_json::json!({"healthy":healthy,"cli_version":version,"git":git,"worktree":tree,"socket":path,"daemon":status.ok(),"message":message})
        );
    } else {
        println!("SwarmPort {version}\nSocket {}\n{message}", path.display());
        println!(
            "Git: {}",
            if git {
                "available"
            } else {
                "missing, install Git"
            }
        );
        println!(
            "Worktree: {}",
            tree.as_deref()
                .unwrap_or("outside Git. Run init inside a checkout")
        );
    }
    ensure!(healthy, "diagnostics found a problem");
    Ok(())
}

#[derive(Clone, clap::ValueEnum)]
pub enum Client {
    Codex,
    Claude,
}

pub fn config(path: &Path, client: Client, session: Option<i64>) -> Result<()> {
    let exe = std::env::current_exe()?;
    let socket = std::path::absolute(path)?;
    let mut args = vec![
        "--socket".to_owned(),
        socket
            .to_str()
            .context("socket path must be UTF-8")?
            .to_owned(),
        "mcp".into(),
    ];
    if let Some(id) = session {
        args.extend(["--session".into(), id.to_string()]);
    }
    match client {
        Client::Codex => println!(
            "[mcp_servers.swarmport]\ncommand = {}\nargs = {}",
            serde_json::to_string(&exe)?,
            serde_json::to_string(&args)?
        ),
        Client::Claude => println!(
            "{}",
            serde_json::to_string_pretty(
                &serde_json::json!({"mcpServers":{"swarmport":{"type":"stdio","command":exe,"args":args}}})
            )?
        ),
    }
    Ok(())
}
