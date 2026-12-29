# SwarmPort technical architecture

Summary reconstructed from the v1.0 review. The decisions below describe the intended runtime.

The CLI and local MCP adapter send authenticated commands to one daemon over a Unix socket. The daemon checks ownership, serializes changes and publishes a new routing revision. Each proxied HTTP request uses one snapshot for its entire route lookup. SQLite stays outside the request path.

For example, two worktrees can each run a different API process and share a permitted base service. The proxy validates the session credential before selecting an override or permitted base route. An expired credential must fail even when a base route exists.

On restart, reconcile durable records with live resources before restoring routes. On session expiry, withdraw overrides and release only resources owned by that session.

## Decisions

- [ADR-001 — Runtime topology](adr/001.md)
- [ADR-002 — Networking engine](adr/002.md)
- [ADR-003 — Control plane communication](adr/003.md)
- [ADR-004 — Concurrent state and routing](adr/004.md)
- [ADR-005 — Session-aware network addressing](adr/005.md)
- [ADR-006 — Persistence and storage](adr/006.md)
- [ADR-007 — Process supervision](adr/007.md)
- [ADR-008 — Git worktree integration](adr/008.md)
- [ADR-009 — MCP integration](adr/009.md)
- [ADR-010 — Engineering standards](adr/010.md)

## M1 control API

The CLI and daemon verify the peer's effective UID using Unix socket credentials. All processes under that account can query status. Future session operations will need additional authorization.

`GET /v1/status` returns HTTP 200 with JSON containing numeric `api_version` (1), string `daemon_version` and numeric `pid`. The CLI rejects incompatible versions. The daemon returns 403 for an unverified peer, 404 for unknown paths and 405 for unsupported methods on the status path.

The server accepts up to 64 concurrent connections, with one request per connection and a five-second deadline. The client limits response bodies to 16 KiB. Run `cargo test -p swarmport --test control` to exercise the executable against a temporary socket.

## M2 session API

Send a JSON command to `POST /v1/sessions` over the same authenticated socket. The body limit is 4 KiB. Examples follow.

| Action | Request body |
| --- | --- |
| Create a lease | `{"action":"create","name":"feature","ttl":600}` |
| Create a persistent session | `{"action":"create","name":"base","ttl":null}` |
| List | `{"action":"list"}` |
| Inspect | `{"action":"inspect","id":1}` |
| Renew | `{"action":"renew","id":1,"ttl":1200}` |
| Delete | `{"action":"delete","id":1}` |

At the wire level, omitted or null TTL means persistent. The CLI supplies 3600 seconds by default. Successful replies contain `api_version` and a `sessions` array ordered by ID. Each entry has an ID, name, creation time (`created_at`) and optional deadline (`expires_at`), both in Unix milliseconds. Delete returns the removed entry.

Invalid inputs return 400, missing or expired IDs return 404, and duplicate names, lease changes on persistent sessions and capacity conflicts return 409. The active limit of 64 keeps list replies within the client's 16 KiB limit.

SQLite state lives beside the socket with `.sqlite3` appended to its path. Serialized transactions check expiry before every command. A one-second sweep removes idle expired records. Startup discards all leases. IDs are never reused within a database. The UID is the authorization boundary for this milestone. Per-agent access remains separate work.

## M3 service discovery API

Send a JSON object to `POST /v1/services` using the same UID-authenticated socket. For example, `{"session_id":1,"command":{"action":"resolve","name":"api"}}`. The following commands share this envelope.

| Action | Command fields |
| --- | --- |
| register | `service` containing a name and a loopback socket address |
| apply | `services` containing a nonempty array of unique entries |
| resolve, unregister | `name` |
| list | No additional fields |

Each entry has the form `{"name":"api","address":"127.0.0.1:8100"}`. Names follow session naming rules. IPv4 and IPv6 loopback addresses require a nonzero port. The request and response limits are 16 KiB each. Responses include `api_version`, `session_id` and a `services` array. List and apply return the full session registry sorted by name. Other actions return the affected entry.

