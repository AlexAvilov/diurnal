#!/bin/sh
# Install the current release, or use --local from a source checkout.
set -eu

fail() {
    printf 'Diurnal: %s\n' "$*" >&2
    exit 1
}

download() {
    # The release workflow pins this path to the tag that built the installer.
    release=latest/download
    base="https://github.com/AlexAvilov/diurnal/releases/$release"
    curl -fsSL --proto '=https' --proto-redir '=https' --retry 2 --connect-timeout 15 \
        -o "$2" "$base/$1" || fail "Cannot download $1. Check your connection and the release page."
}

fetch_binary() {
    case "$(uname -s)" in
        Darwin) os=macos ;;
        Linux) os=linux ;;
        *) fail "Diurnal supports macOS and Linux." ;;
    esac
    case "$(uname -m)" in
        arm64|aarch64) arch=arm64 ;;
        x86_64|amd64) arch=x86_64 ;;
        *) fail "No prebuilt binary for $(uname -m). See the source installation guide." ;;
    esac

    asset=diurnal-$os-$arch
    printf 'Downloading Diurnal for %s/%s…\n' "$os" "$arch"
    download SHA256SUMS "$tmp/SHA256SUMS"
    expected=$(awk -v name="$asset" '$2 == name {print $1}' "$tmp/SHA256SUMS")
    [ -n "$expected" ] || fail "Missing checksum for $asset."
    download "$asset" "$tmp/diurnal"
    digest=$(checksum "$tmp/diurnal")
    [ "$digest" = "$expected" ] || fail "Checksum mismatch. Discarding the download."
}

checksum() {
    if command -v sha256sum >/dev/null 2>&1; then
        sum=$(sha256sum < "$1")
    elif command -v shasum >/dev/null 2>&1; then
        sum=$(shasum -a 256 < "$1")
    else
        fail "Install sha256sum or shasum to verify the download."
    fi
    printf '%s\n' "${sum%% *}"
}

install_diurnal() {
    [ "$#" -le 1 ] || fail "Usage: install.sh [--local]"
    case "${1:-}" in
        ''|--local) ;;
        --help|-h)
            printf 'Usage: install.sh [--local]\n'
            printf 'Use --local to install from this checkout instead of GitHub.\n'
            printf 'Set DIURNAL_INSTALL_DIR to change the default ~/.local/bin.\n'
            return ;;
        *) fail "Usage: install.sh [--local]" ;;
    esac

    bin=${DIURNAL_INSTALL_DIR:-"$HOME/.local/bin"}
    case "$bin" in
        /*) ;;
        *) fail "DIURNAL_INSTALL_DIR must be an absolute path." ;;
    esac
    dest=$bin/diurnal
    if [ -L "$dest" ]; then
        fail "Refusing to replace the symlink at $dest. Choose another DIURNAL_INSTALL_DIR."
    fi
    if [ -e "$dest" ]; then
        [ -f "$dest" ] && [ -x "$dest" ] || fail "Refusing to replace $dest."
    fi

    (umask go-w && mkdir -p "$bin")
    receipt=$bin/.diurnal-release
    if [ -L "$receipt" ] || [ -e "$receipt" ]; then
        if [ -L "$receipt" ] || [ ! -f "$receipt" ] ||
            ! grep -Eq '^diurnal [0-9]+\.[0-9]+\.[0-9]+ [0-9a-f]{64}$' "$receipt"; then
            fail "Refusing to replace $receipt. Inspect it and move it aside before reinstalling."
        fi
    fi
    # Stage on the destination filesystem so upgrades use one atomic rename.
    tmp=$(mktemp -d "$bin/.diurnal.XXXXXXXX")
    trap 'rm -f "$tmp/diurnal" "$tmp/SHA256SUMS" "$tmp/receipt"; rmdir "$tmp"' EXIT
    trap 'exit 1' HUP INT TERM
    if [ "${1:-}" = --local ]; then
        root=$(CDPATH='' cd "$(dirname "$0")" && pwd)
        "$root/run.sh" --version >/dev/null
        cp "${CARGO_TARGET_DIR:-$root/target}/release/diurnal" "$tmp/diurnal"
    else
        fetch_binary
    fi
    chmod 755 "$tmp/diurnal"
    version=$("$tmp/diurnal" --version) || fail "This build cannot run on your system."
    if [ "${1:-}" != --local ]; then
        uid=$(id -u)
        if [ "$uid" = 0 ]; then
            printf 'Built-in updates are unavailable for root. Install as your regular user to enable them.\n'
        elif [ -z "$(find "$bin/." -prune -user "$uid" ! -perm -020 ! -perm -002 -print)" ]; then
            printf 'Built-in updates are unavailable. Use a directory you own where only you have write access.\n'
        else
            # Keep the installed release valid if the final rename fails.
            if [ -f "$receipt" ] && [ -f "$dest" ]; then
                previous=$(checksum "$dest")
                if [ "$previous" != "$expected" ]; then
                    awk -v hash="$previous" '$3 == hash { print; exit }' "$receipt" > "$tmp/receipt"
                fi
            fi
            printf '%s %s\n' "$version" "$expected" >> "$tmp/receipt"
            chmod 600 "$tmp/receipt"
        fi
    fi
    if [ -f "$tmp/receipt" ]; then
        mv -f "$tmp/receipt" "$receipt"
    else
        # A local or shared install must never inherit self-update permission.
        rm -f "$receipt"
    fi
    mv -f "$tmp/diurnal" "$dest"
    printf 'Installed %s at %s\n' "$version" "$dest"
    if [ -f "$receipt" ]; then
        printf 'Automatic updates are on by default. Set auto_update = false in config.toml to disable them.\n'
    fi
    if [ "$(command -v diurnal || true)" = "$dest" ]; then
        printf 'Run diurnal to start reading.\n'
    elif [ "$bin" = "${HOME:-}/.local/bin" ]; then
        printf 'Run ~/.local/bin/diurnal to start reading.\n'
        # Show a command the user's shell can expand later.
        # shellcheck disable=SC2016
        case "${SHELL:-}" in
            */fish) printf 'To use diurnal by name, run\n  fish_add_path ~/.local/bin\n' ;;
            *) printf 'To use diurnal by name, run\n  export PATH="$HOME/.local/bin:$PATH"\n' ;;
        esac
    else
        printf 'Run "%s" to start reading.\n' "$dest"
        printf 'To use the short command, put %s first on your PATH.\n' "$bin"
    fi
}

install_diurnal "$@"
