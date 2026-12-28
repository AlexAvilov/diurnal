# Install Diurnal

## From a release

To install the [latest release](https://github.com/AlexAvilov/diurnal/releases/latest) on macOS or Linux, run

```sh
curl -fsSL --proto '=https' --proto-redir '=https' https://github.com/AlexAvilov/diurnal/releases/latest/download/install.sh | sh
```

The installer selects the binary for your system, checks its SHA-256 checksum and runs `diurnal --version` before replacing an existing copy. It needs no administrator access and leaves your shell settings alone.

Prebuilt binaries support x86-64 and ARM64, including Apple silicon. The Linux builds need glibc 2.34 or later. On older glibc or musl systems, try [building from source](#from-a-checkout).

To inspect the script first, download [`install.sh`](https://github.com/AlexAvilov/diurnal/releases/latest/download/install.sh) from the release page. Read it, then run `sh install.sh`. To choose a different directory, run `DIURNAL_INSTALL_DIR="$HOME/bin" sh install.sh`.

## Start reading

Run `diurnal`. If your shell can’t find it, run `~/.local/bin/diurnal`. To use the short command in future terminals, add the following line to `~/.zshrc` for zsh or `~/.bashrc` for Bash.

```sh
export PATH="$HOME/.local/bin:$PATH"
```

In Fish, run `fish_add_path ~/.local/bin` once.

While reading a story, press **b** to open its link with `open` on macOS or `xdg-open` on Linux. For image support, see [terminal settings](settings.md#images-and-layout).

Run `diurnal --licenses` to read the MIT license, dependency notices and source links offline.

## From a checkout

For a fresh build, install [stable Rust and Cargo](https://rustup.rs/), Git and a C compiler. SQLite is bundled. To try Diurnal from source, run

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

## Update or remove

**Upgrading from v0.2.0 or earlier?** Run the [release installer](#from-a-release) once more to get built-in updates. Use the same `DIURNAL_INSTALL_DIR` if you chose a custom directory. Older versions don’t recognize the new setting, so upgrade before editing your configuration.

The release installer puts a small receipt named `.diurnal-release` beside the executable. While you read, Diurnal checks GitHub for a newer stable release once a day. It checks the download’s size and SHA-256 digest against GitHub’s release metadata and runs the new binary with `--version` before replacing the old one. Your open readers keep running until you quit.

To check and install now, press **F5** in Feeds or Headlines, or run `diurnal update` in a shell. Wait for the update to finish, then reopen Diurnal. Check the installed version with `diurnal --version`.

For manual updates only, set `auto_update = false` in [config.toml](settings.md) and restart. If you’re offline or quit before an update finishes, the next automatic attempt is due in 24 hours. Run `diurnal update` to retry immediately and see any errors.

Built-in updates require a matching receipt and a directory you own with group and other write permissions turned off. Run Diurnal as your regular user. If you need a shared directory, rerun the installer to update manually. For an Arch package, use your AUR helper. For a standalone binary, download the new binary. For a local build, update the checkout and repeat `./install.sh --local`.

To uninstall a default release installation, run `rm -f ~/.local/bin/diurnal ~/.local/bin/.diurnal-release`. Your [settings and library](settings.md#local-files) stay in place.

[Reader guide](guide.md) · [Back to Diurnal](../README.md)
