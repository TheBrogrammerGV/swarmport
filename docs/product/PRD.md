# SwarmPort product requirements

Summary reconstructed from the v1.1 discussion. SwarmPort is the official project name.

Developers and coding agents should be able to work on several changes to one application concurrently, sharing infrastructure while independently routing services.

## MVP validation

Bind five existing Git worktrees to five sessions. Give each a distinct API response and a common shared dependency. Send requests concurrently and verify each response against its expected worktree. Inspect the route decision, expire one session and confirm the other four remain operational. Check that shared resources survive and private resources are released.

Repeat through the CLI and local MCP adapter. Record startup time, latency, CPU and memory against an equivalent isolated setup. Five concurrent workflows are a target awaiting validation.

## Product decisions

## Decision 1 — Product direction

SwarmPort will be a **local-first developer runtime with a path toward enterprise-wide deployment.**

## Decision 2 — Core product responsibility

SwarmPort will be **networking-first, runtime-aware**.

## Decision 3 — Networking abstraction

SwarmPort will use **session-aware named service routing** as its primary networking abstraction.

## Decision 4 — Environment composition

SwarmPort will support layered, reusable environment profiles with session-specific overrides. The MVP will initially support a base profile and a session override layer.

## Decision 5 — Session lifecycle

SwarmPort will support persistent and ephemeral sessions, renewable leases and automatic cleanup of session-owned resources.

## Decision 6 — Service discovery

SwarmPort will support declarative service manifests, explicit registration and a pluggable discovery architecture.

## Decision 7 — Network integration

SwarmPort will progressively support explicit endpoints, reverse and forward proxies, session context injection and, eventually, optional transparent network interception.

## Decision 8 — Resource isolation and sharing

SwarmPort will support policy-driven resource composition, with explicit sharing permissions and session-level resource ownership.

## Decision 9 — Programmatic control interface

SwarmPort will be API-first, with the CLI, SDKs, MCP integrations and future graphical interfaces consuming a common versioned control API.

## Decision 10 — Security and trust boundaries

SwarmPort will adopt a secure-by-default architecture with session ownership, scoped capabilities, explicit resource permissions and progressive enterprise security enforcement.

## Decision 11 — Observability and diagnostics

SwarmPort will focus on development-specific diagnostics, routing explainability, session events and lightweight telemetry, rather than becoming a general-purpose observability platform.

## Decision 12 — Performance engineering

Performance will be a continuous product requirement, supported by reproducible benchmarks, resource consumption measurements and automated regression testing.

## Decision 13 — Extensibility

SwarmPort will support native Rust adapters, versioned external integration contracts and future WebAssembly plugins.

## Decision 14 — Deployment architecture

SwarmPort will use autonomous nodes with optional enterprise coordination. Standalone operation will not require a central server or cloud subscription.

## Release direction

Git worktree binding and basic MCP support belong in the MVP. Branch management and agent orchestration remain external. The project uses AGPL-3.0-only.
