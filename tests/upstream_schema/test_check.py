"""Tests for the upstream plugin schema check. Offline: no network access."""

from __future__ import annotations

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))

import upstream_schema_check as check  # noqa: E402

FIXTURES = Path(__file__).resolve().parent / "fixtures"


def run(*args: str) -> tuple[int, str, str]:
    """Run the command line, returning its exit code and output."""
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = check.main(list(args))
    return code, out.getvalue(), err.getvalue()


def review_paths(report: dict) -> set[str]:
    return {f["path"] for f in report["findings"] if f["level"] == "review"}


class FixtureCase(unittest.TestCase):
    """A schema checked against the lock recorded from the supported fixture."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)
        self.lock = self.dir / "lock.json"
        self.report = self.dir / "report.json"
        code, _, err = run(
            "update-lock",
            "--schema",
            str(FIXTURES / "supported.json"),
            "--lock",
            str(self.lock),
        )
        self.assertEqual(code, check.EXIT_OK, err)

    def check(self, schema: Path) -> tuple[int, dict]:
        code, _, _ = run(
            "check",
            "--schema",
            str(schema),
            "--lock",
            str(self.lock),
            "--report-json",
            str(self.report),
            "--report-md",
            str(self.dir / "report.md"),
        )
        return code, json.loads(self.report.read_text())


class SupportedSchema(FixtureCase):
    def test_known_supported_schema_is_compatible(self):
        code, report = self.check(FIXTURES / "supported.json")
        self.assertEqual(code, check.EXIT_OK)
        self.assertEqual(report["status"], "compatible")
        self.assertEqual(review_paths(report), set())

    def test_report_records_the_revision_and_its_limits(self):
        _, report = self.check(FIXTURES / "supported.json")
        self.assertTrue(report["source"]["blob_sha"])
        markdown = (self.dir / "report.md").read_text()
        self.assertIn("does not run upstream plugins", markdown)
        self.assertIn(report["source"]["blob_sha"][:12], markdown)

    def test_committed_lock_and_capability_map_agree(self):
        code, _, err = run("verify-lock")
        self.assertEqual(code, check.EXIT_OK, err)
        lock = json.loads((ROOT / check.LOCK).read_text())
        self.assertTrue(lock["source"]["commit"])
        self.assertTrue(lock["source"]["blob_sha"])
        self.assertTrue(lock["surface"])


class UnsupportedSchema(FixtureCase):
    def test_unsupported_changes_need_review(self):
        code, report = self.check(FIXTURES / "unsupported.json")
        self.assertEqual(code, check.EXIT_REVIEW)
        self.assertEqual(report["status"], "review-needed")
        flagged = review_paths(report)
        # A new action, a new field and a new enum value all have to be assessed.
        self.assertIn("action.hijack", flagged)
        self.assertIn("action.navigate.waitForNothing", flagged)
        self.assertIn("action.downloadPdf.document.type", flagged)

    def test_findings_name_the_change(self):
        _, report = self.check(FIXTURES / "unsupported.json")
        kinds = {(f["kind"], f["path"]) for f in report["findings"]}
        self.assertIn(("unmapped", "action.hijack"), kinds)
        self.assertIn(("unmapped", "action.navigate.waitForNothing"), kinds)
        self.assertIn(("added", "action.hijack"), kinds)
        self.assertIn(("unmapped-enum", "action.downloadPdf.document.type"), kinds)

    def test_report_lists_the_upstream_revision(self):
        _, report = self.check(FIXTURES / "unsupported.json")
        markdown = (self.dir / "report.md").read_text()
        self.assertIn("Upstream revision checked", markdown)
        self.assertIn("What to do", markdown)
        self.assertTrue(report["source"]["blob_sha"])


class Failures(FixtureCase):
    def test_malformed_schema_cannot_run(self):
        broken = self.dir / "broken.json"
        broken.write_text('{"properties": {"id": {"type": "string"}}')
        code, _, err = run(
            "check",
            "--schema",
            str(broken),
            "--lock",
            str(self.lock),
            "--report-md",
            str(self.dir / "report.md"),
        )
        self.assertEqual(code, check.EXIT_UNAVAILABLE)
        self.assertNotEqual(code, check.EXIT_REVIEW)
        self.assertIn("not an incompatibility", (self.dir / "report.md").read_text())
        self.assertIn("cannot read schema", err)

    def test_fetch_failure_cannot_run(self):
        with mock.patch.object(check, "_get", side_effect=check.Unavailable("network down")):
            code, _, err = run(
                "check",
                "--lock",
                str(self.lock),
                "--report-md",
                str(self.dir / "report.md"),
            )
        self.assertEqual(code, check.EXIT_UNAVAILABLE)
        self.assertIn("network down", err)

    def test_a_non_plugin_schema_cannot_run(self):
        schema = self.dir / "other.json"
        schema.write_text(json.dumps({"title": "not a plugin"}))
        code, _, err = run("check", "--schema", str(schema), "--lock", str(self.lock))
        self.assertEqual(code, check.EXIT_UNAVAILABLE)
        self.assertIn("no top-level properties", err)

    def test_an_unexpected_error_cannot_run(self):
        # Valid JSON in a shape the normalizer does not expect: Python would exit 1 on its
        # own, which reads as "review needed".
        schema = self.dir / "odd.json"
        schema.write_text(json.dumps({"properties": {"id": {"type": "string"}}, "$defs": []}))
        report_md = self.dir / "report.md"
        code, _, err = run(
            "check",
            "--schema",
            str(schema),
            "--lock",
            str(self.lock),
            "--report-md",
            str(report_md),
        )
        self.assertEqual(code, check.EXIT_UNAVAILABLE)
        self.assertIn("unexpected error: AttributeError", err)
        self.assertIn("not an incompatibility", report_md.read_text())

    def test_an_invalid_capability_map_cannot_run(self):
        caps = self.dir / "caps.json"
        caps.write_text(json.dumps({"version": 1, "actions": {"sleep": {"status": "bogus"}}}))
        code, _, err = run("verify-lock", "--capabilities", str(caps))
        self.assertEqual(code, check.EXIT_UNAVAILABLE)
        self.assertIn("unknown status", err)

    def test_an_update_lock_records_a_revision(self):
        target = self.dir / "rewritten.json"
        code, _, err = run(
            "update-lock",
            "--schema",
            str(FIXTURES / "supported.json"),
            "--lock",
            str(target),
        )
        self.assertEqual(code, check.EXIT_OK, err)
        lock = json.loads(target.read_text())
        self.assertTrue(lock["source"]["blob_sha"])
        self.assertTrue(lock["surface"])


class Comparisons(unittest.TestCase):
    def test_structural_changes_need_review(self):
        old = {
            "action.sleep": {"variants": [["duration"]], "additional": False},
        }
        new = {
            "action.sleep": {"variants": [["duration"]], "additional": True},
        }
        findings = check.compare_lock(new, old)
        self.assertEqual([f.kind for f in findings], ["changed-additional"])
        self.assertEqual(findings[0].level, "review")

    def test_removals_need_review(self):
        old = {"action.stop": {"variants": [[]], "additional": False}}
        findings = check.compare_lock({}, old)
        self.assertEqual([f.kind for f in findings], ["removed"])
        self.assertEqual(findings[0].level, "review")

    def test_a_new_required_child_of_a_plugin_field_needs_review(self):
        def schema(required):
            return {
                "required": ["id", "autofill"],
                "properties": {
                    "id": {"type": "string"},
                    "autofill": {
                        "type": "object",
                        "required": required,
                        "properties": {"username": {"type": "string"}},
                    },
                    "getDocuments": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {"action": {"enum": ["sleep"]}},
                        },
                    },
                },
            }

        old, new = check.normalize(schema([])), check.normalize(schema(["username"]))
        self.assertIs(new["plugin.autofill"]["mandatory"], True)
        self.assertEqual(new["plugin.autofill"]["required"], ["username"])
        self.assertIs(new["section.getDocuments"]["mandatory"], False)
        findings = check.compare_lock(new, old)
        self.assertEqual(
            [(f.kind, f.path) for f in findings], [("changed-required", "plugin.autofill")]
        )
        self.assertEqual(findings[0].level, "review")

    def test_description_changes_are_informational(self):
        old = {"action.sleep": {"variants": [[]], "description": ["Waits."]}}
        new = {"action.sleep": {"variants": [[]], "description": ["Waits a bit."]}}
        findings = check.compare_lock(new, old)
        self.assertEqual([f.kind for f in findings], ["changed-description"])
        self.assertEqual(findings[0].level, "info")

    def test_an_inline_section_action_must_be_mapped(self):
        schema = {
            "properties": {
                "id": {"type": "string"},
                "getDocuments": {
                    "type": "array",
                    "items": {
                        "anyOf": [
                            {
                                "required": ["action", "url"],
                                "properties": {
                                    "action": {"const": "navigate"},
                                    "url": {"type": "string"},
                                },
                            },
                            {
                                "required": ["action"],
                                "properties": {"action": {"const": "teleport"}},
                            },
                        ]
                    },
                },
            }
        }
        caps = json.loads((ROOT / check.CAPABILITIES).read_text())
        findings = check.compare_capabilities(check.normalize(schema), caps)
        self.assertIn(("unmapped", "action.teleport"), {(f.kind, f.path) for f in findings})

    def test_a_non_plugin_schema_is_not_normalized(self):
        with self.assertRaises(check.Unavailable):
            check.normalize({"title": "not a plugin"})


class CapabilityMap(unittest.TestCase):
    def test_statuses_and_notes_are_checked(self):
        caps = {
            "actions": {
                "click": {
                    "status": "differs",
                    "example": {"action": "click", "selector": "#next"},
                },
                "navigate": {
                    "status": "supported",
                    "fields": {"url": {"status": "maybe"}},
                },
            }
        }
        problems = check.capability_problems(caps)
        self.assertTrue(any("click: status differs needs a note" in p for p in problems))
        self.assertTrue(any("navigate.url: unknown status" in p for p in problems))
        self.assertTrue(any("navigate: needs an example step" in p for p in problems))

    def test_committed_map_is_valid(self):
        caps = check.load_capabilities()
        self.assertIn("navigate", caps["actions"])
        self.assertIn("stop", caps["actions"])
        self.assertEqual(check.capability_problems(caps), [])


if __name__ == "__main__":
    unittest.main()
