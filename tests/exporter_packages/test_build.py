"""Tests for the bundled exporter build. They do not compile anything."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

import build_exporters as build  # noqa: E402

MODULE = b"\0asm\x01\0\0\0"


def package(version: str, module: bytes = MODULE) -> bytes:
    return build.package({"id": "example", "version": version}, module)


class BuildTests(unittest.TestCase):
    def test_a_changed_package_needs_a_newer_version(self):
        old = package("1.9.0")
        build.check_version("example.zip", None, old)
        build.check_version("example.zip", old, package("1.9.0"))
        build.check_version("example.zip", old, package("1.10.0", MODULE + b"new"))
        for version in ("1.9.0", "1.8.0"):
            with self.assertRaisesRegex(ValueError, "Raise the version"):
                build.check_version("example.zip", old, package(version, MODULE + b"new"))
        with self.assertRaisesRegex(ValueError, "must look like"):
            package("1.0")

    def test_changed_missing_and_leftover_packages_are_reported(self):
        with tempfile.TemporaryDirectory() as name:
            directory = Path(name)
            packages = {"example.zip": package("1.0.0")}
            with self.assertRaisesRegex(ValueError, "example.zip"):
                build.compare(packages, directory)
            (directory / "example.zip").write_bytes(packages["example.zip"])
            build.compare(packages, directory)
            (directory / "example.zip").write_bytes(package("1.0.1"))
            with self.assertRaisesRegex(ValueError, "example.zip"):
                build.compare(packages, directory)
            (directory / "example.zip").write_bytes(packages["example.zip"])
            (directory / "removed.zip").write_bytes(package("1.0.0"))
            with self.assertRaisesRegex(ValueError, "removed.zip"):
                build.compare(packages, directory)


if __name__ == "__main__":
    unittest.main()
