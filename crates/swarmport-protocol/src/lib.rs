//! Wire contract for the local control plane.
use serde::{Deserialize, Serialize};

pub const STOP_PATH: &str = "/v1/stop";
pub const STATUS_PATH: &str = "/v1/status";
pub const API_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub api_version: u32,
    pub daemon_version: String,
    pub pid: u32,
    pub proxy: Option<std::net::SocketAddr>,
}

pub const SESSION_PATH: &str = "/v1/sessions";

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionCommand {
    Init {
        path: std::path::PathBuf,
        name: Option<String>,
    },
    Create {
        name: String,
        ttl: Option<u64>,
    },
    List,
    Inspect {
        id: i64,
    },
    Renew {
        id: i64,
        ttl: u64,
    },
    Delete {
        id: i64,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Session {
    pub id: i64,
    pub name: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SessionReply {
    pub api_version: u32,
    pub sessions: Vec<Session>,
}

pub const SERVICE_PATH: &str = "/v1/services";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub name: String,
    pub address: std::net::SocketAddr,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServiceAction {
    Register { service: Service },
    Apply { services: Vec<Service> },
    List,
    Resolve { name: String },
    Unregister { name: String },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceCommand {
    pub session_id: i64,
    pub command: ServiceAction,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ServiceReply {
    pub api_version: u32,
    pub session_id: i64,
    pub services: Vec<Service>,
}

pub const TOKEN_PATH: &str = "/v1/token";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenRequest {
    pub session_id: i64,
    pub base: Option<i64>,
}

#[derive(Serialize, Deserialize)]
pub struct TokenReply {
    pub api_version: u32,
    pub token: String,
}

pub const WORKSPACE_PATH: &str = "/v1/workspace";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceRequest {
    pub session_id: i64,
    pub command: WorkspaceAction,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceAction {
    Bind {
        path: std::path::PathBuf,
    },
    Unbind,
    List,
    Start {
        name: String,
        argv: Vec<String>,
        #[serde(default)]
        http: bool,
    },
    Stop {
        name: String,
    },
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ProcessInfo {
    pub name: String,
    pub pid: u32,
    pub address: Option<std::net::SocketAddr>,
}

#[derive(Serialize, Deserialize)]
pub struct WorkspaceReply {
    pub api_version: u32,
    pub session_id: i64,
    pub worktree: Option<std::path::PathBuf>,
    pub processes: Vec<ProcessInfo>,
    #[serde(default)]
    pub completed: Vec<CompletedProcess>,
}

#[derive(Serialize, Deserialize)]
pub struct CompletedProcess {
    pub name: String,
    pub pid: u32,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stopped: bool,
}

impl CompletedProcess {
    pub fn outcome(&self) -> String {
        match (self.exit_code, self.signal) {
            _ if self.stopped => "stopped".into(),
            (Some(code), _) => format!("exit {code}"),
            (_, Some(signal)) => format!("signal {signal}"),
            _ => "unknown outcome".into(),
        }
    }
}

pub const WORKTREE_PATH: &str = "/v1/worktree";

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorktreeCommand {
    Up {
        path: std::path::PathBuf,
        session: Option<String>,
        ttl: u64,
        name: String,
        argv: Vec<String>,
        #[serde(default)]
        http: bool,
    },
    Down {
        path: std::path::PathBuf,
    },
}

#[derive(Serialize, Deserialize)]
pub struct WorktreeReply {
    pub api_version: u32,
    pub session: Option<Session>,
    pub processes: Vec<ProcessInfo>,
}

pub const EXPLAIN_PATH: &str = "/v1/explain";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExplainRequest {
    pub session_id: i64,
    pub name: String,
}

#[derive(Serialize, Deserialize)]
pub struct RouteExplanation {
    pub api_version: u32,
    pub session_id: i64,
    pub name: String,
    pub revision: Option<u64>,
    pub decision: String,
    pub address: Option<std::net::SocketAddr>,
}

pub const DIAGNOSTICS_PATH: &str = "/v1/diagnostics";

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct ProxyStats {
    pub requests: u64,
    pub forwarded: u64,
    pub denied: u64,
    pub missing: u64,
    pub failures: u64,
    pub total_us: u64,
    pub max_us: u64,
}

#[derive(Serialize, Deserialize)]
pub struct SessionEvent {
    pub timestamp_ms: i64,
    pub session_id: i64,
    pub action: String,
}

#[derive(Serialize, Deserialize)]
pub struct Diagnostics {
    pub api_version: u32,
    pub uptime_ms: u64,
    pub revision: Option<u64>,
    pub sessions: u64,
    pub services: u64,
    pub processes: usize,
    pub proxy: ProxyStats,
    pub events: Vec<SessionEvent>,
}
