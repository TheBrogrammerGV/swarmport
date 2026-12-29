# DevMesh technical architecture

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

The server accepts up to 64 concurrent connections, with one request per connection and a five-second deadline. The client limits response bodies to 16 KiB. Run `cargo test -p devmesh --test control` to exercise the executable against a temporary socket.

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

SQLite state lives beside the socket with `.sqlite3` appended to its path. Serialized transactions check expiry before every command. A one-second sweep removes idle expired records. Startup discards all leases. IDs are never reused within a database. The UID is the authorization boundary for this milestone. Per-agent access and cleanup of future session-owned processes remain separate work.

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

Each HTTP request must provide one `X-DevMesh-Token` and one case-sensitive service name in `X-DevMesh-Service`. The proxy checks the primary lease before resolving a session override or an explicitly granted, active base. Unavailable overrides never trigger fallback. The upstream receives its own Host and the original application Authorization header. The proxy strips routing credentials and hop-by-hop headers. Responses include `X-DevMesh-Revision` and disable caching.

Control mutations publish a new immutable snapshot under the store lock. Each request selects a destination from one revision before reading the body. In-flight requests retain that destination. Invalid credentials return 401, missing routes 404, upstream failures 502 and forwarding timeouts 504.

M4 supports plain HTTP/1 origin-form requests, one per connection. Bodies are buffered up to 8 MiB each, with a 10-second forwarding deadline, a 15-second connection limit and at most 128 concurrent connections. Upgrades, CONNECT, streaming and upstream TLS are outside this implementation.
