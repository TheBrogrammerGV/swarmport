use clap::{Parser, Subcommand};
use std::{path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(version, about = "Control the local DevMesh runtime")]
struct Cli {
    /// Unix socket in a private directory (default ~/.devmesh/control.sock)
    #[arg(long, global = true, env = "DEVMESH_SOCKET")]
    socket: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run in the foreground until SIGINT or SIGTERM
    Daemon,
    /// Query the running daemon
    Status {
        #[arg(long)]
        json: bool,
    },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let Some(path) = cli
        .socket
        .or_else(|| std::env::home_dir().map(|home| home.join(".devmesh/control.sock")))
    else {
        eprintln!("Cannot locate home directory. Specify --socket.");
        return ExitCode::FAILURE;
    };
    let result = match cli.command {
        Command::Daemon => devmesh_runtime::serve(&path).await,
        Command::Status { json } => devmesh_runtime::status(&path).await.map(|status| {
            if json {
                println!("{}", serde_json::json!(status));
            } else {
                println!(
                    "DevMesh {} running (PID {}, API v{})",
                    status.daemon_version, status.pid, status.api_version
                );
            }
        }),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("devmesh: {}: {err:#}", path.display());
            ExitCode::FAILURE
        }
    }
}
