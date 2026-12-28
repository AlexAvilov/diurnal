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

Rust tests use temporary databases and a loopback HTTP server. The Python test exercises two live readers, folder edits, the Saved reminder, GIF playback, early keys and delayed graphics replies in pseudo-terminals. CI also runs `cargo audit` against the lockfile. The installer test uses a temporary home directory and a local substitute for the release download. It checks first install, upgrades, a custom directory, failed downloads, bad checksums and symlink handling.

To run it locally, copy the binary to an asset name that matches your machine. For example, on an Apple silicon Mac run

```sh
cp target/release/diurnal target/diurnal-macos-arm64
tests/install.sh target/diurnal-macos-arm64
```

The updater tests use local release fixtures and temporary executables. They cover the daily interval, manual checks, concurrent updates, bad downloads and version mismatches. For an end-to-end release check, use a disposable install directory and run `./diurnal update` from that directory. Check the next launch with `./diurnal --version`. The update client relies on GitHub’s SHA-256 asset digest, stable `vMAJOR.MINOR.PATCH` tags and the four asset names in CI.

## Dependency notices

The binaries embed [LICENSE](../LICENSE) and [THIRD-PARTY-NOTICES.txt](../THIRD-PARTY-NOTICES.txt). After changing dependencies, run the following from the checkout with Python 3.9 or newer and the CI Rust toolchain.

```sh
python3 tools/notices.py > notices.tmp && mv notices.tmp THIRD-PARTY-NOTICES.txt
```

Review the changed licenses, copyright notices and source links before committing. The generator checks the locked crates for all four targets, including build dependencies. It uses [workspace license copies](../tools/licenses) for packages published without their license files and checks the upstream revision. CI compares the generated notices with the committed file. The installer test checks `diurnal --licenses` against both files.

## Release process

CI uses Rust 1.100.1. The [workflow](../.github/workflows/ci.yml) builds and tests macOS and Linux on x86-64 and ARM64. Each job tests the installer against its native binary.

Pushing a tag such as `v0.1.0` that matches the package version prepares a **draft** GitHub release. It includes four binaries, the MIT license, third-party notices, `SHA256SUMS` and a copy of `install.sh` pinned to that tag.

The release workflow generates [build attestations](https://github.com/actions/attest) for the public repository. Verify a downloaded file with `gh attestation verify FILE --repo AlexAvilov/diurnal`. Review the assets and notes before publishing. After publication, test the [release installer](install.md#from-a-release) from the README while signed out on macOS and Linux.

[Back to Diurnal](../README.md)
