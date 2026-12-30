#!/usr/bin/env python3
"""Build the exporter and OCR packages that are part of the BillCraft binary.

The modules depend on the compiler version and the machine that runs it, so this needs x86-64
Linux and the Rust release pinned in ``exporters/rust-toolchain.toml``. PLUGINS.md describes
how to build them in a container on other systems.

Usage:
    build_exporters.py                    write the packages to the bundled/ folders
    build_exporters.py --check            fail if the packages there do not match the source
    build_exporters.py --check --base REF also fail if a package differs from REF without a
                                          newer version
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path
from typing import NamedTuple
from zipfile import ZipFile, ZipInfo

ROOT = Path(__file__).resolve().parents[1]
TOOLCHAIN = ROOT / "exporters"  # rust-toolchain.toml applies to all packages
HOST = "x86_64-unknown-linux-gnu"
TARGET = "wasm32-unknown-unknown"


class Kind(NamedTuple):
    """Packages with a common source crate."""

    source: str
    bundled: str
    variable: str  # tells the crate which package to build
    module: str


KINDS = [
    Kind("exporters", "src/export/bundled", "BILLCRAFT_EXPORTER", "billcraft_exporter_guest"),
    Kind("ocr-plugins", "src/payment/bundled", "BILLCRAFT_OCR_PLUGIN", "billcraft_ocr_guest"),
]


def parse_version(version: str) -> tuple[int, ...]:
    match = re.fullmatch(r"(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)", version, re.ASCII)
    if not match:
        raise ValueError(f"Package version {version!r} must look like 1.2.3")
    return tuple(int(part) for part in match.groups())


def package(manifest: dict, module: bytes) -> bytes:
    """Return a ZIP whose bytes depend only on the manifest and module."""
    parse_version(manifest["version"])
    manifest = {**manifest, "wasm": {"sha256": hashlib.sha256(module).hexdigest()}}
    data = json.dumps(manifest, ensure_ascii=False, indent=2).encode() + b"\n"
    output = io.BytesIO()
    with ZipFile(output, "w") as archive:
        for name, contents in [("manifest.json", data), ("plugin.wasm", module)]:
            entry = ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            archive.writestr(entry, contents)
    return output.getvalue()


def package_version(archive: bytes) -> str:
    with ZipFile(io.BytesIO(archive)) as contents:
        return json.loads(contents.read("manifest.json"))["version"]


def check_version(name: str, previous: bytes | None, current: bytes) -> None:
    if previous is None or previous == current:
        return
    old, new = package_version(previous), package_version(current)
    if parse_version(new) <= parse_version(old):
        raise ValueError(
            f"{name} changed since version {old}. Raise the version in its manifest."
        )


def check_toolchain() -> str:
    pinned = tomllib.loads((TOOLCHAIN / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
    output = subprocess.run(
        ["rustc", "-vV"], cwd=TOOLCHAIN, check=True, capture_output=True, text=True
    ).stdout
    details = dict(line.split(": ", 1) for line in output.splitlines() if ": " in line)
    found = (details["release"], details["host"])
    if found != (pinned, HOST):
        raise ValueError(
            f"Building the packages needs Rust {pinned} on {HOST}, found {' on '.join(found)}"
        )
    return pinned


def build_module(kind: Kind, toolchain: str, target: Path, name: str) -> bytes:
    # Keep machine-specific paths out of the modules.
    cargo_home = Path(os.environ.get("CARGO_HOME") or Path.home() / ".cargo").resolve()
    flags = [f"--remap-path-prefix={ROOT}=/src", f"--remap-path-prefix={cargo_home}=/cargo"]
    subprocess.run(
        ["cargo", "build", "--locked", "--release", "--target", TARGET],
        cwd=ROOT / kind.source,
        env={
            **os.environ,
            kind.variable: name,
            "RUSTUP_TOOLCHAIN": toolchain,
            "CARGO_TARGET_DIR": str(target),
            "CARGO_ENCODED_RUSTFLAGS": "\x1f".join(flags),
        },
        check=True,
    )
    return (target / TARGET / "release" / f"{kind.module}.wasm").read_bytes()


def build(kind: Kind) -> dict[str, bytes]:
    toolchain = check_toolchain()
    packages = {}
    with tempfile.TemporaryDirectory(prefix="billcraft-exporters-") as target:
        for path in sorted((ROOT / kind.source / "manifests").glob("*.json")):
            manifest = json.loads(path.read_text())
            if manifest["id"] != path.stem:
                raise ValueError(f"{path.name} does not match its package ID")
            module = build_module(kind, toolchain, Path(target), path.stem.removeprefix("billcraft-"))
            packages[f"{path.stem}.zip"] = package(manifest, module)
    return packages


def compare(packages: dict[str, bytes], directory: Path) -> None:
    bundled = {path.name: path.read_bytes() for path in directory.glob("*.zip")}
    stale = sorted(
        name for name in packages.keys() | bundled.keys() if packages.get(name) != bundled.get(name)
    )
    if stale:
        raise ValueError(
            f"{', '.join(stale)} in {directory} do not match their source. "
            "Run scripts/build_exporters.py and commit the result."
        )


def read_at(ref: str, path: str) -> bytes | None:
    """Read a bundled package from a commit, or None if that commit does not have it."""
    listed = subprocess.run(
        ["git", "ls-tree", "--name-only", ref, "--", path],
        cwd=ROOT,
        check=True,
        capture_output=True,
    ).stdout
    if not listed:
        return None
    return subprocess.run(
        ["git", "show", f"{ref}:{path}"], cwd=ROOT, check=True, capture_output=True
    ).stdout


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--check", action="store_true", help="compare without writing")
    parser.add_argument("--base", metavar="REF", help="commit that the versions are compared with")
    args = parser.parse_args(argv)
    try:
        for kind in KINDS:
            packages = build(kind)
            if args.check:
                compare(packages, ROOT / kind.bundled)
            else:
                for name, data in packages.items():
                    (ROOT / kind.bundled / name).write_bytes(data)
            if args.base:
                for name, data in packages.items():
                    check_version(name, read_at(args.base, f"{kind.bundled}/{name}"), data)
    except ValueError as error:
        print(error, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
