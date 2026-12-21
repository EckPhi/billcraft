import hashlib
import json
import unittest
from pathlib import Path

from vendor_matching import corroborate, evaluate, extract, rank

FIXTURES = Path(__file__).resolve().parents[2] / "tests/fixtures/vendor-matching"


class VendorMatchingTest(unittest.TestCase):
    def setUp(self):
        self.dataset = json.loads((FIXTURES / "development.json").read_text())

    def case(self, suffix):
        case = next(c for c in self.dataset["cases"] if c["id"].endswith("-" + suffix))
        return case, self.dataset["catalog"][case["org"]]

    def test_scoped_rank_ignores_foreign_vendor_even_with_exact_id(self):
        case, vendors = self.case("existing")
        fields, _ = extract(case["pages"], case["language"], "document")
        foreign = dict(vendors[1], id="foreign", org="other")
        result = rank(fields, [foreign, *vendors], case["org"])
        self.assertEqual(result["id"], case["gold"]["id"])
        self.assertNotIn("foreign", [c["id"] for c in result["ranked"]])

    def test_ambiguous_cases_request_review(self):
        for suffix in ("shared-vat", "branch-trading-name", "conflicting-register"):
            with self.subTest(suffix=suffix):
                case, vendors = self.case(suffix)
                fields, _ = extract(case["pages"], case["language"], "document")
                self.assertEqual(rank(fields, vendors, case["org"])["action"], "review")

    def test_roles_and_missing_evidence(self):
        case, _ = self.case("no-seller")
        fields, observations = extract(case["pages"], case["language"], "document")
        self.assertEqual(fields["legal_name"]["state"], "missing")
        self.assertEqual(
            {obs["role"] for obs in observations},
            {"buyer", "marketplace", "payment_recipient", "portal"},
        )
        self.assertTrue(all(obs["page"] == 1 and obs["quote"] for obs in observations))
        case, _ = self.case("unreadable")
        fields, _ = extract(case["pages"], case["language"], "document")
        self.assertEqual(fields["legal_name"]["state"], "unreadable")
        self.assertEqual(fields["trading_name"]["state"], "unsupported")

    def test_registry_results_are_independent_and_timestamped(self):
        case, _ = self.case("renamed-relocated")
        fields, _ = extract(case["pages"], case["language"], "document")
        snapshots = case["registry"] + [
            dict(case["registry"][0], value=fields["legal_name"]["raw"]),
            dict(case["registry"][0], field="trading_name"),
        ]
        observations = corroborate(fields, snapshots)
        self.assertEqual(
            [obs["outcome"] for obs in observations],
            ["conflict", "unavailable", "match", "inconclusive"],
        )
        self.assertTrue(all(obs["observed_at"] for obs in observations))

    def test_ocr_damage_reduces_the_recommendation_tier(self):
        case, vendors = self.case("ocr-corruption")
        fields, _ = extract(case["noisy_pages"], case["language"], "noisy")
        proposal = rank(fields, vendors, case["org"])
        self.assertEqual(proposal["tier"], "name_address")
        self.assertIn("VAT format unsupported or invalid", proposal["diagnostics"])
        self.assertEqual(fields["register_id"]["state"], "unreadable")

    def test_holdout_integrity_and_replay(self):
        raw = (FIXTURES / "holdout.json").read_bytes()
        expected_hash = (FIXTURES / "holdout.sha256").read_text().split()[0]
        self.assertEqual(hashlib.sha256(raw).hexdigest(), expected_hash)
        holdout = json.loads(raw)
        self.assertEqual(set(self.dataset["catalog"]) & set(holdout["catalog"]), set())
        for mode, expected in (("legacy", (4, 16, 24)), ("document", (20, 0, 20)), ("noisy", (20, 0, 20))):
            with self.subTest(mode=mode):
                counts = evaluate(holdout, mode)["counts"]
                self.assertEqual((counts["correct_links"], counts["wrong_links"], counts["abstentions"]), expected)


if __name__ == "__main__":
    unittest.main()
