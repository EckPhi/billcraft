import pathlib
import sys
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
import start_release  # noqa: E402
from start_release import ReleaseError, order  # noqa: E402

PASSED = {"id": 1, "status": "completed", "conclusion": "success", "html_url": "https://ci"}
RUNNING = {**PASSED, "status": "in_progress", "conclusion": None}


def commit(sha, parent, login="EckPhi", files=("src/main.rs",)):
    return {
        "sha": sha,
        "author": login and {"login": login},
        "parents": [{"sha": parent}],
        "files": [{"filename": name} for name in files],
    }


def bump(sha, parent):
    return commit(sha, parent, "github-actions[bot]", ("Cargo.toml", "Cargo.lock"))


class FakeGitHub:
    """main is: old (v2.12.0) <- new, unless a test changes it."""

    def __init__(self):
        self.tag_commits = {"v2.9.0": "older", "v2.12.0": "old"}
        self.published = {"v2.9.0", "v2.12.0"}
        self.commits = {"old": commit("old", "older"), "new": commit("new", "old")}
        self.main = None
        self.main_runs = {"old": PASSED, "new": PASSED}
        self.tag_runs = {}
        self.later_runs = []
        self.failing_starts = 0
        self.created = []
        self.started = []

    def tags(self):
        return list(self.tag_commits)

    def commit(self, ref):
        ref = self.main if ref == "heads/main" else ref
        sha = self.tag_commits.get(ref, ref)
        return self.commits.get(sha) or commit(sha, "root")

    def is_published(self, tag):
        return tag in self.published

    def ci_run(self, branch, head_sha=None, event=None):
        return self.main_runs.get(head_sha) if branch == "main" else self.tag_runs.get(branch)

    def run(self, run_id):
        """The next state of a running CI run. The last one stays."""
        state = self.later_runs.pop(0) if len(self.later_runs) > 1 else self.later_runs[0]
        if isinstance(state, Exception):
            raise state
        return state

    def create_tag(self, tag, sha):
        self.created.append((tag, sha))

    def start_ci(self, tag):
        if self.failing_starts:
            self.failing_starts -= 1
            raise ReleaseError("not now")
        self.started.append(tag)


