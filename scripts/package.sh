#!/bin/sh
# Build a reproducible source + binaries tarball for a GitHub release.
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\([^"]*\)".*/\1/p' extension.toml | head -1)
[ -n "$version" ] || { echo 'missing version in extension.toml' >&2; exit 1; }
[ -f grammars/blood/src/parser.c ] || { echo 'Run ./install.sh first to fetch the grammar.' >&2; exit 1; }
target=${CARGO_TARGET_DIR:-completion/target}
cargo build --locked --release --manifest-path completion/Cargo.toml --target-dir "$target"
cargo build --locked --release --target wasm32-wasip2
stage=$(mktemp -d "${TMPDIR:-/tmp}/blood-zed-package.XXXXXX")
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/blood-zed/bin" "$stage/blood-zed/target/wasm32-wasip2/release"
git ls-files -z | tar --null -T - -cf - | (cd "$stage/blood-zed" && tar -xf -)
cp target/wasm32-wasip2/release/blood_tools.wasm "$stage/blood-zed/target/wasm32-wasip2/release/"
cp "$target/release/blood-completion" "$stage/blood-zed/bin/blood-completion"
cat > "$stage/blood-zed/RELEASE.txt" <<EOF
Blood Tools $version ($(uname -sm))
- bin/blood-completion: prebuilt native server
- target/wasm32-wasip2/release/blood_tools.wasm: prebuilt Zed extension
- source files and install.sh are included
Install: ./install.sh then zed: install dev extension on this directory.
EOF
mkdir -p dist
archive="dist/blood-zed-$version-$(uname -sm | tr ' A-Z' '-a-z').tar.gz"
tar -C "$stage" -czf "$archive" blood-zed
printf 'Created %s\n' "$archive"
