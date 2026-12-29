# Modiegi DevMesh

A local Rust runtime for routing application traffic across independent development sessions.

**M5 · Worktrees and process supervision.** A local daemon binds Git worktrees to sessions, launches foreground processes and routes HTTP requests on macOS and Linux.

## Try it

In one terminal, run `cargo run -p devmesh -- daemon`. In another terminal in the same workspace, run

```sh
cargo run -p devmesh -- status
cargo run -p devmesh -- status --json
```

Stop the daemon with Ctrl+C or SIGTERM. It drains active requests and removes its socket. A hard kill can leave a stale socket. Verify the daemon has exited before removing that file and restarting.

The default socket is `~/.devmesh/control.sock`. Set `DEVMESH_SOCKET` in both terminals or pass `--socket PATH` to each command. The daemon can create the final directory. Existing socket directories must be private (0700) and owned by the current user.

## Manage sessions

With the daemon running, try the following. Replace `1` with the numeric ID printed for `feature`.

```sh
cargo run -- session create feature --ttl 600
cargo run -- session create base --persistent
cargo run -- session list --json
cargo run -- session inspect 1
cargo run -- session renew 1 --ttl 1200
cargo run -- session delete 1
```

A session defaults to a one-hour lease. Renewal sets the remaining lifetime from now (1–86,400 seconds). Leased sessions end on expiry or daemon restart. Persistent sessions survive restarts until explicitly deleted. Any process running as the daemon user can manage these sessions. Ending a session removes its service registrations.

Names are case-sensitive and unique among active sessions. Use 1–63 ASCII letters, digits, underscores or hyphens. Each daemon supports up to 64 active sessions.

## Discover services

Create a session and replace `1` below with its ID. The same name can point to a different address in another session.

```sh
cargo run -- service --session 1 register api 127.0.0.1:8000
cargo run -- service --session 1 resolve api
cargo run -- service --session 1 apply examples/services.json
cargo run -- service --session 1 list --json
cargo run -- service --session 1 unregister api
```

Registration rejects duplicates. Applying a JSON manifest adds or updates all listed names in one transaction and preserves unlisted names. In this example, `api` moves to port 8100 and `web` appears on port 8080. The registry accepts up to 64 named loopback endpoints per session. Discovery returns stored addresses without starting services, checking availability or forwarding traffic.

## Route an HTTP request

Start the daemon with `cargo run -- daemon --proxy 127.0.0.1:9000` instead of the default control-only command. Use port 0 for a dynamically assigned port and check `cargo run -- status` for the address.

With an HTTP app listening on 127.0.0.1:8000, run the following in another terminal. Substitute your session ID for 1.

```sh
cargo run -- session create demo
cargo run -- service --session 1 register api 127.0.0.1:8000
token=$(cargo run --quiet -- token 1)
printf 'X-DevMesh-Token: %s\n' "$token" | curl -H @- -H 'X-DevMesh-Service: api' http://127.0.0.1:9000/
unset token
```

Each `token` command replaces the previous credential for that session. Keep it private. To opt into shared services, run `token 1 --base 2` with an active base session. This grants access to every service in session 2 unless overridden by name in session 1. Without a base, a missing service returns 404. Tokens expire with their sessions and are cleared on daemon restart.

## Run a process in an existing worktree

With the daemon running, create a session and substitute its ID for 1. Run these commands from a Git checkout. DevMesh uses the checkout root even if you bind a subdirectory.

```sh
cargo run -- session create worker
cargo run -- workspace --session 1 bind .
cargo run -- workspace --session 1 start example -- sleep 60
cargo run -- workspace --session 1 list --json
cargo run -- workspace --session 1 stop example
cargo run -- workspace --session 1 unbind
```

For an HTTP app that reads `HOST` and `PORT`, use `workspace --session 1 start api --http -- ./your-server` while bound. This adds a temporary service named `api` for discovery and proxying. The port is released just before launch, so another process could claim it. Registration does not guarantee readiness. Stop the process to remove its registration.

Only start trusted foreground commands. They run with your user permissions and can modify the worktree. DevMesh passes arguments directly, discards standard output and error, and never checks out branches or deletes worktrees. A persistent session remembers its binding across daemon restarts. Processes are never automatically restarted.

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
