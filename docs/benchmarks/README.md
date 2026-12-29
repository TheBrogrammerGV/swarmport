# Five-worktree validation

Build with `cargo build --release --locked` and run `python3 benches/workflows.py --rounds 100`. JSON goes to stdout. The CI smoke test uses five rounds and checks correctness without imposing a timing threshold on shared runners.

The harness creates an empty temporary Git repository, five detached worktrees and one daemon per scenario. Each worktree runs a Python HTTP endpoint returning its own identity. The isolated baseline runs five dependency servers. The shared case uses one dependency in a base session. Both use the same SwarmPort build. CLI and MCP modes differ in session management. Binding, launching and token issuance always use the operator CLI. MCP uses five independent stdio clients.

For each scenario the harness checks API and dependency responses, then times five simultaneous workers making fresh HTTP connections directly and through the proxy. The measured requests target the private APIs. Dependency servers are resident during timing and are queried separately during validation. After measurement the harness expires one lease, checks that the old token is denied for the dependency, queries the other four workflows and requires zero remaining sessions, services and processes after cleanup.

## Local sample

[Raw measurements](swarmport-macos-arm64.json) from one Apple Silicon run with Rust 1.101.0, 100 rounds and 500 requests per path per scenario.

| Mode | Dependencies | Startup ms | Processes | Direct p50 / p95 µs | Proxy p50 / p95 µs | Proxy RSS MiB |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| CLI | Isolated | 3831 | 11 | 474 / 803 | 575 / 873 | 165.7 |
| CLI | Shared | 2531 | 7 | 541 / 951 | 716 / 1192 | 103.0 |
| MCP | Isolated | 4794 | 16 | 395 / 631 | 485 / 734 | 192.9 |
| MCP | Shared | 369 | 12 | 408 / 630 | 487 / 732 | 129.5 |

Startup includes daemon launch, session setup, process readiness and credential issuance after Git setup. Elapsed request times include the Python client and HTTP server. Percentiles use nearest rank. RSS sums process snapshots after each phase and can double-count shared pages. CPU is the change in cumulative process CPU seconds from ps, which can round short runs down to zero. Measurements include daemon, servers and any persistent adapters, excluding the harness and transient CLI processes.

The four fewer dependency processes account for most of the RSS difference in this fixture. Startup varied substantially. A single run with fixed phase ordering does not establish a performance target or a speedup for real applications.
