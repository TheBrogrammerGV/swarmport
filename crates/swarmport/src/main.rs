mod mcp;
mod setup;
use clap::{Parser, Subcommand};
use std::{path::PathBuf, process::ExitCode};
use swarmport_protocol::{Service, ServiceAction, ServiceCommand, SessionCommand};
use swarmport_protocol::{WorkspaceAction, WorkspaceRequest};

#[derive(Parser)]
#[command(version, about = "Control the local SwarmPort runtime")]
struct Cli {
    /// Unix socket in a private directory (default ~/.swarmport/control.sock)
    #[arg(long, global = true, env = "SWARMPORT_SOCKET")]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start a background daemon for this user
    Start {
        #[arg(long)]
        proxy: Option<std::net::SocketAddr>,
    },
    /// Shut down the daemon and its managed processes
    Stop,
    /// Bind this Git worktree to a persistent session or reuse its current session
    Init {
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Check Git, the worktree and daemon connectivity
    Doctor {
        #[arg(long)]
        json: bool,
    },
    /// Print MCP client settings without modifying configuration files
    McpConfig {
        client: setup::Client,
        #[arg(long)]
        session: Option<i64>,
    },
    /// Show local counters and recent session events
    Diagnostics {
        #[arg(long)]
        json: bool,
    },
    /// Serve local MCP tools over stdin/stdout
    Mcp {
        /// Observe an existing session in read-only mode
        #[arg(long)]
        session: Option<i64>,
    },
    /// Run in the foreground until SIGINT or SIGTERM
    Daemon {
        /// Enable the HTTP proxy on a loopback IP:port (0 chooses a free port)
        #[arg(long)]
        proxy: Option<std::net::SocketAddr>,
    },
    /// Bind an existing Git worktree and manage foreground processes
    Workspace {
        #[arg(long)]
        session: i64,
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: WorkspaceOp,
    },
    /// Rotate and print the session proxy credential
    Token {
        session_id: i64,
        #[arg(long)]
        base: Option<i64>,
    },
    /// Manage sessions owned by the local user
    Session {
        #[command(subcommand)]
        action: Action,
        #[arg(long, global = true)]
        json: bool,
    },
    /// Discover loopback services in a single session
    Service {
        #[arg(long)]
        session: i64,
        #[command(subcommand)]
        action: ServiceOp,
        #[arg(long, global = true)]
        json: bool,
    },
    /// Query the running daemon
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum WorkspaceOp {
    Bind {
        path: PathBuf,
    },
    Unbind,
    List,
    /// Start a foreground command after --
    Start {
        name: String,
        #[arg(long)]
        http: bool,
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
    Stop {
        name: String,
    },
}

#[derive(Subcommand)]
enum ServiceOp {
    /// Register a new name and loopback IP:port
    Register {
        name: String,
        address: std::net::SocketAddr,
    },
    /// Atomically add or update entries from a JSON array
    Apply {
        file: PathBuf,
    },
    List,
    Resolve {
        name: String,
    },
    Unregister {
        name: String,
    },
}

impl ServiceOp {
    fn command(self) -> std::io::Result<ServiceAction> {
        Ok(match self {
            Self::Register { name, address } => ServiceAction::Register {
                service: Service { name, address },
            },
            Self::Apply { file } => {
                let reader = std::io::BufReader::new(std::fs::File::open(file)?);
                ServiceAction::Apply {
                    services: serde_json::from_reader(reader)?,
                }
            }
            Self::List => ServiceAction::List,
            Self::Resolve { name } => ServiceAction::Resolve { name },
            Self::Unregister { name } => ServiceAction::Unregister { name },
        })
    }
}

#[derive(Subcommand)]
enum Action {
    /// Create a one-hour lease by default
    Create {
        name: String,
        #[arg(long, conflicts_with = "persistent", value_name = "SECONDS")]
        ttl: Option<u64>,
        #[arg(long)]
        persistent: bool,
    },
    List,
    Inspect {
        id: i64,
    },
    /// Set a new lease duration from now, in seconds
    Renew {
        id: i64,
        #[arg(long)]
        ttl: u64,
    },
    Delete {
        id: i64,
    },
}

impl From<Action> for SessionCommand {
    fn from(action: Action) -> Self {
        match action {
            Action::Create {
                name,
                ttl,
                persistent,
            } => Self::Create {
                name,
                ttl: (!persistent).then_some(ttl.unwrap_or(3600)),
            },
            Action::List => Self::List,
            Action::Inspect { id } => Self::Inspect { id },
            Action::Renew { id, ttl } => Self::Renew { id, ttl },
            Action::Delete { id } => Self::Delete { id },
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let Some(path) = cli
        .socket
        .or_else(|| std::env::home_dir().map(|home| home.join(".swarmport/control.sock")))
    else {
        eprintln!("Cannot locate home directory. Specify --socket.");
        return ExitCode::FAILURE;
    };
    let result = match cli.command {
        Command::Start{proxy}=>setup::start(&path,proxy).await,
        Command::Stop=>swarmport_runtime::stop(&path).await.map(|_|println!("SwarmPort stopped")),
        Command::Init{name,json}=>setup::init(&path,name,json).await,
        Command::Doctor{json}=>setup::doctor(&path,json).await,
        Command::McpConfig{client,session}=>setup::config(&path,client,session),
        Command::Diagnostics{json}=>swarmport_runtime::diagnostics(&path).await.map(|r|{
            if json {println!("{}",serde_json::json!(r));return;}
            println!("Uptime {}s   Sessions {}   Services {}   Processes {}",r.uptime_ms/1000,r.sessions,r.services,r.processes);
            if let Some(revision)=r.revision{
                let p=r.proxy;
                println!("Proxy revision {revision}   Requests {}   Forwarded {}   Denied {}   Missing {}   Failed {}",p.requests,p.forwarded,p.denied,p.missing,p.failures);
                println!("Handler time (µs)   Mean {}   Max {}",p.total_us.checked_div(p.requests).unwrap_or_default(),p.max_us);
            }else{println!("Proxy disabled");}
            for event in r.events {println!("{}  session {}  {}",event.timestamp_ms,event.session_id,event.action);}
        }),
        Command::Mcp { session } => mcp::run(path.clone(), session).await,
        Command::Workspace {
            session,
            json,
            action,
        } => {
            let command = match action {
                WorkspaceOp::Bind { path } => match path.canonicalize() {
                    Ok(path) => WorkspaceAction::Bind { path },
                    Err(err) => {
                        eprintln!("Cannot open worktree: {err}");
                        return ExitCode::FAILURE;
                    }
                },
                WorkspaceOp::Unbind => WorkspaceAction::Unbind,
                WorkspaceOp::List => WorkspaceAction::List,
                WorkspaceOp::Start { name, http, argv } => {
                    WorkspaceAction::Start { name, http, argv }
                }
                WorkspaceOp::Stop { name } => WorkspaceAction::Stop { name },
            };
            swarmport_runtime::workspace(
                &path,
                WorkspaceRequest {
                    session_id: session,
                    command,
                },
            )
            .await
            .map(|reply| {
                if json {
                    println!("{}", serde_json::json!(reply));
                    return;
                }
                if let Some(root) = reply.worktree {
                    println!("Worktree {}", root.display());
                } else {
                    println!("No worktree bound.");
                }
                for p in reply.completed {
                    let outcome=match (p.exit_code,p.signal){
                        _ if p.stopped=>"stopped".to_owned(),
                        (Some(code),_)=>format!("exit {code}"),
                        (_,Some(signal))=>format!("signal {signal}"),
                        _=>"unknown outcome".to_owned(),
                    };
                    println!("{}  PID {}  {}",p.name,p.pid,outcome);
                }
                for p in reply.processes {
                    println!(
                        "{}  PID {}  {}",
                        p.name,
                        p.pid,
                        p.address.map(|a| a.to_string()).unwrap_or_default()
                    );
                }
            })
        }
        Command::Service {
            session,
            action,
            json,
        } => {
            let removing = matches!(action, ServiceOp::Unregister { .. });
            let command = match action.command() {
                Ok(command) => command,
                Err(e) => {
                    eprintln!("Cannot read service manifest: {e}");
                    return ExitCode::FAILURE;
                }
            };
            swarmport_runtime::service(
                &path,
                ServiceCommand {
                    session_id: session,
                    command,
                },
            )
            .await
            .map(|reply| {
                if json {
                    println!("{}", serde_json::json!(reply));
                    return;
                }
                if reply.services.is_empty() {
                    println!("No registered services.");
                }
                for service in reply.services {
                    let prefix = if removing { "Removed " } else { "" };
                    println!("{prefix}{}  {}", service.name, service.address);
                }
            })
        }
        Command::Session { action, json } => {
            let deleted = matches!(action, Action::Delete { .. });
            swarmport_runtime::session(&path, action.into())
                .await
                .map(|reply| {
                    if json {
                        println!("{}", serde_json::json!(reply));
                        return;
                    }
                    if reply.sessions.is_empty() {
                        println!("No active sessions.");
                    }
                    for session in reply.sessions {
                        let state = if deleted {
                            "deleted".to_owned()
                        } else {
                            session.expires_at.map_or_else(
                                || "persistent".into(),
                                |end| format!("expires at {end} (Unix ms)"),
                            )
                        };
                        println!("{}  {}  {}", session.id, session.name, state);
                    }
                })
        }
        Command::Daemon { proxy } => swarmport_runtime::serve(&path, proxy).await,
        Command::Token { session_id, base } => {
            swarmport_runtime::token(&path, swarmport_protocol::TokenRequest { session_id, base })
                .await
                .map(|token| println!("{token}"))
        }
        Command::Status { json } => swarmport_runtime::status(&path).await.map(|status| {
            if json {
                println!("{}", serde_json::json!(status));
            } else {
                println!(
                    "SwarmPort {} running (PID {}, API v{})",
                    status.daemon_version, status.pid, status.api_version
                );
                if let Some(address) = status.proxy {
                    println!("Proxy {address}");
                }
            }
        }),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("swarmport: {}: {err:#}", path.display());
            ExitCode::FAILURE
        }
    }
}
