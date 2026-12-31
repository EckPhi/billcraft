"""Run the version step, and the publish step against a fake `gh`."""

import json
import os
import pathlib
import subprocess
import sys
import tempfile
import textwrap
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
import start_release  # noqa: E402

ASSETS = [
    "BillCraft-macOS-arm64.dmg",
    "BillCraft-Windows-x86_64.exe",
    "BillCraft-Linux-x86_64.tar.gz",
]
FAKE_GH = r"""#!/bin/bash
set -e
echo "$*" >> "$STATE/calls"
shift
case "$1" in
  view)
    [ -e "$STATE/release.json" ] || exit 1
    while [ "$1" != --jq ]; do shift; done
    jq -r "$2" "$STATE/release.json" ;;
  create)
    prerelease=false
    [[ " $* " != *" --prerelease "* ]] || prerelease=true
    echo "{\"assets\":[],\"isDraft\":false,\"isPrerelease\":$prerelease}" > "$STATE/release.json" ;;
  upload) ;;
  repos/EckPhi/billcraft/releases/latest) echo v2.10.0 ;;
  *) exit 2 ;;
esac
"""


def workflow_lines():
    return (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8").splitlines()


def step_script(name):
    lines = workflow_lines()
    start = lines.index("        run: |", lines.index(f"      - name: {name}")) + 1
    body = []
    for line in lines[start:]:
        if line and not line.startswith(" " * 10):
            break
        body.append(line)
    return textwrap.dedent("\n".join(body))


class VersionStepTest(unittest.TestCase):
    def choose(self, event, ref_type, name):
        with tempfile.NamedTemporaryFile("r") as output:
            subprocess.run(
                ["bash", "-e", "-c", step_script("Choose the version")],
                cwd=ROOT,
                check=True,
                env={
                    **os.environ,
                    "GITHUB_EVENT_NAME": event,
                    "GITHUB_REF_TYPE": ref_type,
                    "GITHUB_REF_NAME": name,
                    "GITHUB_REF": f"refs/{'tags' if ref_type == 'tag' else 'heads'}/{name}",
                    "GITHUB_RUN_NUMBER": "412",
                    "GITHUB_OUTPUT": output.name,
                },
            )
            return output.read().strip().removeprefix("release-tag=")

    def test_a_push_to_main_is_a_test_build_of_the_next_version(self):
        version = start_release.source_version()
        self.assertEqual(self.choose("push", "branch", "main"), f"v{version}-dev.412")

    def test_a_tag_is_its_own_version(self):
        self.assertEqual(self.choose("push", "tag", "v2.11.0"), "v2.11.0")
        self.assertEqual(self.choose("workflow_dispatch", "tag", "v2.11.0"), "v2.11.0")

    def test_other_runs_publish_nothing(self):
        self.assertEqual(self.choose("pull_request", "branch", "7/merge"), "")
        self.assertEqual(self.choose("push", "branch", "develop"), "")
        self.assertEqual(self.choose("workflow_dispatch", "branch", "main"), "")


class ReleaseStepTest(unittest.TestCase):
    def publish(self, tag, release=None, ref_type="tag"):
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            (root / "bin").mkdir()
            gh = root / "bin/gh"
            gh.write_text(FAKE_GH)
            gh.chmod(0o755)
            (root / "linux-build").mkdir()
            for name in ("billcraft", "billcraft-cosign", "Cosign-LICENSE.txt", "Noto-Sans-LICENSE.txt"):
                (root / "linux-build" / name).write_text("x")
            (root / "release-assets").mkdir()
            for name in ASSETS[:-1]:
                (root / "release-assets" / name).write_text("x")
            if release:
                (root / "release.json").write_text(json.dumps(release))
            output = root / "output"
            output.touch()
            subprocess.run(
                ["bash", "-e", "-c", step_script("Publish release assets")],
                cwd=root,
                check=True,
                env={
                    **os.environ,
                    "PATH": f"{root / 'bin'}:{os.environ['PATH']}",
                    "STATE": str(root),
                    "GH_REPO": "EckPhi/billcraft",
                    "GITHUB_REF_TYPE": ref_type,
                    "GITHUB_SHA": "abc123",
                    "RELEASE_TAG": tag,
                    "GITHUB_OUTPUT": str(output),
                },
            )
            return output.read_text().strip(), (root / "calls").read_text()

    def existing(self, assets, draft=False, prerelease=False):
        return {
            "assets": [{"name": name} for name in assets],
            "isDraft": draft,
            "isPrerelease": prerelease,
        }

    def test_new_stable_release_allows_the_bump(self):
        self.assertEqual(self.publish("v2.11.0")[0], "published-stable=true")

    def test_new_prerelease_does_not(self):
        self.assertEqual(self.publish("v2.11.0-rc.1")[0], "published-stable=false")

    def test_push_to_main_creates_the_tag_of_a_test_build(self):
        output, calls = self.publish("v2.11.0-dev.412", ref_type="branch")
        self.assertEqual(output, "published-stable=false")
        create = next(line for line in calls.splitlines() if line.startswith("release create"))
        self.assertIn("release create v2.11.0-dev.412 --generate-notes", create)
        self.assertIn("--notes-start-tag v2.10.0", create)
        self.assertIn("--target abc123 --prerelease", create)
        self.assertNotIn("--verify-tag", create)

    def test_a_release_needs_its_tag(self):
        _, calls = self.publish("v2.11.0")
        self.assertIn("--verify-tag", calls)
        self.assertNotIn("--target", calls)

    def test_rerun_with_an_existing_draft_does_not(self):
        output, calls = self.publish("v2.11.0", self.existing(ASSETS[:1], draft=True))
        self.assertIn(f"release upload v2.11.0 release-assets/{ASSETS[1]}", calls)
        self.assertEqual(output, "published-stable=false")

    def test_stable_tag_marked_as_prerelease_does_not(self):
        output, _ = self.publish("v2.11.0", self.existing(ASSETS, prerelease=True))
        self.assertEqual(output, "published-stable=false")

    def test_rerun_with_a_published_release_allows_the_bump(self):
        self.assertEqual(self.publish("v2.11.0", self.existing(ASSETS))[0], "published-stable=true")

    def test_bump_job_requires_a_published_stable_release(self):
        lines = workflow_lines()
        job = lines[lines.index("  bump-version:") :]
        self.assertIn("    if: needs.release.outputs.published-stable == 'true'", job)


if __name__ == "__main__":
    unittest.main()
