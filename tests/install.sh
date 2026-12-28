#!/bin/sh
# Exercise the real native binary with a local stand-in for GitHub Releases.
set -eu
asset=${1:?Pass the native release asset path}
name=$(basename "$asset")
sandbox=$(mktemp -d)
trap 'rm -rf "$sandbox"' EXIT
export HOME="$sandbox/home with spaces"
export PATH="$sandbox/bin:$PATH"
export FIXTURES="$sandbox/release"
unset DIURNAL_INSTALL_DIR
mkdir -p "$FIXTURES" "$sandbox/bin"
cp "$asset" "$FIXTURES/$name"
(cd "$FIXTURES" && shasum -a 256 "$name" > SHA256SUMS)
cat > "$sandbox/bin/curl" <<'EOF'
#!/bin/sh
set -eu
while [ "$1" != -o ]; do shift; done
case "$3" in
    https://github.com/AlexAvilov/diurnal/releases/download/v0.1.0/*)
        cp "$FIXTURES/${3##*/}" "$2" ;;
    *) exit 1 ;;
esac
EOF
chmod +x "$sandbox/bin/curl"
sed 's|release=latest/download|release=download/v0.1.0|' install.sh > "$sandbox/install.sh"

dest="$HOME/.local/bin/diurnal"
receipt="$HOME/.local/bin/.diurnal-release"
sh < "$sandbox/install.sh"
cmp "$asset" "$dest"
test -x "$dest"
if [ "$(id -u)" != 0 ]; then
    test "$(cat "$receipt")" = "$("$dest" --version) $(awk '{print $1}' "$FIXTURES/SHA256SUMS")"
fi
{ cat LICENSE; printf '\n'; cat THIRD-PARTY-NOTICES.txt; } > "$sandbox/expected"
"$dest" --licenses > "$sandbox/notices"
cmp "$sandbox/expected" "$sandbox/notices"
test ! -e "$HOME/.config/diurnal"
test ! -e "$HOME/.local/share/diurnal"

# A second run upgrades an existing copy.
printf 'old version' > "$dest"
sh "$sandbox/install.sh"
cmp "$asset" "$dest"
DIURNAL_INSTALL_DIR="$HOME/bin" sh "$sandbox/install.sh" > "$sandbox/log"
if [ "$(id -u)" = 0 ]; then
    grep -q 'unavailable for root' "$sandbox/log"
    test ! -e "$receipt"
else
    grep -q 'Automatic updates are on by default' "$sandbox/log"
    cmp "$receipt" "$HOME/bin/.diurnal-release"
fi
cmp "$asset" "$HOME/bin/diurnal"

# Keep the user's directory permissions intact and explain refused updates.
mkdir "$HOME/shared"
chmod 775 "$HOME/shared"
DIURNAL_INSTALL_DIR="$HOME/shared" sh "$sandbox/install.sh" > "$sandbox/log"
grep -q 'Built-in updates are unavailable' "$sandbox/log"
test ! -e "$HOME/shared/.diurnal-release"
test -n "$(find "$HOME/shared" -prune -perm -020 -print)"
if "$HOME/shared/diurnal" update > "$sandbox/log" 2>&1; then exit 1; fi
grep -Eq 'write access|unavailable for root' "$sandbox/log"

# Installing a local build in the same location must stop self-updates,
# even if it happens to be byte-for-byte identical to the release.
mkdir -p "$sandbox/target/release"
cp "$asset" "$sandbox/target/release/diurnal"
cat > "$sandbox/run.sh" <<'EOF'
#!/bin/sh
exec "$CARGO_TARGET_DIR/release/diurnal" "$@"
EOF
chmod +x "$sandbox/run.sh"
DIURNAL_INSTALL_DIR="$HOME/bin" CARGO_TARGET_DIR="$sandbox/target" sh "$sandbox/install.sh" --local
test ! -e "$HOME/bin/.diurnal-release"
if "$HOME/bin/diurnal" update > "$sandbox/log" 2>&1; then exit 1; fi
grep -q 'package manager' "$sandbox/log"
if "$dest" update --refresh-only > "$sandbox/log" 2>&1; then exit 1; fi
grep -q 'on its own' "$sandbox/log"
test ! -e "$HOME/.local/share/diurnal"
ln -s "$receipt" "$HOME/bin/.diurnal-release"
if DIURNAL_INSTALL_DIR="$HOME/bin" sh "$sandbox/install.sh" > "$sandbox/log" 2>&1; then exit 1; fi
grep -q 'Refusing to replace' "$sandbox/log"
test -L "$HOME/bin/.diurnal-release"

# Neither a bad checksum nor an interrupted download may replace a working copy.
printf 'corrupt' >> "$FIXTURES/$name"
if sh "$sandbox/install.sh" > "$sandbox/log" 2>&1; then exit 1; fi
grep -q 'Checksum mismatch' "$sandbox/log"
cmp "$asset" "$dest"
rm "$FIXTURES/$name"
if sh "$sandbox/install.sh" > "$sandbox/log" 2>&1; then exit 1; fi
grep -q 'Cannot download' "$sandbox/log"
cmp "$asset" "$dest"
test -z "$(find "$HOME" -name '.diurnal.*' -print)"
rm "$dest"
ln -s "$HOME/bin/diurnal" "$dest"
if sh "$sandbox/install.sh" > "$sandbox/log" 2>&1; then exit 1; fi
grep -q 'Refusing to replace' "$sandbox/log"
test -L "$dest"
cmp "$asset" "$dest"
rm "$dest"
printf 'personal notes' > "$dest"
if sh "$sandbox/install.sh" > "$sandbox/log" 2>&1; then exit 1; fi
grep -q 'Refusing to replace' "$sandbox/log"
test "$(cat "$dest")" = 'personal notes'
