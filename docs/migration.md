# Moving from DevMesh to SwarmPort

The GitHub repository has moved. Existing clones can keep their directory name.

```sh
git remote set-url origin https://github.com/TheBrogrammerGV/swarmport.git
git pull --ff-only
cargo build --release --locked
```

| Before | Now |
| --- | --- |
| `devmesh` CLI and MCP server | `swarmport` |
| `~/.devmesh/control.sock` | `~/.swarmport/control.sock` |
| `DEVMESH_SOCKET` | `SWARMPORT_SOCKET` |
| `DEVMESH_SESSION_ID` | `SWARMPORT_SESSION_ID` |
| `X-DevMesh-Token`, `X-DevMesh-Service`, `X-DevMesh-Revision` | `X-SwarmPort-Token`, `X-SwarmPort-Service`, `X-SwarmPort-Revision` |

Update MCP client commands, server names, scripts and HTTP clients together. Use the new headers only. Restart the client and issue fresh tokens.

## Local state

By default SwarmPort starts with a new database. The old database is left in place. To preserve persistent sessions, stop both daemons cleanly, back up the old database and copy it into the new private directory before starting SwarmPort for the first time. For the default paths on macOS and Linux:

```sh
mkdir -m 700 "$HOME/.swarmport" &&
  cp -n "$HOME/.devmesh/control.sock.sqlite3" "$HOME/.swarmport/control.sock.sqlite3"
```

If the destination directory already exists, the command stops. Inspect it before choosing which database to use. Do not copy a live database or the socket. Leases, running processes and proxy credentials are temporary. Confirm persistent bindings and service addresses with `swarmport session list`, `swarmport workspace --session ID list` and `swarmport service --session ID list`. Rebind any worktrees whose paths changed.