Registration conflicts and capacity violations return 409. Invalid entries return 400. Missing services and inactive sessions return 404. Queries never fall back to another session. A transaction verifies the session before each operation. SQLite cascades deletion to its registrations on expiry, explicit deletion and startup lease cleanup. Persistent registrations can outlive the listening process.

## M4 HTTP routing

The optional loopback listener is separate from the Unix socket. Status reports the bound proxy address or null. An authenticated control client can send `POST /v1/token` with `{"session_id":1,"base":2}` to rotate a session's 32-byte random bearer token. The base ID is optional. Any process with control access can issue these grants. Tokens are kept in memory and omitted from status and discovery.

Each HTTP request must provide one `X-SwarmPort-Token` and one case-sensitive service name in `X-SwarmPort-Service`. The proxy checks the primary lease before resolving a session override or an explicitly granted, active base. Unavailable overrides never trigger fallback. The upstream receives its own Host and the original application Authorization header. The proxy strips routing credentials and hop-by-hop headers. Responses include `X-SwarmPort-Revision` and disable caching.

Control mutations publish a new immutable snapshot under the store lock. Each request selects a destination from one revision before reading the body. In-flight requests retain that destination. Invalid credentials return 401, missing routes 404, upstream failures 502 and forwarding timeouts 504.

M4 supports plain HTTP/1 origin-form requests, one per connection. Bodies are buffered up to 8 MiB each, with a 10-second forwarding deadline, a 15-second connection limit and at most 128 concurrent connections. Upgrades, CONNECT, streaming and upstream TLS are outside this implementation.

## M5 worktrees and process supervision

Send `POST /v1/workspace` over the same-user Unix socket. The request limit is 4 KiB. For example, `{"session_id":1,"command":{"action":"start","name":"api","argv":["./server"],"http":true}}`. Responses include the API version, session ID, canonical worktree path and current process list. Each process reports its name, PID and optional address.

- `bind` takes an absolute `path` and uses Git to find the existing checkout root. Each root belongs to at most one session in the database. A session may bind one root at a time.
- `start` rechecks the root and launches a foreground executable in a new process group. It receives `SWARMPORT_SESSION_ID` and the daemon's PATH, HOME, LANG, TMPDIR and USER when available. Standard streams go to the null device. The daemon permits 64 managed processes in total.
- With `http` enabled, SwarmPort sets HOST to 127.0.0.1 and PORT to a dynamically selected port. A temporary SQLite table supplies process-owned services to discovery and routing. Manual registrations cannot replace them. Port handoff is best effort and has no readiness probe.
- `list` reports live processes. `stop` takes a session-local `name`. Stop, deletion, lease expiry and normal daemon shutdown terminate owned groups with SIGTERM followed by SIGKILL after a short grace period. A one-second sweep detects exited leaders and removes temporary services.
- `unbind` requires no remaining managed processes. Session deletion cascades to the binding. Neither operation modifies Git.

The daemon retains live child handles and never signals PIDs recovered from disk. Forced daemon termination or processes that detach from the group can leave unmanaged children behind. A binding controls the working directory and provides no filesystem sandbox.

## M6 local MCP adapter

The `swarmport mcp` subcommand uses rmcp over stdio. Each adapter process has one session slot. The adapter supplies the session ID to the same Unix-socket client used by the CLI. A tool call cannot select another session, bind a worktree, launch a command, issue a credential or configure a shared base.

| Tool | Inputs | Behavior |
| --- | --- | --- |
| create_session | name, optional ttl in seconds | Create one ephemeral session with a default lease of 3600 seconds |
| inspect_session | none | Read session metadata, worktree, processes and local services |
| list_services | none | List local registrations |
| register_route | name, address | Add a loopback registration without replacing existing names |
| explain_route | name | Read the current proxy decision and revision |
| renew_session | ttl in seconds | Reset the lease from now |
| release_session | none | Delete the assigned session and clear the slot, including after an expired-session error |
| operation_status | name | Report the running process or its most recent recorded outcome |

With `--session ID`, the router exposes only inspect_session, list_services, explain_route and operation_status. The operator selects the ID at startup. Disconnecting does not delete a session. A new adapter cannot acquire write access to an existing session. Tool failures use structured error codes. Diagnostics stay off stdout.

