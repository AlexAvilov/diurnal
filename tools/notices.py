"""Generate Diurnal's offline notices from Cargo.lock and the four release trees."""
import hashlib
import json
from pathlib import Path
import re
import subprocess

TARGETS = [f"{arch}-{os}" for arch in ("x86_64", "aarch64")
           for os in ("apple-darwin", "unknown-linux-gnu")]

# These packages omit the workspace license from the published .crate.
# The MIT copies are from the repository root at the crate's exact revision.
EXTRA = {
    "base64-simd": ("simd", "LICENSE", "d74c030d9dc4f3cae02146d1f497ff62726ef09a"),
    "vsimd": ("simd", "LICENSE", "d74c030d9dc4f3cae02146d1f497ff62726ef09a"),
    "icy_sixel": ("icy_sixel", "LICENSE-MIT", "7baecc1bbb18ddf0ff0de83d296b4509a1b64b0f"),
    "quantette": ("quantette", "LICENSE-MIT", "066855ad3efb4143c3b901c812f80b9b17f8f303"),
}
NOTICE = re.compile(r"licen[cs]e|copyright|copying|unlicense|notice|patents|authors|attribution|third.party", re.I)


def cargo(*args):
    return subprocess.check_output(["cargo", *args, "--locked"], text=True)


def packages():
    metadata = json.loads(cargo("metadata", "--format-version", "1"))
    by_name = {f"{p['name']} v{p['version']}": p for p in metadata["packages"]}
    names = set()
    for target in TARGETS:
        tree = cargo("tree", "--target", target, "-e", "normal,build", "--prefix", "none",
                     "--format", "{p}", "--no-dedupe")
        names.update(line.split(" (")[0] for line in tree.splitlines()[1:])
    return [by_name[name] for name in sorted(names)]


def notices(pkg, root, mpl):
    name = pkg["name"]
    if name in EXTRA:
        stem, filename, revision = EXTRA[name]
        if json.loads((root / ".cargo_vcs_info.json").read_bytes())["git"]["sha1"] != revision:
            raise ValueError(f"Review the workspace license for {name}")
        yield f"{pkg['repository']}/blob/{revision}/{filename}", Path(f"tools/licenses/{stem}-MIT").read_text()
    if name == "selectors":
        # Its source headers refer to the standard MPL text, also shipped by cssparser.
        if "mozilla.org/MPL/2.0/" not in (root / "lib.rs").read_text():
            raise ValueError("Review the selectors license")
        yield "MPL 2.0", mpl
    for path in sorted(root.rglob("*")):
        if path.is_file() and NOTICE.match(path.name):
            if name == "self_cell" and path.name == "LICENSE-GPLv2":
                continue  # Use its Apache-2.0 option.
            yield path.relative_to(root).as_posix(), path.read_text(encoding="utf-8")
    if name == "ring":
        # Some bundled code has its own ISC copyright lines in source headers.
        lines = set()
        for sub in ("crypto", "src", "include"):
            for path in (root / sub).rglob("*"):
                if path.is_file() and path.suffix in (".c", ".h", ".rs", ".S", ".pl"):
                    for line in path.read_bytes()[:4096].decode(errors="replace").splitlines():
                        match = re.match(r"^[/*# ]*(Copyright (?:[(]c[)] )?\d.*)", line)
                        if match:
                            lines.add(match[1].rstrip(" */"))
        yield "Source copyright notices", "\n".join(sorted(lines))


def main():
    deps = packages()
    lock = Path("Cargo.lock").read_text()
    cssparser = next(p for p in deps if p["name"] == "cssparser")
    mpl = Path(cssparser["manifest_path"]).with_name("LICENSE").read_text()
    texts = {}
    print("""Diurnal third-party notices
===========================

These notices cover the locked macOS and Linux dependency trees, including
build tools. The components in a particular binary vary by platform.
Each entry identifies the upstream terms, source archive, SHA-256 digest
and numbered texts below. Identical texts are printed once.

Source for MPL 2.0 components
----------------------------
The MPL 2.0 components are unmodified. Their complete source, including
license notices, is available from the exact archive links in their entries.
You may obtain, modify and distribute that source under the MPL 2.0.
The license for Diurnal's own code does not change those rights.

The bundled SQLite amalgamation is in the libsqlite3-sys source archive.
See https://sqlite.org/copyright.html for the public domain dedication.
The Rust standard library is copyright its contributors and provided under
Apache-2.0 OR MIT. The distribution uses the Apache-2.0 option. The toolchain
includes its detailed notices in share/doc/rust/COPYRIGHT-library.html.
See https://github.com/rust-lang/rust/tree/1.100.1/library for source.

Packages
--------""")
    for pkg in deps:
        name, version, source = (pkg[k] for k in ("name", "version", "source"))
        root = Path(pkg["manifest_path"]).parent
        archive = f"{name}-{version}.crate"
        cache = root.parents[2] / "cache" / root.parent.name
        digest = hashlib.sha256((cache / archive).read_bytes()).hexdigest()
        if f'name = "{name}"\nversion = "{version}"\nsource = "{source}"\nchecksum = "{digest}"' not in lock:
            raise ValueError(f"Unexpected archive for {name}")
        files = list(notices(pkg, root, mpl))
        if not files or not pkg["license"]:
            raise ValueError(f"Missing notices for {name}")
        print(f"\n{name} {version}    {pkg['license']}")
        print(f"https://static.crates.io/crates/{name}/{archive}")
        print(f"SHA-256 {digest}")
        for filename, text in files:
            text = "\n".join(line.rstrip() for line in text.splitlines()).strip()
            if not text:
                raise ValueError(f"Empty notice for {name} in {filename}")
            number = texts.setdefault(text, len(texts) + 1)
            print(f"  [{number}] {filename}")
    print("\nLicense texts and attributions\n------------------------------")
    for text, number in texts.items():
        print(f"\n[{number}]\n{text}")


if __name__ == "__main__":
    main()
