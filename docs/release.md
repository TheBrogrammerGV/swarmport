# SwarmPort release checklist

The native archive is an unsigned development build. Extract it and run `./swarmport --help`. The source checkout is required for the Cargo commands and benchmark scripts in the README.

## Verify a candidate

1. Check the exact commit on Linux and macOS. Confirm Linux CI passes. While macOS CI is paused, run the README checks, packaging script and five-worktree smoke test manually on macOS.
2. Run `sh scripts/package.sh` from the source checkout on each native host. It builds with the lockfile, extracts the archive, smoke-tests the CLI and verifies its SHA-256 digest. The archive and checksum stay in `target/dist`. To verify again, run `shasum -a 256 -c *.sha256` inside that directory.
3. Run `python3 benches/workflows.py` and retain the JSON output with the revision. Repeat on an idle host before drawing performance conclusions. Investigate routing, denial or cleanup failures before shipping.
4. Exercise one real coding-agent client against a temporary checkout. Check MCP discovery, read-only restrictions, session cleanup and compatibility with that client's protocol version.
5. Review dependency advisories and redistribution terms, include the AGPL-3.0-only license and matching source, and confirm signing and macOS notarization requirements before distribution. Packaging does not authorize publishing.

## Operational boundaries

- Use a private socket directory. Any process running as the same user can exercise the control API, including launching programs. Do not run the daemon with elevated privileges or expose the socket to untrusted code.
- Keep proxy tokens private. HTTP forwarding is loopback-only, buffered and unencrypted. Ports are handed off on a best-effort basis. An address alone does not establish upstream identity or readiness.
- A forced shutdown may leave detached processes or a stale socket. Verify process ownership and daemon state before manual cleanup. Do not reuse old PIDs for termination.
- Before upgrades, stop the daemon and back up the SQLite database beside the socket. Test restoration with the previous binary in a separate private directory. Restore the matching binary and database together if rollback is required.
