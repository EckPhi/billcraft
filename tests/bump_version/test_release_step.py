"""Run the release job's publish step against a fake `gh`."""

import json
import os
import pathlib
import subprocess
import tempfile
import textwrap
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
ASSETS = ["BillCraft-macOS-arm64.dmg", "BillCraft-Linux-x86_64.tar.gz"]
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
  *) exit 2 ;;
esac
"""


def workflow_lines():
    return (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8").splitlines()


def publish_script():
    lines = workflow_lines()
    start = lines.index("        run: |", lines.index("      - name: Publish release assets")) + 1
    body = []
    for line in lines[start:]:
        if line and not line.startswith(" " * 10):
            break
        body.append(line)
    return textwrap.dedent("\n".join(body))


class ReleaseStepTest(unittest.TestCase):
    def publish(self, tag, release=None):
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
            (root / "release-assets" / ASSETS[0]).write_text("x")
            if release:
                (root / "release.json").write_text(json.dumps(release))
            output = root / "output"
            output.touch()
            subprocess.run(
                ["bash", "-e", "-c", publish_script()],
                cwd=root,
                check=True,
                env={
                    **os.environ,
                    "PATH": f"{root / 'bin'}:{os.environ['PATH']}",
                    "STATE": str(root),
                    "GITHUB_REF_NAME": tag,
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
