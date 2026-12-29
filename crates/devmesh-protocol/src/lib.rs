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
