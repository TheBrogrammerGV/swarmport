#!/bin/sh
set -eu
tmp=$(mktemp -d /tmp/swarmport.XXXXXXXX)
export SWARMPORT_BIN_DIR="$tmp/bin" SWARMPORT_SOCKET="$tmp/control.sock" SWARMPORT_DIST=${SWARMPORT_DIST:-"$PWD/target/dist"}
bin="$SWARMPORT_BIN_DIR/swarmport"
cleanup() {
    if [ -x "$bin" ]; then "$bin" stop >/dev/null 2>&1 || true; fi
    rm -rf "$tmp"
}
trap cleanup EXIT
expect_failure() {
    expected=$1
    shift
    if output=$(sh scripts/install.sh "$@" 2>&1); then
        echo "Unexpected installer success: $*" >&2
        exit 1
    fi
    printf '%s\n' "$output" | grep -F "$expected"
}
expect_failure "No managed binary" upgrade
test ! -e "$bin"
sh scripts/install.sh
expect_failure "Already installed" install
git init -q "$tmp/project"
"$bin" start --proxy 127.0.0.1:0
"$bin" doctor --json
expect_failure "Run swarmport stop" upgrade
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