The daemon accepts `POST /v1/explain` with `{"session_id":1,"name":"api"}`. It uses the active grant and the same snapshot resolver as the proxy. Decisions are `proxy_disabled`, `no_credential`, `no_route`, `session` or `base`. Successful lookups include an address. The endpoint never returns the grant token. A decision describes routing at lookup time and does not test upstream health.

## M7 diagnostics

Same-user clients can read `GET /v1/diagnostics` over the control socket. Uptime is monotonic. Session deadlines and event timestamps use Unix milliseconds. Counts reflect active sessions and their services, plus tracked child handles until the next sweep. The optional revision identifies the current proxy snapshot.

The proxy records one outcome per completed handler. Forwarded counts include upstream HTTP errors. Denied counts authentication failures, missing counts absent routes, and failures cover other local errors and timeouts. The elapsed microseconds include upstream I/O and buffering through response construction. Connections dropped before handler completion are excluded. No request data is retained.

Temporary SQLite triggers record creation, renewal, deletion and expiry in the same transaction as session changes. The latest 64 events are returned newest first with numeric session IDs. Events and counters reset on restart and are intended for local diagnosis only.

## M8 supervised command outcomes

Workspace replies retain the live `processes` array and add `completed`. For a normally exited leader, SwarmPort records its exit code before reaping the process group. A signal death records the signal number instead. Explicit stops set `stopped` and leave both numbers null. Each entry includes the process name and PID so clients can identify a specific invocation.

A temporary SQLite table holds at most 16 distinct completed names per session in recording order, newest first. Successful launches invalidate any previous result for the same name. Unbinding, session removal and daemon restart discard the records. They contain no arguments, environment or command output.

MCP `operation_status` returns `running`, `process` and `completed`. A null completion with no running process means no outcome is available. It must not be interpreted as success. This interface reports command termination, not HTTP readiness or application health.

## M9 private alpha

The CLI starts a background daemon in a separate process group and checks its PID using the authenticated status API. The daemon does not install a login service. A same-user `POST /v1/stop` request triggers the same drain and cleanup as SIGTERM. The CLI waits for socket removal.

The `init` action on `POST /v1/sessions` accepts an absolute checkout path and an optional name. Worktree resolution, persistent session creation and binding run in one transaction. Repeated initialization returns the existing session without changing its lease. A different requested name for a bound worktree fails. No project files are created.

Doctor checks Git availability, daemon reachability, protocol compatibility and version agreement. MCP configuration generation prints settings without changing client files or issuing credentials.

## Worktree processes

Send `POST /v1/worktree` over the same-user Unix socket. The request limit is 4 KiB. The daemon resolves `path` to its checkout root and finds the session bound to that root, so requests carry no session ID.

| Action | Request body |
| --- | --- |
| Start a process | `{"action":"up","path":"/src/feature","session":null,"ttl":3600,"name":"api","argv":["./server"],"http":true}` |
| Stop all processes | `{"action":"down","path":"/src/feature"}` |

- `up` selects or creates the session, binds the root, sets the lease and launches the process in one transaction. Concurrent requests for one root share a session, and a failure rolls back every step. `ttl` is required, so a session that `up` creates always has a lease. A persistent session, such as one from `init`, stays persistent.
- An explicit `session` creates that session or adopts an unbound one. Without it, a new session gets the same default name as `init` and never adopts an existing session.
- `down` stops every managed process in the bound session. It then deletes a leased session. A persistent session keeps its binding, registrations and proxy credential.

Replies contain `api_version`, `session` and `processes`. `session` is null when `down` finds no bound session. `processes` lists the process that `up` started or the processes that `down` stopped. Selection failures return 409 with `worktree_in_use`, `session_bound_to_another_worktree` or `default_session_name_in_use`. Other failures use the session and workspace codes.

The CLI implements `up --wait` with the workspace API, because a control connection lasts at most five seconds. It polls the assigned address and accepts a connection only while the launched PID is still listed. On SIGINT or SIGTERM it stops the process, as it does on a timeout. A client that times out waiting for a control reply does not cancel the request, so `up` may still take effect. The MCP adapter does not expose these commands.