class StartReleaseTest(unittest.TestCase):
    def setUp(self):
        self.github = FakeGitHub()
        self.waits = []

    def start(self, version="2.13.0", sha="new", main=None):
        self.github.main = main or sha
        return start_release.start(self.github, version, sha, sleep=self.waits.append)

    def refuse(self, message, *args):
        with self.assertRaisesRegex(ReleaseError, message):
            self.start(*args)
        self.assertEqual((self.github.created, self.github.started), ([], []))

    def test_tags_main_and_starts_ci(self):
        self.assertEqual(self.start(" v2.13.0 "), "v2.13.0")
        self.assertEqual(self.github.created, [("v2.13.0", "new")])
        self.assertEqual(self.github.started, ["v2.13.0"])

    def test_uses_the_source_version_by_default(self):
        self.github.tag_commits, self.github.published = {}, set()
        self.assertEqual(self.start(""), f"v{start_release.source_version()}")

    def test_invalid_versions_are_refused(self):
        for version in (
            "2.13",
            "latest",
            "02.13.0",
            "2.13.0-01",
            "2.13.0+build",
            "2.13.0\n2",
            "2.13.0;ls",
        ):
            self.refuse("Not a release version", version)

    def test_versions_must_rise(self):
        self.refuse("lower than v2.12.0", "2.10.0")
        self.refuse("lower than v2.12.0", "2.12.0-rc.1")
        self.refuse("already released", "2.12.0")

    def test_main_must_have_passed_ci(self):
        self.github.main_runs["new"] = {**PASSED, "conclusion": "failure"}
        self.refuse("did not pass")
        del self.github.main_runs["new"]
        self.refuse("has not run")
        self.github.commits["new"] = commit("new", "old", None)
        self.refuse("has not run")

    def test_waits_for_running_ci(self):
        self.github.main_runs["new"] = RUNNING
        self.github.later_runs = [RUNNING, ReleaseError("not now"), RUNNING, PASSED]
        self.start()
        self.assertEqual(self.github.created, [("v2.13.0", "new")])
        self.assertEqual(len(self.waits), 4)

    def test_waiting_ends_when_ci_fails(self):
        self.github.main_runs["new"] = RUNNING
        self.github.later_runs = [RUNNING, {**PASSED, "conclusion": "failure"}]
        self.refuse("did not pass")

    def test_waiting_has_a_limit(self):
        self.github.main_runs["new"] = RUNNING
        self.github.later_runs = [RUNNING]
        self.refuse("within an hour")
        self.assertEqual(sum(self.waits), 3600)

    def test_waiting_ends_when_github_stays_unreachable(self):
        self.github.main_runs["new"] = RUNNING
        self.github.later_runs = [ReleaseError("no answer")]
        self.refuse("no answer")
        self.assertEqual(len(self.waits), 5)

    def test_waits_for_ci_to_start_after_a_merge(self):
        states = [None, None, PASSED]
        self.github.ci_run = lambda **_: states.pop(0)
        self.start()
        self.assertEqual(len(self.waits), 2)

    def test_waits_for_the_change_below_a_version_bump(self):
        self.github.commits["bump"] = bump("bump", "new")
        self.github.main_runs["new"] = RUNNING
        self.github.later_runs = [PASSED]
        self.start("2.13.0", "bump")
        self.assertEqual(self.github.created, [("v2.13.0", "bump")])

    def test_nothing_new_after_a_release(self):
        self.github.commits["bump"] = bump("bump", "old")
        self.refuse("Nothing new", "2.13.0", "bump")

    def test_nothing_new_is_refused_without_waiting(self):
        self.github.commits["bump"] = bump("bump", "old")
        self.github.main_runs["old"] = RUNNING
        self.refuse("Nothing new", "2.13.0", "bump")
        self.assertEqual(self.waits, [])

    def test_tags_pushed_during_the_wait_count(self):
        for tag, sha, message in (
            ("v2.14.0", "other", "lower than v2.14.0"),
            ("v2.12.1", "new", "Nothing new"),
        ):
            with self.subTest(tag):
                self.setUp()
                self.github.main_runs["new"] = RUNNING

                def push_tag(_, tag=tag, sha=sha):
                    self.github.tag_commits[tag] = sha
                    self.github.published.add(tag)
                    return PASSED

                self.github.run = push_tag
                self.refuse(message)

    def test_changes_merged_during_the_last_release_can_be_released(self):
        self.github.commits["bump"] = bump("bump", "new")
        self.start("2.13.0", "bump")
        self.assertEqual(self.github.created, [("v2.13.0", "bump")])

    def test_nothing_new_after_a_release_of_a_version_bump(self):
        self.github.commits["bump"] = bump("bump", "new")
        self.github.commits["bump2"] = bump("bump2", "bump")
        self.github.tag_commits["v2.13.0"] = "bump"
        self.github.published.add("v2.13.0")
        self.refuse("no changes since v2.13.0", "2.14.0", "bump2")

    def test_a_rerun_does_not_release_an_outdated_commit(self):
        self.refuse("main has changed", "2.13.0", "new", "newer")
        # It can still finish an attempt that only created the tag.
        self.github.tag_commits["v2.13.0"] = "new"
        self.start(main="newer")
        self.assertEqual(self.github.started, ["v2.13.0"])

    def test_final_version_can_follow_a_prerelease_of_the_same_commit(self):
        self.github.tag_commits["v2.13.0-rc.1"] = "new"
        self.github.published.add("v2.13.0-rc.1")
        self.start()
        self.assertEqual(self.github.created, [("v2.13.0", "new")])

    def test_test_builds_do_not_limit_the_version(self):
        self.github.tag_commits["v2.13.0-dev.412"] = "new"
        self.github.published.add("v2.13.0-dev.412")
        self.start("2.12.1")
        self.assertEqual(self.github.created, [("v2.12.1", "new")])

    def test_a_started_release_is_not_started_twice(self):
        self.github.tag_commits["v2.13.0"] = "new"
        self.github.tag_runs["v2.13.0"] = PASSED
        self.refuse("already started")

    def test_continues_when_only_the_tag_was_created(self):
        self.github.tag_commits["v2.13.0"] = "new"
        self.start()
        self.assertEqual((self.github.created, self.github.started), ([], ["v2.13.0"]))
        self.github.started.clear()
        self.refuse("another commit", "2.13.0", "later")

    def test_retries_starting_ci(self):
        self.github.failing_starts = 2
        self.start()
        self.assertEqual(self.github.started, ["v2.13.0"])
        self.github.failing_starts = 3
        with self.assertRaisesRegex(ReleaseError, "Re-run this job"):
            self.start()

    def test_order_follows_semantic_versions(self):
        versions = [
            "1.0.0-1",
            "1.0.0-2",
            "1.0.0-10",
            "1.0.0-rc",
            "1.0.0-rc.1",
            "1.0.0",
            "1.0.1-a",
            "1.2.0",
            "1.10.0",
        ]
        self.assertEqual(sorted(reversed(versions), key=order), versions)


class WorkflowTest(unittest.TestCase):
    def test_ci_can_be_started_for_a_tag(self):
        text = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        self.assertIn("\n  workflow_dispatch:\n", text)
        release = text[text.index("\n  release:\n") :]
        self.assertIn("\n    if: startsWith(needs.version.outputs.release-tag, 'v')\n", release)


if __name__ == "__main__":
    unittest.main()
