#!/usr/bin/env python3
"""Set the next minor version in Cargo.toml and Cargo.lock after a release.

Usage: bump_version.py TAG

Prints the new version, or nothing if the tag is a prerelease or the source version
is already high enough.
"""

import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
TAG = re.compile(r"v?(\d+)\.(\d+)\.(\d+)(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?")
# The package's own version entry in each file, not those of its dependencies.
ENTRIES = {
    "Cargo.toml": re.compile(r'(\[package\]\nname = "billcraft"\nversion = ")([^"]+)(")'),
    "Cargo.lock": re.compile(r'(\[\[package\]\]\nname = "billcraft"\nversion = ")([^"]+)(")'),
}


def parse(version):
    match = TAG.fullmatch(version)
    if not match:
        raise ValueError(f"Not a release version: {version!r}")
    return tuple(int(part) for part in match.group(1, 2, 3)), bool(match.group(4))


def bump(tag, root=ROOT):
    (major, minor, _), prerelease = parse(tag)
    if prerelease:
        return None
    contents = {name: (root / name).read_text(encoding="utf-8") for name in ENTRIES}
    match = ENTRIES["Cargo.toml"].search(contents["Cargo.toml"])
    if not match:
        raise ValueError("No billcraft version in Cargo.toml")
    if parse(match.group(2))[0] >= (major, minor + 1, 0):
        return None
    version = f"{major}.{minor + 1}.0"
    updated = {}
    for name, entry in ENTRIES.items():
        updated[name], count = entry.subn(rf"\g<1>{version}\g<3>", contents[name])
        if count != 1:
            raise ValueError(f"Expected one billcraft version in {name}, found {count}")
    for name, text in updated.items():
        (root / name).write_text(text, encoding="utf-8")
    return version


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    new_version = bump(sys.argv[1])
    if new_version:
        print(new_version)
