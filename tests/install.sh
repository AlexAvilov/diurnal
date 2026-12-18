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
sh < "$sandbox/install.sh"
cmp "$asset" "$dest"
test -x "$dest"
{ cat LICENSE; printf '\n'; cat THIRD-PARTY-NOTICES.txt; } > "$sandbox/expected"
"$dest" --licenses > "$sandbox/notices"
cmp "$sandbox/expected" "$sandbox/notices"
test ! -e "$HOME/.config/diurnal"
test ! -e "$HOME/.local/share/diurnal"

# A second run upgrades an existing copy.
printf 'old version' > "$dest"
sh "$sandbox/install.sh"
cmp "$asset" "$dest"
DIURNAL_INSTALL_DIR="$HOME/bin" sh "$sandbox/install.sh"
cmp "$asset" "$HOME/bin/diurnal"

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
