from copy import deepcopy
import json
from pathlib import Path
import unittest

from registry_pilot import build_query, evaluate, provider

ROOT = Path(__file__).resolve().parents[2]


class RegistryPilotTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manifests = {
            path.stem: provider(json.loads(path.read_text()))
            for path in (ROOT / "scripts/ocr_eval/registry_providers").glob("*.json")
        }
        cls.cases = {
            case["id"]: case for case in json.loads(
                (ROOT / "tests/fixtures/austrian-register-enrichment/replay.json").read_text()
            )
        }

    def run_case(self, case_id):
        case = self.cases[case_id]
        original = deepcopy(case)
        result = evaluate(self.manifests[case["provider"]], case)
        self.assertEqual(case, original)
        return result

    def test_decisions(self):
        for case_id, case in self.cases.items():
            with self.subTest(case=case_id):
                result = self.run_case(case_id)
                self.assertEqual([
                    (result["query"] or {}).get("operation"),
                    result["outcome"], len(result["candidates"]),
                ], case["expected"])

    def test_trade_scope_and_entity_reference(self):
        record, = self.run_case("exact-trade")["candidates"]
        self.assertEqual(record["record_id"], "00000123")
        self.assertEqual(record["identity_scope"], "trade")
        self.assertEqual(record["linked_entity"]["namespace"], "AT-FN")

    def test_address_role_and_history(self):
        branch, = self.run_case("branch")["candidates"]
        self.assertTrue(branch["observations"])
        self.assertTrue(all(o["outcome"] == "inconclusive" for o in branch["observations"]))
        renamed, = self.run_case("changed-name")["candidates"]
        self.assertEqual([o["outcome"] for o in renamed["observations"]],
                         ["inconclusive", "match"])
        changed, = self.run_case("address-conflict")["candidates"]
        self.assertEqual(changed["observations"][0]["outcome"], "conflict")

    def test_targeted_fallback_and_ambiguous_brand(self):
        self.assertEqual(self.run_case("malformed-id")["query"], {
            "operation": "name_location", "name": "Example South GmbH", "location": "4020",
        })
        result = self.run_case("shared-brand")
        self.assertEqual(result["candidates"][0]["record_id"], "123456x")
        self.assertEqual(result["outcome"], "inconclusive")

    def test_number_lookup_can_require_holder_name(self):
        manifest = self.manifests["example-trade"] | {
            "operations": ["number"], "fees_cents": {"number": 0},
            "number_requires_holder": True,
        }
        seller = deepcopy(self.cases["exact-trade"]["seller"])
        self.assertEqual(build_query(provider(manifest), seller)["holder_name"],
                         "Example South GmbH")
        seller["fields"] = {"trading_name": "Example South"}
        self.assertIsNone(build_query(manifest, seller))

    def test_preserve_both_snapshots(self):
        snapshots = [self.run_case(case) for case in ("older-snapshot", "newer-snapshot")]
        observations = [s["candidates"][0]["observations"][0] for s in snapshots]
        self.assertEqual([o["value"] for o in observations], ["Testgasse 2", "Testgasse 3"])
        self.assertLess(observations[0]["retrieved_at"], observations[1]["retrieved_at"])

    def test_charge_outcome_and_manifest_versions(self):
        self.assertEqual(self.run_case("paid-unknown")["retry"], "reconcile_charge")
        sample = self.manifests["example-company"]
        for changes in ({"schema_version": 2}, {"kind": "ocr"}, {"kind": "email"},
                        {"operations": ["download"]}):
            with self.assertRaises(ValueError):
                provider(sample | changes)


if __name__ == "__main__":
    unittest.main()
