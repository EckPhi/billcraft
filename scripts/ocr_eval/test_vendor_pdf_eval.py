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

    def test_printed_register_is_normalized_from_the_anchored_court(self):
        for court, expected_links in (("Bremen", 1), ("Hamburg", 0)):
            with self.subTest(court=court):
                raw = "HRB 00100"
                quote = f"Amtsgericht {court}, {raw}"
                for record in (self.manifest, self.predictions):
                    record["cases"][0]["observations"][1].update(raw=raw, quote=quote)
                self.measurements[0]["text"]["text"] = (
                    f"Käufer: Kunde GmbH\fVerkäufer: Weser GmbH\n{quote}"
                )
                state = "present" if expected_links else "unsupported"
                self.manifest["cases"][0]["fields"]["register_id"] = {"state": state, "raw": raw}
                result = self.scores()
                self.assertEqual(result["matching"]["correct_links"], expected_links)
                self.assertEqual(result["field/register_id"]["state_correct"], 1)
                self.assertEqual(result["evidence"]["seller_correct"], 2)

    def test_austrian_register_retains_leading_zeros_and_suffix(self):
        raw = "FN 00100 A"
        quote = f"Firmenbuchnummer: {raw}"
        for record in (self.manifest, self.predictions):
            record["cases"][0]["observations"][1].update(raw=raw, quote=quote)
        self.manifest["cases"][0]["fields"]["register_id"].update(raw=raw)
        self.manifest["catalog"]["org"][0]["identifiers"] = [["register_id", "AT", "AT:FN", "00100a"]]
        self.measurements[0]["text"]["text"] = f"Käufer: Kunde GmbH\fVerkäufer: Weser GmbH\n{quote}"
        self.assertEqual(self.scores()["matching"]["correct_links"], 1)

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

    def test_tighter_quote_still_scores_the_same_occurrence(self):
        self.predictions["cases"][0]["observations"][0]["quote"] = "Weser GmbH"
        self.assertEqual(self.scores()["evidence"]["seller_correct"], 2)

    def test_repeated_name_on_one_page_uses_surrounding_context(self):
        seller = self.manifest["cases"][0]["observations"][0]
        portal = seller | {"role": "portal", "quote": "Portal: Weser GmbH"}
        self.manifest["cases"][0]["observations"].append(portal)
        self.measurements[0]["text"]["text"] += "\nPortal: Weser GmbH"
        predicted = self.predictions["cases"][0]["observations"]
        predicted.append(portal.copy())
        self.assertEqual(self.scores()["evidence"]["party_correct"], 4)

        predicted[0]["quote"] = "Weser GmbH"
        ambiguous = self.scores()["evidence"]
        self.assertEqual(ambiguous["page_supported"], 4)
        self.assertEqual(ambiguous["ambiguous_occurrences"], 1)
        self.assertEqual(ambiguous["seller_correct"], 1)

        predicted.pop()
        predicted[0]["quote"] = portal["quote"]
        self.assertEqual(self.scores()["evidence"]["seller_correct"], 1)

    def test_partial_text_does_not_establish_absence(self):
        text = self.measurements[0]["text"]
        text.update(status="partial", unread_pages=1, text="Käufer: Kunde GmbH")
        self.predictions["cases"][0]["observations"] = self.predictions["cases"][0]["observations"][2:]
        result = self.scores()
        self.assertEqual(result["evidence"]["readable_expected_links"], 0)
        self.assertEqual(result["field/vat_id"]["state_correct"], 0)
        self.assertEqual(result["matching"]["missed_links"], 1)

    def test_empty_ocr_is_unreadable_despite_complete_page_attempts(self):
        case = self.manifest["cases"][0]
        case.update(page_count=1, observations=[])
        self.predictions["cases"][0]["observations"] = []
        self.measurements[0]["text"].update(status="empty", pages=1, text="")
        result = self.scores()
        self.assertEqual(result["evidence"]["incomplete_cases"], 0)
        self.assertEqual(result["evidence"]["no_usable_text_cases"], 1)
        self.assertEqual(result["evidence"]["readable_expected_links"], 0)
        self.assertEqual(result["matching"]["expected_links"], 1)
        self.assertEqual(result["matching"]["missed_links"], 1)
        self.assertEqual(result["field/vat_id"]["state_correct"], 0)
        case["fields"]["vat_id"] = {"state": "unreadable"}
        self.assertEqual(self.scores()["field/vat_id"]["state_correct"], 1)

    def test_rejects_unknown_gold_action_and_invalid_link_targets(self):
        case = self.manifest["cases"][0]
        for gold, reason in (
            ({"action": "lnik"}, "Unknown gold action"),
            ({"action": "link"}, "Gold link target None"),
            ({"action": "link", "id": "missing"}, "Gold link target 'missing'"),
        ):
            with self.subTest(gold=gold):
                case["gold"] = gold
                with self.assertRaisesRegex(ValueError, f"invoice: {reason}"):
                    self.scores()

        case["gold"] = {"action": "link", "id": "vendor"}
        self.manifest["catalog"]["org"][0]["org"] = "other"
        with self.assertRaisesRegex(ValueError, "invoice: Gold link target 'vendor'"):
            self.scores()

    def test_rejects_mismatched_hash_and_missing_cases(self):
        self.measurements[0]["sha256"] = "wrong-hash"
        with self.assertRaisesRegex(ValueError, "PDF checksum"):
            self.scores()
        self.predictions["cases"].clear()
        with self.assertRaisesRegex(ValueError, "same cases"):
            self.scores()
