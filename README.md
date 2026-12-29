# SwarmPort

**Swarm the code. Keep your ports clean.**

SwarmPort lets you and your coding agents run several versions of the same app side by side on one machine.

## Why SwarmPort?

You give five coding agents five Git worktrees. In the spirit of xQc’s vibe coding streams, chat, we’re **SWARMING IT**.

Unfortunately, *it* is `localhost:3000`.

Git worktrees keep code changes separate. SwarmPort does the same for the services you run. You can test a checkout fix while an agent rewrites the cart. Both sessions can call their own backend `api` and share one inventory service. You know which version answered each request, and you only have to start inventory once.

When you finish testing, end your session. SwarmPort stops the processes it started for you and leaves the agent’s session running. No hunting for stray PIDs or asking which terminal you can safely close.

SwarmPort is a local Rust runtime for macOS and Linux. You can use it from the CLI or through an MCP client.

## Private alpha

See the [binary installation guide](docs/alpha.md) for macOS and Linux. After installing, run these commands inside a trusted Git checkout.

```sh
swarmport start
swarmport doctor
swarmport init
```

Use `swarmport stop` to stop the daemon and its managed processes. Run `swarmport mcp-config codex` or `swarmport mcp-config claude` to print client configuration.

## Try it

SwarmPort is an early development build for macOS and Linux. Install Git and [rustup](https://rustup.rs/), then clone the repository. The toolchain file selects Rust 1.101.0.

```sh
git clone https://github.com/TheBrogrammerGV/swarmport.git
cd swarmport
cargo build --workspace --locked
```

Run only trusted code. All processes running as your user can use the control socket to launch commands. See the [security policy](SECURITY.md) and [migration guide](docs/migration.md).

In one terminal, run `cargo run -p swarmport -- daemon`. In another terminal in the same workspace, run

```sh
cargo run -p swarmport -- status
cargo run -p swarmport -- status --json
```

Stop the daemon with Ctrl+C or SIGTERM. It drains active requests and removes its socket. A hard kill can leave a stale socket. Verify the daemon has exited before removing that file and restarting.

The default socket is `~/.swarmport/control.sock`. Set `SWARMPORT_SOCKET` in both terminals or pass `--socket PATH` to each command. The daemon can create the final directory. Existing socket directories must be private (0700) and owned by the current user.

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
printf 'X-SwarmPort-Token: %s\n' "$token" | curl -H @- -H 'X-SwarmPort-Service: api' http://127.0.0.1:9000/
unset token
```

Each `token` command replaces the previous credential for that session. Keep it private. To opt into shared services, run `token 1 --base 2` with an active base session. This grants access to every service in session 2 unless overridden by name in session 1. Without a base, a missing service returns 404. Tokens expire with their sessions and are cleared on daemon restart.

## Run a process in an existing worktree

With the daemon running, create a session and substitute its ID for 1. Run these commands from a Git checkout. SwarmPort uses the checkout root even if you bind a subdirectory.

```sh
cargo run -- session create worker
cargo run -- workspace --session 1 bind .
cargo run -- workspace --session 1 start example -- sleep 60
cargo run -- workspace --session 1 list --json
cargo run -- workspace --session 1 stop example
cargo run -- workspace --session 1 unbind
```

For an HTTP app that reads `HOST` and `PORT`, use `workspace --session 1 start api --http -- ./your-server` while bound. This adds a temporary service named `api` for discovery and proxying. The port is released just before launch, so another process could claim it. Registration does not guarantee readiness. Stop the process to remove its registration.

Check `workspace --session 1 list` for the last outcome of up to 16 completed commands. An exit code of 0 means success. A signal or an explicit stop is reported separately. Starting the same name again clears the previous result.

Only start trusted foreground commands. They run with your user permissions and can modify the worktree. SwarmPort passes arguments directly, discards standard output and error, and never checks out branches or deletes worktrees. A persistent session remembers its binding across daemon restarts. Processes are never automatically restarted.

## Use one command per worktree

`up` and `down` act on the Git worktree that contains the current directory, so you do not need a session ID. With `swarmport` on your PATH, start the daemon and run these commands from a worktree.

```sh
swarmport start
swarmport up api --http --wait 30 -- ./your-server
swarmport up worker -- ./your-worker
swarmport down
```

`up` uses the session bound to the worktree, including one that `init` created. If there is none, it creates a leased session named after the worktree directory and binds it. Pass `--session-name NAME` to choose the name or to bind an existing unbound session. The command runs from the worktree root, with the same environment and port handling as `workspace start`.

For a persistent session, run `init` before the first `up`. If `up` already created a leased session, run `down` and then `init`.

Each `up` sets the lease to `--ttl` seconds from now. The default is 3600, which can shorten a longer lease. Persistent sessions are unchanged. If the name belongs to a running process or, with `--http`, to a registered service, `up` fails. It also fails if the command cannot launch. In each case the session, binding and lease stay as they were.

With `--http`, add `--wait SECONDS` to return after the process accepts a TCP connection. This does not check application health. If the process exits first, time runs out or you interrupt the wait, `up` fails and the process does not keep running. The session remains, and a leased session still expires as usual.

Add `--json` to print `session_id`, `name`, `pid` and `address` for scripts. `up` does not issue a proxy token.

`down` stops all processes in the worktree's session, including any that `up` did not start. It then deletes a leased session and its services. A persistent session keeps its binding and registered services. `down` succeeds if no session is bound.

## Connect an MCP client

Build with `cargo build --locked`, then start `target/debug/swarmport daemon` in one terminal. Configure your MCP client to launch the adapter over stdio. Replace the example path with the absolute path to your binary.

```json
{
  "mcpServers": {
    "swarmport": {
      "command": "/absolute/path/to/swarmport/target/debug/swarmport",
      "args": ["mcp"]
    }
  }
}
```

Give each agent its own adapter process. If the daemon uses a custom socket, pass the same `--socket` path to the adapter. For read-only access to an existing session, use `["mcp", "--session", "1"]` with the desired ID.

Try this prompt in the client.

> Create a SwarmPort session named review with a 600-second lease. Register api at 127.0.0.1:8100, inspect the session and explain the api route. Release the session when finished.

The adapter can register an endpoint without starting the application. For live traffic, the operator must enable the proxy and issue a credential with the CLI. An explanation of `proxy_disabled` or `no_credential` identifies which step is missing. Tool responses omit credentials.

Release sessions explicitly. Disconnecting leaves an owned session alive until its lease expires. Read-only access applies to the adapter's tools. A client with independent shell access as the daemon user can still invoke the CLI.

Run `cargo test --locked -p swarmport --test control mcp::` to exercise the stdio protocol and five concurrent client routes.

## Run SwarmPort on its own code

From a trusted checkout with Python 3.9+, Git and the Codex CLI on your PATH, run

```sh
cargo build --locked --release -p swarmport
python3 scripts/dogfood.py
```

This uses the installed Codex app-server as an MCP client. It creates five temporary Git worktrees from HEAD and assigns each one a SwarmPort crate. Each session launches `cargo test` under the same process name, `tests`. Codex checks the PID and exit code for each command. A read-only connection verifies a deliberately failed rerun, then the harness checks that releasing one session leaves the other four intact.

Use `--include-changes` to apply tracked changes under `crates/` and in the root Cargo files to each copy. Untracked files are excluded. The script uses a temporary local clone, a private daemon, an isolated Codex home and a shared scratch Cargo target. Cargo can serialize builds on its target lock. Tests run offline with cached dependencies. The script sends no model prompts and makes no changes to your normal Codex configuration. The installed app-server may attempt background network connections.

## Diagnose and validate

Run `cargo run -- diagnostics` or `cargo run -- diagnostics --json` against the daemon. The report includes active session and service counts, tracked processes, routing revision, proxy outcomes, handler times and the latest 64 session events. It excludes names, endpoints, tokens, payloads and command arguments.

From the source checkout, run the native release checks and five-worktree benchmark with Git, Python 3.9+ and standard Unix tools available.

```sh
sh scripts/package.sh
python3 benches/workflows.py > target/workflows.json
```

See the [benchmark method and local sample](docs/benchmarks/README.md) and [release checklist](docs/release.md). No release is published by these commands.

## Development checks

Install rustup. The first Cargo command installs Rust 1.101.0, rustfmt and Clippy from `rust-toolchain.toml`. GitHub Actions runs these checks on Linux for pull requests and pushes to main. While macOS CI is paused, run the same checks locally on macOS.

```sh
cargo build --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## Workspace crates

- `swarmport` assembles the executable and dispatches CLI and daemon commands.
- `swarmport-domain` defines sessions, services and ownership rules.
- `swarmport-protocol` defines versioned control messages.
- `swarmport-net` handles proxy traffic and route lookup.
- `swarmport-runtime` coordinates state, persistence and supervised processes.

See the [product requirements](docs/product/PRD.md) and [architecture decisions](docs/architecture/TAD.md).

## License

SwarmPort by Modiegi is licensed under the [GNU Affero General Public License, version 3 only](LICENSE) (`AGPL-3.0-only`). See [Contributing](CONTRIBUTING.md) to get involved.
