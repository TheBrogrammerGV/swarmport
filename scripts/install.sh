#!/bin/sh
# Install a verified native archive, or remove only our own unchanged binary.
set -eu
repo=TheBrogrammerGV/swarmport
version=0.1.0-alpha.2
dir=${SWARMPORT_BIN_DIR:-"$HOME/.local/bin"}
bin="$dir/swarmport"
marker="$dir/.swarmport.sha256"
fail() { echo "$*" >&2; exit 1; }
digest() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}'
    else shasum -a 256 "$1" | awk '{print $1}'; fi
}
case "$dir" in /*) ;; *) fail "SWARMPORT_BIN_DIR must be absolute";; esac
[ "$#" -le 1 ] || fail "Usage: sh install.sh [install|upgrade|uninstall]"
action=${1:-install}
case "$action" in install|upgrade|uninstall) ;; *) fail "Usage: sh install.sh [install|upgrade|uninstall]";; esac
if [ -e "$bin" ] || [ -L "$bin" ]; then
    [ -f "$bin" ] && [ ! -L "$bin" ] && [ -f "$marker" ] && [ ! -L "$marker" ] &&
        [ "$(digest "$bin")" = "$(cat "$marker")" ] || fail "Refusing to change unmanaged binary: $bin"
    [ "$action" != install ] || fail "Already installed: $bin. Run install.sh upgrade to replace it."
    if "$bin" status >/dev/null 2>&1; then fail "Run swarmport stop before upgrading or uninstalling"; fi
    if [ "$action" = uninstall ]; then
        rm "$bin" "$marker"
        echo "Removed $bin. Session data was preserved."
        exit 0
    fi
elif [ "$action" != install ]; then
    fail "No managed binary at $bin. Run install.sh install first."
fi
case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) host=aarch64-apple-darwin ;;
    Linux-x86_64) host=x86_64-unknown-linux-gnu ;;
    *) fail "No alpha binary for this platform. Build from source with Cargo." ;;
esac
name=swarmport-$version-$host
archive=$name.tar.gz
mkdir -p "$dir"
tmp=$(mktemp -d "$dir/.swarmport-install.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
if [ -n "${SWARMPORT_DIST:-}" ]; then
    cp "$SWARMPORT_DIST/$archive" "$SWARMPORT_DIST/$archive.sha256" "$tmp/"
else
    command -v gh >/dev/null || fail "Install GitHub CLI and authenticate with gh auth login"
    gh release download "v$version" --repo "$repo" --dir "$tmp" -p "$archive" -p "$archive.sha256"
fi
expected=$(awk 'NR==1 {print $1}' "$tmp/$archive.sha256")
[ -n "$expected" ] && [ "$(digest "$tmp/$archive")" = "$expected" ] || fail "Archive checksum mismatch"
tar -xzf "$tmp/$archive" -C "$tmp" "$name/swarmport"
exe="$tmp/$name/swarmport"
[ -f "$exe" ] && [ ! -L "$exe" ] && [ "$("$exe" --version)" = "swarmport $version" ] || fail "Unexpected executable"
digest "$exe" > "$tmp/hash"
mv -f "$exe" "$bin"
mv -f "$tmp/hash" "$marker"
echo "Installed $bin ($version)"
case ":$PATH:" in *":$dir:"*) ;; *) echo "Add $dir to PATH to run swarmport.";; esac
