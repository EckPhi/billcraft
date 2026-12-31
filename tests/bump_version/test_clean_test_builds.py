import json
import pathlib
import sys
import types
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from clean_test_builds import KEEP, clean, outdated  # noqa: E402
from start_release import ReleaseError  # noqa: E402

BUILDS = [f"v2.13.0-dev.{number}" for number in range(95, 95 + KEEP + 2)]
OTHERS = ["v2.12.0", "v2.13.0-rc.1", "v2.13.0", "v2.13.0-devel.1", "nightly-dev.1"]


class FakeGitHub:
    def __init__(self, tags, stable=(), missing=(), error="HTTP 404"):
        self.all, self.stable, self.missing, self.error = tags, stable, missing, error
        self.deleted = []

    def tags(self):
        return self.all

    def call(self, path, *args):
        name = path.rsplit("/", 1)[1]
        failed = name in self.missing
        if args == ("-X", "DELETE"):
            self.deleted.append(path)
        release = {"id": f"id-{name}", "prerelease": name not in self.stable}
        return types.SimpleNamespace(
            returncode=int(failed), stdout=json.dumps(release), stderr=self.error if failed else ""
        )


class CleanTest(unittest.TestCase):
    def test_only_test_builds_beyond_the_newest_are_outdated(self):
        # Numbers decide, not text: 99 is older than 100.
        self.assertEqual(outdated(OTHERS + BUILDS[::-1]), BUILDS[:2])
        self.assertEqual(outdated(OTHERS + BUILDS[:KEEP]), [])

    def test_a_build_of_the_next_version_is_newer(self):
        tags = BUILDS[:KEEP] + ["v2.14.0-dev.200"]
        self.assertEqual(outdated(tags), BUILDS[:1])

    def test_deletes_the_release_and_then_its_tag(self):
        github = FakeGitHub(BUILDS[:-1])
        self.assertEqual(clean(github), BUILDS[:1])
        self.assertEqual(github.deleted, [f"releases/id-{BUILDS[0]}", f"git/refs/tags/{BUILDS[0]}"])

    def test_a_tag_without_a_release_is_deleted_too(self):
        github = FakeGitHub(BUILDS[:-1], missing=BUILDS[:1])
        clean(github)
        self.assertEqual(github.deleted, [f"git/refs/tags/{BUILDS[0]}"])

    def test_a_build_that_became_a_normal_release_stays(self):
        github = FakeGitHub(BUILDS[:-1], stable=BUILDS[:1])
        self.assertEqual(clean(github), [])
        self.assertEqual(github.deleted, [])

    def test_other_errors_delete_nothing(self):
        github = FakeGitHub(BUILDS, missing=BUILDS[:1], error="HTTP 500")
        with self.assertRaises(ReleaseError):
            clean(github)
        self.assertEqual(github.deleted, [])


if __name__ == "__main__":
    unittest.main()
