# Development

Use stable Rust, Cargo and a C compiler. SQLite is bundled. Run `./run.sh` to build the release binary and open Diurnal from the checkout.

## Checks

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --release -- -D warnings
cargo test --locked --release
cargo build --locked --release
python3 tests/two_windows.py target/release/diurnal
```

Rust tests use temporary databases and a loopback HTTP server. The Python test exercises two live readers, the Saved reminder, early keys and delayed graphics replies in pseudo-terminals. CI also runs `cargo audit` against the lockfile. The installer test uses a temporary home directory and a local substitute for the release download. It checks first install, upgrades, a custom directory, failed downloads, bad checksums and symlink handling.

To run it locally, copy the binary to an asset name that matches your machine. For example, on an Apple silicon Mac run

```sh
cp target/release/diurnal target/diurnal-macos-arm64
tests/install.sh target/diurnal-macos-arm64
```

## Release process

CI uses Rust 1.100.1. The [workflow](../.github/workflows/ci.yml) builds and tests macOS and Linux on x86-64 and ARM64. Each job tests the installer against its native binary.

Pushing a tag such as `v0.1.0` that matches the package version prepares a **draft** GitHub release. The draft contains four binaries, `SHA256SUMS` and a copy of `install.sh` pinned to that tag. For public repositories the workflow also generates [build attestations](https://github.com/actions/attest). Verify a downloaded file with `gh attestation verify FILE --repo AlexAvilov/diurnal`. Review the assets and notes before publishing. Verify the [release installer](install.md#from-a-release) while signed out before putting it in the README.

[Back to Diurnal](../README.md)
