#!/bin/sh
# Produce and smoke-test a local native archive. Never publish or sign it.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked -p devmesh
binary="${CARGO_TARGET_DIR:-target}/release/devmesh"
version=$("$binary" --version | awk '{print $2}')
host=$(rustc -vV | awk '/^host:/ {print $2}')
test -n "$version"
test -n "$host"
name="devmesh-$version-$host"
mkdir -p target/dist
stage=$(mktemp -d "$PWD"/target/dist/stage.XXXXXXXX)
trap 'rm -rf "$stage"' EXIT
mkdir "$stage/$name"
cp "$binary" README.md "$stage/$name/"
mkdir "$stage/$name/docs" "$stage/$name/examples"
cp docs/release.md "$stage/$name/docs/"
mkdir "$stage/$name/docs/benchmarks" "$stage/$name/docs/product" "$stage/$name/docs/architecture"
cp docs/benchmarks/README.md docs/benchmarks/m7-macos-arm64.json "$stage/$name/docs/benchmarks/"
cp docs/product/PRD.md "$stage/$name/docs/product/"
cp docs/architecture/TAD.md "$stage/$name/docs/architecture/"
cp -R docs/architecture/adr "$stage/$name/docs/architecture/"
cp examples/services.json "$stage/$name/examples/"
export COPYFILE_DISABLE=1
tar -czf "$stage/$name.tar.gz" -C "$stage" "$name"
mkdir "$stage/check"
tar -xzf "$stage/$name.tar.gz" -C "$stage/check"
"$stage/check/$name/devmesh" --version
"$stage/check/$name/devmesh" diagnostics --help >/dev/null
mv "$stage/$name.tar.gz" target/dist/
cd target/dist
shasum -a 256 "$name.tar.gz" > "$name.tar.gz.sha256"
shasum -a 256 -c "$name.tar.gz.sha256"
cd ../..
