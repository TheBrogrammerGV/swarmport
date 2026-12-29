# SwarmPort private alpha · v0.1.0-alpha.2

This preview is for trusted local projects on Apple Silicon macOS and x86-64 Linux with glibc. It is unsigned. Git and an authenticated GitHub CLI with access to TheBrogrammerGV/swarmport are required for the download instructions. No Rust installation is needed to run the binaries.

## Install

Download the installer into a new directory, review it and run it as your normal user.

```sh
gh release download v0.1.0-alpha.2 --repo TheBrogrammerGV/swarmport --pattern install.sh
sh install.sh
export PATH="$HOME/.local/bin:$PATH"
swarmport --version
```

Set `SWARMPORT_BIN_DIR` to an absolute directory to override the default. Keep the same setting for upgrades and removal. Use `install` for a fresh installation and `upgrade` to replace an existing managed binary. To use downloaded files offline, place the matching archive and checksum together and set `SWARMPORT_DIST` to their directory. Checksums detect corruption. Download only from the trusted private release.

## First project

Inside a trusted Git checkout, run

```sh
swarmport start --proxy 127.0.0.1:0
swarmport doctor
swarmport init
swarmport session list
```

Start launches a background process for the current user. It does not install an operating system service or start at login. Use `swarmport status` to find the selected proxy port. Without `--proxy`, the daemon only serves the local control socket. If startup fails, run `swarmport daemon` with the same options to see the error.

Init creates a persistent session named after the worktree root. Repeating it reuses the existing binding, including any lease. Use `--name my-project` for a name collision. It never edits the checkout. Use `swarmport workspace --session 1 list` with the ID returned by init.

## Connect a client

```sh
swarmport mcp-config codex --session 1
swarmport mcp-config claude --session 1
```

Replace 1 with the ID from init. Merge the printed TOML into your Codex configuration or the printed JSON into your Claude Code MCP settings. Review the absolute paths and restart the client. No configuration is written automatically. The session option exposes read-only tools for the selected session. Omit it for an adapter that can create its own leased session. The control socket trusts other processes running as your OS user.

## Upgrade or remove

Run `swarmport stop` before switching versions. It stops managed processes and drains requests. Leases and proxy tokens do not survive a daemon restart. Persistent sessions remain. Stop any custom-socket instances separately. Back up the SQLite database alongside the socket after shutdown.

Download the new release's installer into an empty directory and use `sh install.sh upgrade`, then start the daemon again. To remove the managed binary, run `sh install.sh uninstall`. This leaves your data and client settings intact. Remove obsolete MCP entries manually.

Please report issues privately with the version, platform, steps to reproduce and redacted diagnostic output. Omit tokens and private paths.
