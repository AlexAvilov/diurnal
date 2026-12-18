# Install Diurnal

## From a checkout

For a fresh build, install [stable Rust and Cargo](https://rustup.rs/), Git and a C compiler. SQLite is bundled. To try Diurnal before the first release, run

```sh
git clone https://github.com/AlexAvilov/diurnal.git
cd diurnal
./run.sh
```

Press **q** to quit. To install the same build, run

```sh
./install.sh --local
```

If Cargo is unavailable, both scripts use an existing `target/release/diurnal` binary, which may predate your latest changes.

## From a release

The following command will work once the first [public release](https://github.com/AlexAvilov/diurnal/releases) includes the installer and binaries.

```sh
curl -fsSL --proto '=https' --proto-redir '=https' https://github.com/AlexAvilov/diurnal/releases/latest/download/install.sh | sh
```

It selects a macOS or Linux binary for x86-64 or ARM64, including Apple silicon. The Linux builds need glibc 2.34 or later. On older glibc or musl systems, try [building from source](#from-a-checkout).

The installer verifies the binary against the release’s SHA-256 checksum and runs `diurnal --version` before replacing an existing copy. It needs no administrator access and leaves your shell settings alone.

To inspect the script first, download `install.sh` from the release page. Read it, then run `sh install.sh`. To choose a different directory, run `DIURNAL_INSTALL_DIR="$HOME/bin" sh install.sh`.

## Start reading

Run `diurnal`. If your shell can’t find it, run `~/.local/bin/diurnal`. To use the short command in future terminals, add the following line to `~/.zshrc` for zsh or `~/.bashrc` for Bash.

```sh
export PATH="$HOME/.local/bin:$PATH"
```

In Fish, run `fish_add_path ~/.local/bin` once.

While reading a story, press **b** to open its link with `open` on macOS or `xdg-open` on Linux. For image support, see [terminal settings](settings.md#images-and-layout).

Run `diurnal --licenses` to read the MIT license, dependency notices and source links offline.

## Update or remove

Repeat the installation command to update. Check the installed version with `diurnal --version`.

To uninstall a default installation, run `rm ~/.local/bin/diurnal`. Your [settings and library](settings.md#local-files) stay in place.

[Reader guide](guide.md) · [Back to Diurnal](../README.md)
