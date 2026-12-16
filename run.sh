#!/bin/sh
set -eu
root=$(CDPATH= cd "$(dirname "$0")" && pwd)
if ! command -v cargo >/dev/null 2>&1 && [ -x "$HOME/.cargo/bin/cargo" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
cargo build --manifest-path "$root/Cargo.toml" --release --locked
exec "${CARGO_TARGET_DIR:-$root/target}/release/diurnal" "$@"
