import importlib.util
import pathlib
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("bump_version", ROOT / "scripts/bump_version.py")
bump_version = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bump_version)

MANIFEST = '[package]\nname = "billcraft"\nversion = "{}"\n\n[dependencies]\nother = {{ version = "2.25.0" }}\n'
LOCK = (
    '[[package]]\nname = "another"\nversion = "2.25.0"\n\n'
    '[[package]]\nname = "billcraft"\nversion = "{}"\ndependencies = [\n "another",\n]\n'
)


class BumpVersionTest(unittest.TestCase):
    def bump(self, tag, current):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            (root / "Cargo.toml").write_text(MANIFEST.format(current))
            (root / "Cargo.lock").write_text(LOCK.format(current))
            result = bump_version.bump(tag, root)
            expected = result or current
            self.assertEqual((root / "Cargo.toml").read_text(), MANIFEST.format(expected))
            self.assertEqual((root / "Cargo.lock").read_text(), LOCK.format(expected))
            return result

    def test_release_moves_to_the_next_minor_version(self):
        self.assertEqual(self.bump("v2.25.0", "2.25.0"), "2.26.0")
        self.assertEqual(self.bump("v2.9.0", "2.9.0"), "2.10.0")

    def test_patch_release_moves_to_the_next_minor_version(self):
        self.assertEqual(self.bump("v2.25.3", "2.25.0"), "2.26.0")

    def test_never_lowers_or_repeats_a_version(self):
        self.assertIsNone(self.bump("v2.25.0", "2.26.0"))
        self.assertIsNone(self.bump("v2.25.1", "2.26.0"))
        self.assertIsNone(self.bump("v2.9.1", "2.11.0"))
        self.assertIsNone(self.bump("v2.25.0", "3.0.0"))

    def test_prerelease_is_skipped(self):
        self.assertIsNone(self.bump("v2.25.0-rc.1", "2.25.0"))

    def test_invalid_tag_is_rejected(self):
        for tag in ("v2.25", "latest", "v2.25.0.1"):
            with self.assertRaises(ValueError):
                self.bump(tag, "2.25.0")

    def test_repository_files_are_supported(self):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            for name in ("Cargo.toml", "Cargo.lock"):
                (root / name).write_bytes((ROOT / name).read_bytes())
            self.assertEqual(bump_version.bump("v9998.0.0", root), "9998.1.0")


if __name__ == "__main__":
    unittest.main()
