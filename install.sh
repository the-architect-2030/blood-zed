#!/bin/sh
# Prepare the native completion server before installing this folder in Zed.
set -eu
cd "$(dirname "$0")"

fail() {
    printf 'blood-zed: %s\n' "$*" >&2
    exit 1
}

for tool in cargo rustc git; do
    command -v "$tool" >/dev/null || fail "Install $tool first (see README.md)."
done

if [ ! -d "$(rustc --print target-libdir --target wasm32-wasip2)" ]; then
    command -v rustup >/dev/null || fail "Install the wasm32-wasip2 Rust target for Zed."
    rustup target add wasm32-wasip2
fi

# Reuse Zed's checkout location and read the exact same pin from the manifest.
grammar=grammars/blood
setting() {
    sed -n '/^\[grammars\.blood\]$/,/^$/p' extension.toml |
        sed -n "s/^$1 = \"\\([^\"]*\\)\"$/\\1/p"
}
repo=$(setting repository)
rev=$(setting rev)
[ -n "$repo" ] && [ "${#rev}" -eq 40 ] || fail "Invalid grammar pin in extension.toml."
if [ ! -e "$grammar" ]; then
    git init -q "$grammar"
    git -C "$grammar" remote add origin "$repo"
fi
[ -d "$grammar/.git" ] && [ "$(git -C "$grammar" remote get-url origin)" = "$repo" ] ||
    fail "Expected a checkout of $repo at $grammar. Move the existing folder aside first."
[ -z "$(git -C "$grammar" status --porcelain)" ] ||
    fail "$grammar has local changes. Save them before reinstalling."
if ! git -C "$grammar" cat-file -e "$rev^{commit}" 2>/dev/null; then
    git -C "$grammar" fetch --depth 1 origin "$rev"
fi
git -C "$grammar" checkout --quiet --detach "$rev"

target=${CARGO_TARGET_DIR:-completion/target}
cargo build --locked --release --manifest-path completion/Cargo.toml --target-dir "$target"
bin="$HOME/.local/bin"
mkdir -p "$bin"
# Replace an earlier binary or development symlink without writing through it.
tmp=$(mktemp "$bin/.blood-completion.XXXXXX")
trap 'rm -f "$tmp"' EXIT
install -m 755 "$target/release/blood-completion" "$tmp"
mv -f "$tmp" "$bin/blood-completion"
printf 'Installed %s/blood-completion\n' "$bin"

config="${XDG_CONFIG_HOME:-$HOME/.config}/zed"
if [ -e "$config/tasks.json" ] || [ -L "$config/tasks.json" ]; then
    if ! cmp -s tasks.json "$config/tasks.json"; then
        printf 'Kept %s/tasks.json. Merge tasks.json manually for Blood tasks.\n' "$config"
    fi
else
    mkdir -p "$config"
    cp tasks.json "$config/tasks.json"
    printf 'Installed Blood tasks in %s/tasks.json\n' "$config"
fi

if ! command -v blood >/dev/null; then
    printf 'Add the Blood CLI to PATH for diagnostics, navigation and tasks.\n' >&2
fi
printf 'In Zed, uninstall the old Blood syntax extension if present.\n'
printf 'Run "zed: install dev extension" and select %s\n' "$PWD"
