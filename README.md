# Modiegi DevMesh

A local Rust runtime for routing application traffic across independent development sessions.

**M0 · Workspace scaffold.** The executable and library tests are Cargo placeholders. The first runtime milestone is a CLI talking to a daemon over a Unix socket.

## Getting started

Install rustup. The first Cargo command installs Rust 1.101.0, rustfmt and Clippy from `rust-toolchain.toml`. GitHub Actions runs these checks on Linux and macOS for pull requests and pushes to main.

```sh
cargo build --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## Planned crate responsibilities

- `devmesh` assembles the executable and dispatches CLI and daemon commands.
- `devmesh-domain` defines sessions, services and ownership rules.
- `devmesh-protocol` defines versioned control messages.
- `devmesh-net` handles proxy traffic and route lookup.
- `devmesh-runtime` coordinates state, persistence and supervised processes.

See the [product requirements](docs/product/PRD.md) and [architecture decisions](docs/architecture/TAD.md).
