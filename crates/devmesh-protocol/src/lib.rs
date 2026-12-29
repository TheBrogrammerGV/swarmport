//! Wire contract for the local control plane.
use serde::{Deserialize, Serialize};

pub const STATUS_PATH: &str = "/v1/status";
pub const API_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
pub struct Status {
    pub api_version: u32,
    pub daemon_version: String,
    pub pid: u32,
}

pub const SESSION_PATH: &str = "/v1/sessions";

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionCommand {
    Create { name: String, ttl: Option<u64> },
    List,
    Inspect { id: i64 },
    Renew { id: i64, ttl: u64 },
    Delete { id: i64 },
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
