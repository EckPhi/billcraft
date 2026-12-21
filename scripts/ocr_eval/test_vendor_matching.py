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

    def test_single_catalog_vat_claim_requires_exclusive_ownership(self):
        case, vendors = self.case("shared-vat")
        fields, _ = extract(case["pages"], case["language"], "document")
        vendor = vendors[1]
        vat = fields["vat_id"]["raw"]
        for ownership in ("unknown", "shared", "exclusive"):
            with self.subTest(ownership=ownership):
                row = dict(vendor, vat_ownership={vat: ownership})
                result = rank(fields, [row], case["org"])
                if ownership == "exclusive":
                    self.assertEqual((result["tier"], result["id"]), ("identifier", row["id"]))
                else:
                    self.assertEqual(result["action"], "review")
                    self.assertEqual(result["ranked"][0]["id"], row["id"])
        self.assertEqual(rank(fields, [vendor], case["org"])["action"], "review")

    def test_name_address_tier_requires_order_and_compatible_country(self):
        case, vendors = self.case("similar-name")
        fields, _ = extract(case["pages"], case["language"], "document")
        vendor = vendors[0]
        self.assertEqual(rank(fields, [vendor], case["org"])["tier"], "name_address")
        for changed in (
            dict(vendor, address="Hafenweg 28197, 9 Bremen"),
            dict(vendor, country="AT"),
        ):
            with self.subTest(changed=changed):
                result = rank(fields, [changed], case["org"])
                self.assertEqual(result["action"], "review")
                self.assertEqual(result["ranked"][0]["id"], vendor["id"])

    def test_exact_address_preserves_range_and_subunit_separators(self):
        case, vendors = self.case("similar-name")
        vendor = dict(vendors[0], address="Hafenweg 12-14, 28197 Bremen")
        page = "Seller\nLegal name: " + vendor["name"] + "\nCountry: DE\nAddress: "
        range_fields, _ = extract([page + "Hafenweg 12 - 14 , 28197 Bremen"], "en", "document")
        subunit_fields, _ = extract([page + "Hafenweg 12/14, 28197 Bremen"], "en", "document")
        self.assertEqual(rank(range_fields, [vendor], case["org"])["tier"], "name_address")
        proposal = rank(subunit_fields, [vendor], case["org"])
        self.assertEqual(proposal["action"], "review")
        self.assertEqual(proposal["ranked"][0]["id"], vendor["id"])
        self.assertEqual(proposal["ranked"][0]["address"], 1)
        snapshots = [{"status": "ok", "field": "address", "value": vendor["address"]}]
        self.assertEqual(corroborate(subunit_fields, snapshots)[0]["outcome"], "conflict")
        self.assertEqual(corroborate(range_fields, snapshots)[0]["outcome"], "match")

    def test_trading_alias_does_not_break_exact_identity_tie(self):
        case, vendors = self.case("similar-name")
        vendor = vendors[0]
        alias = vendor["aliases"][0]
        fields, _ = extract(
            [case["pages"][0] + f"\nHandelsname: {alias}"], case["language"], "document",
        )
        other = dict(vendor, id="second-exact-vendor", aliases=[])
        proposal = rank(fields, [vendor, other], case["org"])
        self.assertEqual(proposal["action"], "review")
        self.assertEqual([row["id"] for row in proposal["ranked"]], [vendor["id"], other["id"]])
        self.assertIn("Multiple vendors match the legal name and address", proposal["diagnostics"])
        self.assertEqual(rank(fields, [vendor, dict(other, country="AT")], case["org"])["id"],
                         vendor["id"])

    def test_existing_name_or_alias_blocks_create_after_address_change(self):
        case, vendors = self.case("new")
        fields, _ = extract(case["pages"], case["language"], "document")
        self.assertEqual(rank(fields, vendors, case["org"])["action"], "create")
        incoming_name = fields["legal_name"]["raw"]
        legacy = dict(vendors[1], country="AT", address="Marktgasse 1, 5020 Salzburg",
                      identifiers=[])
        for row in (dict(legacy, name=incoming_name), dict(legacy, aliases=[incoming_name])):
            with self.subTest(row=row):
                result = rank(fields, [row], case["org"])
                self.assertEqual(result["action"], "review")
                self.assertEqual(result["ranked"][0]["id"], row["id"])
                self.assertIn("Seller name or alias already appears in the vendor catalog",
                              result["diagnostics"])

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

    def test_registry_identifier_comparison_uses_typed_keys(self):
        fields, _ = extract(
            ["Seller\nVAT ID: ATU 12345678\nVAT ID: atu12345678\nRegister: at:fn | 12345a"],
            "en", "document",
        )
        self.assertEqual(fields["vat_id"]["state"], "present")
        snapshots = [
            {"field": "vat_id", "value": "ATU12345678", "status": "ok"},
            {"field": "vat_id", "value": "ATU12345679", "status": "ok"},
            {"field": "vat_id", "value": "ATU1234567O", "status": "ok"},
            {"field": "register_id", "value": "AT:FN|12345A", "status": "ok"},
            {"field": "register_id", "value": "DE:AG-BREMEN:HRB|12345", "status": "ok"},
        ]
        self.assertEqual([obs["outcome"] for obs in corroborate(fields, snapshots)],
                         ["match", "conflict", "inconclusive", "match", "conflict"])
        invalid_fields, _ = extract(["Seller\nVAT ID: ATU1234567O"], "en", "document")
        self.assertEqual(corroborate(invalid_fields, snapshots[:1])[0]["outcome"], "inconclusive")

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
