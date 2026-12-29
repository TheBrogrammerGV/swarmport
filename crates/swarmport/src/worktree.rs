//! `up` and `down`, which find their session through the current Git worktree.
use anyhow::{Context, Result};
use std::{path::Path, time::Duration};
use swarmport_protocol::WorktreeCommand;
use swarmport_runtime::ControlError;

#[derive(clap::Args)]
pub struct Up {
    /// Process name, also used as the service name with --http
    name: String,
    /// Name the new session, or bind an existing unbound one (default: worktree directory name)
    #[arg(long, value_name = "NAME")]
    session_name: Option<String>,
    /// Lease duration from now. Persistent sessions are unchanged
    #[arg(long, value_name = "SECONDS", default_value_t = 3600)]
    ttl: u64,
    /// Assign HOST and PORT and register the process as a service
    #[arg(long)]
    http: bool,
    /// Return once the process accepts TCP connections, or stop it after this long. Requires --http
    #[arg(long, value_name = "SECONDS", requires = "http",
        value_parser = clap::value_parser!(u64).range(1..=86400))]
    wait: Option<u64>,
    #[arg(long)]
    json: bool,
    /// Command to run from the worktree root
    #[arg(last = true, required = true)]
    argv: Vec<String>,
}

fn explain(err: anyhow::Error) -> anyhow::Error {
    let hint = match err.downcast_ref::<ControlError>().map(|e| e.code.as_str()) {
        None if err.is::<tokio::time::error::Elapsed>() => {
            "the command may still take effect. Check swarmport session list, or run swarmport down"
        }
        None => {
            "no usable reply from the daemon. Run swarmport start, or swarmport doctor if it is running"
        }
        Some("not_found") => {
            "the running daemon does not support this command. Restart it with swarmport stop and swarmport start"
        }
        Some("valid_bound_git_worktree_required") => {
            "the daemon found no Git worktree here. Run this inside a checkout, and check that the daemon can run git"
        }
        Some("name_in_use") => {
            "this worktree's session already has a process or registered service with this name"
        }
        Some("worktree_in_use") => "this worktree is bound to a session with a different name",
        Some("default_session_name_in_use") => {
            "another session already uses this directory's name. Pass --session-name NAME"
        }
        Some(_) => return err,
    };
    err.context(hint)
}

pub async fn up(socket: &Path, args: Up) -> Result<()> {
    let command = WorktreeCommand::Up {
        path: std::env::current_dir().context("cannot read the current directory")?,
        session: args.session_name,
        ttl: args.ttl,
        name: args.name,
        argv: args.argv,
        http: args.http,
    };
    let reply = swarmport_runtime::worktree(socket, command)
        .await
        .map_err(explain)?;
    let (session, process) = reply
        .session
        .zip(reply.processes.into_iter().next())
        .context("unexpected worktree reply")?;
    if let Some(seconds) = args.wait {
        swarmport_runtime::wait_ready(socket, session.id, &process, Duration::from_secs(seconds))
            .await?;
    }
    if args.json {
        println!(
            "{}",
            serde_json::json!({
                "session_id": session.id,
                "name": process.name,
                "pid": process.pid,
                "address": process.address,
            })
        );
    } else {
        println!("Session {}  {}", session.id, session.name);
        println!(
            "{}  PID {}  {}",
            process.name,
            process.pid,
            process.address.map(|a| a.to_string()).unwrap_or_default()
        );
    }
    Ok(())
}

pub async fn down(socket: &Path) -> Result<()> {
    let command = WorktreeCommand::Down {
        path: std::env::current_dir().context("cannot read the current directory")?,
    };
    let reply = swarmport_runtime::worktree(socket, command)
        .await
        .map_err(explain)?;
    match reply.session {
        Some(session) => {
            for process in reply.processes {
                println!("{}  PID {}  stopped", process.name, process.pid);
            }
            let result = if session.expires_at.is_none() {
                "kept (persistent)"
            } else {
                "deleted"
            };
            println!("Session {}  {}  {result}", session.id, session.name);
        }
        None => println!("No session is bound to this worktree."),
    }
    Ok(())
}
