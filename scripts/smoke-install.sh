#!/bin/sh
set -eu
tmp=$(mktemp -d /tmp/swarmport.XXXXXXXX)
export SWARMPORT_BIN_DIR="$tmp/bin" SWARMPORT_SOCKET="$tmp/control.sock" SWARMPORT_DIST="$PWD/target/dist"
bin="$SWARMPORT_BIN_DIR/swarmport"
cleanup() {
    if [ -x "$bin" ]; then "$bin" stop >/dev/null 2>&1 || true; fi
    rm -rf "$tmp"
}
trap cleanup EXIT
sh scripts/install.sh
git init -q "$tmp/project"
"$bin" start --proxy 127.0.0.1:0
"$bin" doctor --json
(cd "$tmp/project" && "$bin" init && "$bin" init)
"$bin" stop
sh scripts/install.sh upgrade
"$bin" start
"$bin" session list --json | python3 -c 'import json,sys; assert len(json.load(sys.stdin)["sessions"])==1'
"$bin" stop
sh scripts/install.sh uninstall
test ! -e "$bin"
test -f "$SWARMPORT_SOCKET.sqlite3"
printf 'unmanaged\n' > "$bin"
if sh scripts/install.sh 2>/dev/null; then echo "Unmanaged file overwritten" >&2; exit 1; fi
test "$(cat "$bin")" = unmanaged
