import copy
import unittest

from vendor_matching import FIELDS
from vendor_pdf_eval import evaluate


class VendorPdfEvaluationTest(unittest.TestCase):
    def setUp(self):
        observations = [
            {"role": "seller", "field": "legal_name", "page": 2,
             "raw": "Weser GmbH", "quote": "Verkäufer: Weser GmbH"},
            {"role": "seller", "field": "register_id", "page": 2,
             "raw": "DE:AG-BREMEN:HRB|00100", "quote": "Register: DE:AG-BREMEN:HRB|00100"},
            {"role": "buyer", "field": "legal_name", "page": 1,
             "raw": "Kunde GmbH", "quote": "Käufer: Kunde GmbH"},
        ]
        vendor = {
            "id": "vendor", "org": "org", "name": "Weser GmbH", "aliases": [],
            "address": "", "country": "DE", "domains": [],
            "identifiers": [["register_id", "DE", "DE:AG-BREMEN:HRB", "00100"]],
        }
        case = {
            "id": "invoice", "sha256": "fixture-hash", "page_count": 2,
            "org": "org", "language": "de", "scenario": "marketplace",
            "intake": {"name": "Marketplace"}, "gold": {"action": "link", "id": "vendor"},
            "fields": dict.fromkeys(FIELDS, {"state": "missing"}),
            "observations": observations,
        }
        for claim in observations[:2]:
            case["fields"][claim["field"]] = {"state": "present", "raw": claim["raw"]}
        self.manifest = {"cases": [case], "catalog": {"org": [vendor]}}
        self.predictions = {"cases": [{
            "id": "invoice", "sha256": "fixture-hash", "observations": copy.deepcopy(observations)
        }]}
        self.measurements = [{
            "id": "invoice", "sha256": "fixture-hash", "repeat": 0,
            "text": {
                "pages": 2, "unread_pages": 0, "status": "extracted",
                "text": "Käufer: Kunde GmbH\fVerkäufer:  Weser GmbH\nRegister: DE:AG-BREMEN:HRB|00100",
            },
        }]

    def scores(self):
        slices, _ = evaluate(self.manifest, self.predictions, self.measurements, repeat=0)
        self.assertEqual(slices["overall"], slices["language/de/scenario/marketplace"])
        return slices["overall"]

    def test_correct_role_and_paginated_evidence(self):
        result = self.scores()
        self.assertEqual(result["matching"]["correct_links"], 1)
        self.assertEqual(result["legacy"]["duplicate_create_proposals"], 1)
        self.assertEqual(result["evidence"]["party_correct"], 3)
        self.assertEqual(result["field/register_id"]["value_correct"], 1)

    def test_wrong_page_prevents_link_recommendation(self):
        self.predictions["cases"][0]["observations"][1]["page"] = 1
        result = self.scores()
        self.assertEqual(result["evidence"]["page_unsupported"], 1)
        self.assertEqual(result["matching"]["missed_links"], 1)
        self.assertEqual(result["matching"]["abstentions"], 1)

    def test_wrong_role_with_literal_support_is_a_role_error(self):
        self.predictions["cases"][0]["observations"][2]["role"] = "seller"
        result = self.scores()
        self.assertEqual(result["evidence"]["party_correct"], 2)
        self.assertEqual(result["evidence"]["seller_predicted"], 3)
        self.assertEqual(result["matching"]["abstentions"], 1)

    def test_partial_text_does_not_establish_absence(self):
        text = self.measurements[0]["text"]
        text.update(status="partial", unread_pages=1, text="Käufer: Kunde GmbH")
        self.predictions["cases"][0]["observations"] = self.predictions["cases"][0]["observations"][2:]
        result = self.scores()
        self.assertEqual(result["evidence"]["readable_expected_links"], 0)
        self.assertEqual(result["field/vat_id"]["state_correct"], 0)
        self.assertEqual(result["matching"]["missed_links"], 1)

    def test_rejects_mismatched_hash_and_missing_cases(self):
        self.measurements[0]["sha256"] = "wrong-hash"
        with self.assertRaisesRegex(ValueError, "PDF checksum"):
            self.scores()
        self.predictions["cases"].clear()
        with self.assertRaisesRegex(ValueError, "same cases"):
            self.scores()
