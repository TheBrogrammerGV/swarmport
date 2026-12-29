# Modiegi DevMesh

A local Rust runtime for routing application traffic across independent development sessions.

**M1 · Local control plane.** The CLI queries a foreground daemon over a Unix socket on macOS and Linux. Session management and application traffic routing are planned.

## Try it

In one terminal, run `cargo run -p devmesh -- daemon`. In another terminal in the same workspace, run

```sh
cargo run -p devmesh -- status
cargo run -p devmesh -- status --json
```

Stop the daemon with Ctrl+C or SIGTERM. It drains active requests and removes its socket. A hard kill can leave a stale socket. Verify the daemon has exited before removing that file and restarting.

The default socket is `~/.devmesh/control.sock`. Set `DEVMESH_SOCKET` in both terminals or pass `--socket PATH` to each command. The daemon can create the final directory. Existing socket directories must be private (0700) and owned by the current user.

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
