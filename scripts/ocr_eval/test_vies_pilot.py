import json
import unittest
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from pathlib import Path

from vendor_matching import extract
from vies_pilot import (
    FORMATS,
    WINDOW,
    Pilot,
    build_query,
    freshness,
    interpret_reply,
    replay,
    vat_parts,
)

FIXTURE = Path(__file__).resolve().parents[2] / "tests/fixtures/vies-pilot/replay.json"
NOW = datetime(2026, 12, 21, tzinfo=timezone.utc)
QUERY = {"countryCode": "AT", "vatNumber": "U00000001"}
VALID = QUERY | {"valid": True}


class ViesPilotTests(unittest.TestCase):
    def fields(self, lines):
        fields, _ = extract(["Seller\n" + lines], "en", "test")
        return fields

    def test_normalization_preserves_digits_and_refuses_ocr_guesses(self):
        self.assertEqual(vat_parts("at\u00a0u0000 0001"), ("AT", "U00000001"))
        self.assertEqual(vat_parts("DE000 000 001"), ("DE", "000000001"))
        for raw in ("ATU000000O1", "ATU000000１", "ATU000001", "001234567",
                    "DE000-000-001", "DE000\n000001", "ES000000000", "GB000000000"):
            with self.subTest(raw=raw):
                self.assertIsNone(vat_parts(raw))

    def test_accepts_official_structures_for_every_vies_code(self):
        examples = {
            "AT": ["U00000000"], "BE": ["0000000000", "1000000000"], "BG": ["000000000", "0000000000"],
            "CY": ["00000000L"], "CZ": ["00000000", "000000000", "0000000000"], "DE": ["000000000"],
            "DK": ["00000000"], "EE": ["000000000"], "EL": ["000000000"], "ES": ["X0000000X", "X00000000", "00000000X"],
            "FI": ["00000000"], "FR": ["XX000000000", "00000000000"], "HR": ["00000000000"], "HU": ["00000000"],
            "IE": ["0S00000L", "0+00000L", "0000000LL"], "IT": ["00000000000"], "LT": ["000000000", "000000000000"],
            "LU": ["00000000"], "LV": ["00000000000"], "MT": ["00000000"], "NL": ["000000000B00"],
            "PL": ["0000000000"], "PT": ["000000000"], "RO": ["00", "0000000000"], "SE": ["000000000000"],
            "SI": ["00000000"], "SK": ["0000000000"], "XI": ["000000000", "000000000000", "GD000", "HA000"],
        }
        self.assertEqual(set(examples), set(FORMATS))
        for country, numbers in examples.items():
            for number in numbers:
                with self.subTest(country=country, number=number):
                    self.assertEqual(vat_parts(country + number), (country, number))
                    self.assertIsNone(vat_parts(country + number + "00000000000"))
        for raw in ("BE000000000", "BE2000000000", "RO0", "MT0000000", "DK0000000O",
                    "NLAAAAAAAAAAAA", "NL00000000OB00", "NL000000000800"):
            with self.subTest(raw=raw):
                self.assertIsNone(vat_parts(raw))

    def test_service_code_aliases_keep_the_printed_value(self):
        fields = self.fields("Country: GR\nVAT ID: GR 000000000")
        self.assertEqual(build_query(fields), {"countryCode": "EL", "vatNumber": "000000000"})
        self.assertEqual(fields["vat_id"]["raw"], "GR 000000000")
        self.assertEqual(build_query(self.fields("Country: GB\nVAT ID: XI000000000")),
                         {"countryCode": "XI", "vatNumber": "000000000"})
        self.assertIsNone(build_query(self.fields("Country: XI\nVAT ID: GB000000000")))
        self.assertIsNone(build_query(self.fields("Country: GB\nVAT ID: EL000000000")))

    def test_requires_seller_evidence_and_unambiguous_country(self):
        for lines in ("Country: AT\nCountry: DE\nVAT ID: ATU00000001",
                      "VAT ID: ATU00000001\nVAT ID: DE000000001",
                      "Buyer\nVAT ID: ATU00000001"):
            with self.subTest(lines=lines):
                self.assertIsNone(build_query(self.fields(lines)))
        fields = self.fields("VAT ID: ATU00000001")
        del fields["vat_id"]["quote"]
        self.assertIsNone(build_query(fields))

    def test_massaged_catalog_value_cannot_replace_document_evidence(self):
        fields = self.fields("VAT ID: ATU000000O1")
        fields["vat_id"]["match_value"] = "ATU00000001"
        self.assertIsNone(build_query(fields))

    def test_request_contains_only_enabled_vat_and_match_fields(self):
        fields = self.fields("VAT ID: ATU00000001\nLegal name: Example KG\nAddress: Street 2")
        fields["street"] = fields["address"]
        self.assertEqual(build_query(fields), QUERY)
        self.assertEqual(build_query(fields, requester="DE000000001", match_fields=("street",)),
                         QUERY | {"traderStreet": "Street 2", "requesterMemberStateCode": "DE",
                                  "requesterNumber": "000000001"})
        with self.assertRaises(ValueError):
            build_query(fields, requester="DE")

    def test_reply_must_be_conclusive_before_validity_is_read(self):
        cases = [
            (200, VALID | {"valid": False}, "invalid", None),
            (200, VALID | {"valid": "false"}, "inconclusive", "missing_validity"),
            (200, VALID | {"vatNumber": "U00000002"}, "inconclusive", "response_identifier_mismatch"),
            (200, VALID | {"actionSucceed": False}, "inconclusive", "request_error"),
            (200, VALID | {"errorWrappers": [{"error": "MS_MAX_CONCURRENT_REQ"}]}, "unavailable",
             "MS_MAX_CONCURRENT_REQ"),
            (200, VALID | {"errorWrappers": [{"error": "GLOBAL_MAX_CONCURRENT_REQ"}]}, "unavailable",
             "GLOBAL_MAX_CONCURRENT_REQ"),
            (400, {}, "inconclusive", "request_error"),
            (500, None, "unavailable", "http_500"),
            (429, VALID, "unavailable", "http_429"),
        ]
        for status, payload, outcome, reason in cases:
            with self.subTest(status=status, payload=payload):
                self.assertEqual(interpret_reply(QUERY, status, payload)[:2], (outcome, reason))

    def test_official_synthetic_valid_and_invalid_response_shapes(self):
        for number, valid in (("100", True), ("200", False)):
            with self.subTest(number=number):
                query = {"countryCode": "AT", "vatNumber": number}
                reply = query | {"requestDate": "2026-12-21T20:13:59Z", "valid": valid,
                                 "requestIdentifier": ""}
                expected = "valid" if valid else "invalid"
                self.assertEqual(interpret_reply(query, 200, reply), (expected, None, None))
                self.assertIsNone(vat_parts("AT" + number))

    def test_official_error_codes_never_become_an_invalid_vat(self):
        cases = {
            "INVALID_INPUT": ("inconclusive", None), "INVALID_REQUESTER_INFO": ("inconclusive", None),
            "SERVICE_UNAVAILABLE": ("unavailable", "global"), "MS_UNAVAILABLE": ("unavailable", "country"),
            "TIMEOUT": ("unavailable", None), "VAT_BLOCKED": ("unavailable", None),
            "IP_BLOCKED": ("unavailable", "global"), "SERVER_BUSY": ("unavailable", "global"),
            "GLOBAL_MAX_CONCURRENT_REQ": ("unavailable", "global"),
            "GLOBAL_MAX_CONCURRENT_REQ_TIME": ("unavailable", "global"),
            "MS_MAX_CONCURRENT_REQ": ("unavailable", "country"),
            "MS_MAX_CONCURRENT_REQ_TIME": ("unavailable", "country"),
        }
        for code, (outcome, scope) in cases.items():
            with self.subTest(code=code):
                reply = {"actionSucceed": False, "errorWrappers": [{"error": code}]}
                self.assertEqual(interpret_reply(QUERY, 200, reply), (outcome, code, scope))

    def test_spanish_identity_needs_submitted_fields(self):
        fields = self.fields("VAT ID: ESX0000000X\nLegal name: Example SL")
        query = {"countryCode": "ES", "vatNumber": "X0000000X", "valid": True, "name": "---"}
        plain = Pilot(lambda sent, timeout: (200, query), clock=lambda: NOW)
        self.assertEqual(plain.check("org-a", "r1", fields, None)["identity"]["legal_name"], "inconclusive")
        matched = Pilot(lambda sent, timeout: (200, query | {"traderNameMatch": "VALID"}), clock=lambda: NOW)
        self.assertEqual(matched.check("org-a", "r1", fields, None, match_fields=("legal_name",))
                         ["identity"]["legal_name"], "match")

    def test_identity_matches_only_fields_actually_checked(self):
        fields = self.fields("VAT ID: ATU00000001\nLegal name: Example KG\nAddress: Street 2")
        fields["street"] = fields["address"]
        payload = VALID | {"traderName": "Example KG", "name": "Example KG",
                           "traderNameMatch": "NOT_PROCESSED", "traderStreetMatch": "VALID",
                           "traderCityMatch": "INVALID", "address": "N/A"}
        pilot = Pilot(lambda query, timeout: (200, payload), clock=lambda: NOW)
        decision = pilot.check("org-a", "r1", fields, "2024-01-01",
                               match_fields=("legal_name", "street"))
        self.assertEqual(decision["vat_validity"], "valid")
        self.assertEqual(decision["identity"], {"legal_name": "inconclusive", "street": "match",
                                               "postal_code": "inconclusive", "city": "inconclusive",
                                               "address": "inconclusive"})
        self.assertNotIn("name", decision)

    def test_partial_address_requires_comparable_fields(self):
        fields = self.fields("VAT ID: ATU00000001\nAddress: Main Street 2")
        fields["street"] = fields["address"]
        payload = VALID | {"address": "Main Street 2, 1010 Vienna", "traderStreetMatch": "INVALID"}
        pilot = Pilot(lambda query, timeout: (200, payload), clock=lambda: NOW)
        decision = pilot.check("org-a", "r1", fields, None, match_fields=("street",))
        self.assertEqual(decision["identity"]["address"], "inconclusive")
        self.assertEqual(decision["identity"]["street"], "conflict")

    def test_explicit_mismatch_leaves_vat_valid(self):
        fields = self.fields("VAT ID: ATU00000001\nLegal name: Example KG")
        payload = VALID | {"traderNameMatch": "INVALID", "requestIdentifier": "unexpected"}
        pilot = Pilot(lambda query, timeout: (200, payload), clock=lambda: NOW)
        result = pilot.check("org-a", "r1", fields, "2024-01-01", match_fields=("legal_name",))
        self.assertEqual(result["vat_validity"], "valid")
        self.assertEqual(result["identity"]["legal_name"], "conflict")
        self.assertNotIn("request_reference", result)

    def test_concurrent_repeats_are_cached_and_organizations_do_not_share(self):
        fields = self.fields("VAT ID: ATU00000001")
        calls = []

        def transport(query, timeout):
            calls.append(query)
            return 200, VALID

        pilot = Pilot(transport, clock=lambda: NOW)
        with ThreadPoolExecutor(max_workers=4) as pool:
            outcomes = list(pool.map(lambda rev: pilot.check("org-a", str(rev), fields, None), range(1, 5)))
        self.assertEqual(len(calls), 1)
        self.assertCountEqual([row["disposition"] for row in outcomes],
                              ["attempted", "cache_hit", "cache_hit", "cache_hit"])
        different_org = pilot.check("org-b", "r1", fields, None)
        self.assertEqual(different_org["reason"], "repeat_suppressed")
        self.assertNotIn("checked_at", different_org)
        self.assertEqual(len(calls), 1)

    def test_result_keeps_original_evidence_after_in_place_correction(self):
        fields = self.fields("VAT ID: ATU00000001\nLegal name: Original KG")
        fields["vat_id"]["region"] = [10, 20, 30, 40]
        payload = VALID | {"name": "Original KG"}
        pilot = Pilot(lambda query, timeout: (200, payload), clock=lambda: NOW)
        decision = pilot.check("org-a", "r1", fields, None)

        fields["vat_id"]["raw"] = "ATU00000002"
        fields["vat_id"]["region"][0] = 50
        fields["legal_name"]["raw"] = "Corrected KG"

        self.assertEqual(decision["evidence_revision"], "r1")
        self.assertEqual(decision["normalized_vat"], "ATU00000001")
        self.assertEqual(decision["vat_evidence"]["raw"], "ATU00000001")
        self.assertEqual(decision["vat_evidence"]["region"], [10, 20, 30, 40])
        self.assertEqual(decision["identity_evidence"]["legal_name"]["raw"], "Original KG")
        self.assertEqual(decision["identity"]["legal_name"], "match")

    def test_correction_uses_new_value_and_requires_new_request(self):
        fields = self.fields("VAT ID: ATU00000001\nLegal name: OCR Value")
        corrected = self.fields("VAT ID: ATU00000001\nLegal name: Corrected Value")
        pilot = Pilot(lambda query, timeout: (200, VALID | {"traderNameMatch": "VALID"}),
                      clock=lambda: NOW)
        first = pilot.check("org-a", "r1", fields, None, match_fields=("legal_name",))
        second = pilot.check("org-a", "r2", corrected, None, match_fields=("legal_name",))
        self.assertEqual(first["identity"]["legal_name"], "match")
        self.assertEqual(second["reason"], "repeat_suppressed")
        self.assertEqual(second["identity_evidence"]["legal_name"]["raw"], "Corrected Value")
        self.assertEqual(second["identity"]["legal_name"], "unavailable")
        self.assertEqual(freshness(NOW, "r1", "r2", NOW), "stale")
        self.assertEqual(freshness(NOW, "r1", "r1", NOW + WINDOW), "stale")

    def test_replay_exercises_end_to_end_advisory_states(self):
        cases = json.loads(FIXTURE.read_text())["cases"]
        report = replay(cases)
        self.assertEqual(report, replay(cases))
        rows = {row["id"]: row for row in report["cases"]}
        first = rows["austrian-identity-agrees"]
        self.assertEqual(first["vat_evidence"]["raw"], "AT U00000001")
        self.assertEqual(first["identity"]["address"], "match")
        self.assertEqual(first["request_reference"], "synthetic-reference-1")
        self.assertNotEqual(first["invoice_date"], first["service_date"][:10])
        self.assertEqual(rows["repeat-invoice-with-different-name"]["identity"]["legal_name"], "differs")
        self.assertEqual(rows["german-identity-withheld"]["identity"]["legal_name"], "inconclusive")
        self.assertEqual(rows["negative-registration"]["vat_validity"], "invalid")
        self.assertEqual(rows["national-backend-outage"]["vat_validity"], "unavailable")
        self.assertEqual(rows["lookup-timeout"]["reason"], "timeout")
        self.assertEqual(rows["rate-limit"]["reason"], "http_429")
        self.assertEqual(rows["stale-during-cooldown"]["freshness"], "stale")
        self.assertEqual(rows["greek-prefix-timeslot-limit"]["vat_validity"], "unavailable")
        self.assertEqual(rows["greek-prefix-timeslot-limit"]["vat_evidence"]["raw"], "GR 000000001")
        self.assertEqual(rows["spanish-name-confirmed"]["identity"]["legal_name"], "match")
        self.assertEqual(rows["input-rejected"]["vat_validity"], "inconclusive")
        austria = report["by_country"]["AT"]
        self.assertEqual(austria["upstream"]["attempted"], 4)
        self.assertNotIn("legal_name_differs", austria["upstream"])
        self.assertEqual(austria["invoice_decisions"]["cache_hit"], 1)
        self.assertEqual(austria["invoice_decisions"]["legal_name_differs"], 1)
        self.assertNotIn("legal_name_conflict", austria["invoice_decisions"])
        self.assertEqual(austria["invoice_decisions"]["freshness_stale"], 1)
        self.assertEqual(report["by_country"]["DE"]["upstream"]["attempted"], 2)
        skipped = report["by_country"]["no_observation"]
        self.assertEqual(skipped["invoice_decisions"]["skipped"], 3)
        self.assertEqual(skipped["upstream"], {})


if __name__ == "__main__":
    unittest.main()
