# Contributing to SwarmPort

Start with the [quick start](README.md#try-it). For a bug, include your OS, Rust version, the smallest reproducer and the expected and actual behavior. Use the [security policy](SECURITY.md) for sensitive reports.

For a change, branch from main, keep the pull request focused and add a regression test. Use temporary directories and dynamic loopback ports. Exercise isolation, permission failures and cleanup. Update the CLI examples and [control API](docs/architecture/TAD.md) if behavior changes.

```sh
cargo fmt --all -- --check
cargo build --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Tests create local sockets, temporary Git worktrees and child processes. See the [benchmark method](docs/benchmarks/README.md) before reporting performance changes. Remove private paths, credentials and command output containing secrets from submissions.

SwarmPort uses [AGPL-3.0-only](LICENSE). Submit only material you have permission to contribute under that license.
