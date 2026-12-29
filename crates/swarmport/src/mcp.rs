//! One stdio connection owns at most one lease or observes one operator-selected session.
use rmcp::{
    ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult as Reply, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use swarmport_protocol::{
    ExplainRequest, Service, ServiceAction, ServiceCommand, SessionCommand, WorkspaceAction,
    WorkspaceRequest,
};
use swarmport_runtime as runtime;
use tokio::sync::Mutex;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Create {
    name: String,
    ttl: Option<u64>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Renew {
    ttl: u64,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Named {
    name: String,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Route {
    name: String,
    address: String,
}

struct Adapter {
    socket: PathBuf,
    session: Mutex<Option<i64>>,
    tools: ToolRouter<Self>,
}

fn fail(code: &str) -> Reply {
    Reply::structured_error(json!({"error":code}))
}

fn error(err: anyhow::Error) -> Reply {
    match err.downcast_ref::<runtime::ControlError>() {
        Some(e) => fail(&e.code),
        None => fail("control_api_unavailable"),
    }
}

fn result<T: serde::Serialize>(response: anyhow::Result<T>) -> Reply {
    match response {
        Ok(data) => Reply::structured(json!(data)),
        Err(err) => error(err),
    }
}

#[tool_router]
impl Adapter {
    #[tool(
        description = "Create one ephemeral session for this connection. TTL is 1–86400 seconds, default 3600."
    )]
    async fn create_session(&self, Parameters(input): Parameters<Create>) -> Reply {
        let mut current = self.session.lock().await;
        if current.is_some() {
            return fail("session_already_assigned");
        }
        match runtime::session(
            &self.socket,
            SessionCommand::Create {
                name: input.name,
                ttl: Some(input.ttl.unwrap_or(3600)),
            },
        )
        .await
        {
            Ok(reply) => {
                let Some(session) = reply.sessions.first() else {
                    return fail("missing_session_reply");
                };
                *current = Some(session.id);
                Reply::structured(json!(reply))
            }
            Err(err) => error(err),
        }
    }

    #[tool(description = "Inspect this session, its worktree, processes and registered endpoints.")]
    async fn inspect_session(&self) -> Reply {
        let Some(id) = *self.session.lock().await else {
            return fail("no_session");
        };
        let info=async {
            let session=runtime::session(&self.socket,SessionCommand::Inspect{id}).await?;
            let workspace=runtime::workspace(&self.socket,WorkspaceRequest{session_id:id,command:WorkspaceAction::List}).await?;
            let services=runtime::service(&self.socket,ServiceCommand{session_id:id,command:ServiceAction::List}).await?;
            Ok(json!({"session":session.sessions.first(),"worktree":workspace.worktree,"processes":workspace.processes,"services":services.services}))
        }.await;
        result(info)
    }

    #[tool(description = "List local registrations in this session, excluding inherited routes.")]
    async fn list_services(&self) -> Reply {
        let Some(session_id) = *self.session.lock().await else {
            return fail("no_session");
        };
        result(
            runtime::service(
                &self.socket,
                ServiceCommand {
                    session_id,
                    command: ServiceAction::List,
                },
            )
            .await,
        )
    }

    #[tool(
        description = "Add a new session route to a loopback IP:port. Existing names cannot be replaced."
    )]
    async fn register_route(&self, Parameters(input): Parameters<Route>) -> Reply {
        let Some(session_id) = *self.session.lock().await else {
            return fail("no_session");
        };
        let Ok(address) = input.address.parse() else {
            return fail("invalid_service");
        };
        let service = Service {
            name: input.name,
            address,
        };
        result(
            runtime::service(
                &self.socket,
                ServiceCommand {
                    session_id,
                    command: ServiceAction::Register { service },
                },
            )
            .await,
        )
    }

    #[tool(
        description = "Explain the current proxy decision for a service, including explicit base fallback."
    )]
    async fn explain_route(&self, Parameters(input): Parameters<Named>) -> Reply {
        let Some(session_id) = *self.session.lock().await else {
            return fail("no_session");
        };
        result(
            runtime::explain(
                &self.socket,
                ExplainRequest {
                    session_id,
                    name: input.name,
                },
            )
            .await,
        )
    }

    #[tool(description = "Set the remaining session lease in seconds (1–86400).")]
    async fn renew_session(&self, Parameters(input): Parameters<Renew>) -> Reply {
        let Some(id) = *self.session.lock().await else {
            return fail("no_session");
        };
        result(runtime::session(&self.socket, SessionCommand::Renew { id, ttl: input.ttl }).await)
    }

    #[tool(description = "Delete the session created by this connection and stop its processes.")]
    async fn release_session(&self) -> Reply {
        let mut current = self.session.lock().await;
        let Some(id) = *current else {
            return fail("no_session");
        };
        let reply = runtime::session(&self.socket, SessionCommand::Delete { id }).await;
        if reply.is_ok()
            || reply.as_ref().is_err_and(|e| {
                e.downcast_ref::<runtime::ControlError>()
                    .is_some_and(|e| e.code == "session_missing_or_expired")
            })
        {
            *current = None;
        }
        result(reply)
    }

    #[tool(
        description = "Check a supervised process and its latest exit code, signal or explicit stop."
    )]
    async fn operation_status(&self, Parameters(input): Parameters<Named>) -> Reply {
        let Some(session_id) = *self.session.lock().await else {
            return fail("no_session");
        };
        result(
            runtime::workspace(
                &self.socket,
                WorkspaceRequest {
                    session_id,
                    command: WorkspaceAction::List,
                },
            )
            .await
            .map(|reply| {
                let process = reply.processes.into_iter().find(|p| p.name == input.name);
                let completed = reply.completed.into_iter().find(|p| p.name == input.name);
                json!({"running":process.is_some(),"process":process,"completed":completed})
            }),
        )
    }
}

#[tool_handler(router=self.tools)]
impl ServerHandler for Adapter {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("swarmport", env!("CARGO_PKG_VERSION")))
            .with_instructions(
                "All tools are scoped to this connection. Release owned sessions when done.",
            )
    }
}

pub async fn run(socket: PathBuf, session: Option<i64>) -> anyhow::Result<()> {
    let mut tools = Adapter::tool_router();
    if session.is_some() {
        for name in [
            "create_session",
            "register_route",
            "renew_session",
            "release_session",
        ] {
            tools.remove_route(name);
        }
    }
    let server = Adapter {
        socket,
        session: Mutex::new(session),
        tools,
    };
    server
        .serve(rmcp::transport::stdio())
        .await?
        .waiting()
        .await?;
    Ok(())
}
