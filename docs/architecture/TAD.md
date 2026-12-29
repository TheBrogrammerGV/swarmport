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
