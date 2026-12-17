# Install Diurnal

## From a checkout

Before the first release, run `./run.sh` in the project directory to try Diurnal. To install it, run

```sh
./install.sh --local
```

Both commands build Diurnal with stable Rust, Cargo and a C compiler. SQLite is bundled. If Cargo is unavailable, they use an existing `target/release/diurnal` binary, which may predate your latest changes.

## From a release

The following command will work once the first [public release](https://github.com/AlexAvilov/diurnal/releases) includes the installer and binaries.

```sh
curl -fsSL --proto '=https' --proto-redir '=https' https://github.com/AlexAvilov/diurnal/releases/latest/download/install.sh | sh
```

It selects a macOS or Linux binary for Apple silicon, Intel or AMD x86-64, or 64-bit ARM. Linux binaries target glibc distributions. The installer verifies the binary against the release’s SHA-256 checksum and runs `diurnal --version` before replacing an existing copy. It needs no administrator access and leaves your shell settings alone.

To inspect the script first, download `install.sh` from the release page. Read it, then run `sh install.sh`. To choose a different directory, run `DIURNAL_INSTALL_DIR="$HOME/bin" sh install.sh`.

## Start reading

Run `diurnal`. If your shell can’t find it, run `~/.local/bin/diurnal`. To use the short command in future terminals, add the following line to `~/.zshrc` for zsh or `~/.bashrc` for Bash.

```sh
export PATH="$HOME/.local/bin:$PATH"
```

In Fish, run `fish_add_path ~/.local/bin` once.

The **b** shortcut uses `open` on macOS or `xdg-open` on Linux to open a browser. For image support, see [terminal settings](settings.md#images-and-layout).

## Update or remove

Repeat the installation command to update. Check the installed version with `diurnal --version`.

To uninstall a default installation, run `rm ~/.local/bin/diurnal`. Your [settings and library](settings.md#local-files) stay in place.

[Reader guide](guide.md) · [Back to Diurnal](../README.md)
