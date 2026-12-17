#!/bin/sh
set -eu
root=$(CDPATH='' cd "$(dirname "$0")" && pwd)
if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
binary="${CARGO_TARGET_DIR:-$root/target}/release/diurnal"
if command -v cargo >/dev/null 2>&1; then
    cargo build --manifest-path "$root/Cargo.toml" --release --locked
elif [ ! -x "$binary" ]; then
    echo "Diurnal needs Cargo to build. Install Rust or supply a release binary." >&2
    exit 1
fi
exec "$binary" "$@"
