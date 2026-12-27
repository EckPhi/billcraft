import json
import tempfile
import unittest
from datetime import UTC, datetime, timedelta
from http.client import IncompleteRead
from pathlib import Path

from vies_probe import MAX_LIVE, TEST_CASES, load_approved, probe_live, probe_test_service

NOW = datetime(2026, 12, 27, tzinfo=UTC)


def error(code):
    return 200, {"actionSucceed": False, "errorWrappers": [{"error": code}]}


class ViesProbeTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)
        self.ledger = self.directory / "ledger.json"

    def approved(self, suppliers, **extra):
        path = self.directory / "approved.json"
        path.write_text(json.dumps({"suppliers": suppliers} | extra))
        return load_approved(path)

    def live(self, queries, transport, now=NOW):
        return probe_live(queries, self.ledger, transport, clock=lambda: now)

    def test_official_test_service_reports_unexpected_answers(self):
        def transport(operation, query):
            self.assertEqual(operation, "check-vat-test-service")
            number = query["vatNumber"]
            if number in ("100", "200"):
                return 200, query | {"valid": number == "100"}
            return error(TEST_CASES[number][1])

        report = probe_test_service(transport, ["AT"])
        self.assertEqual((report["calls"], report["mismatches"]), (len(TEST_CASES), []))
        report = probe_test_service(lambda operation, query: (200, query | {"valid": True}), ["AT"])
        self.assertEqual(len(report["mismatches"]), len(TEST_CASES) - 1)

    def test_approved_list_is_bounded_and_explicit(self):
        queries = self.approved([{"vat_id": "GR 000000001", "legal_name": "Example"}], requester="ATU00000001")
        self.assertEqual(queries, [{"countryCode": "EL", "vatNumber": "000000001", "traderName": "Example",
                                    "requesterMemberStateCode": "AT", "requesterNumber": "U00000001"}])
        for suppliers in ([], [{"vat_id": "DE00000000O"}], [{"vat_id": "DE000000001", "iban": "x"}],
                          [{"vat_id": "DE000000001"}, {"vat_id": "DE 000000001"}],
                          [{"vat_id": "DE000000001", "legal_name": {"iban": "x"}}],
                          [{"vat_id": "DE000000001", "city": ["x"]}], [{"vat_id": 1}], ["vat_id"], "vat_id",
                          [{"vat_id": f"DE0000000{n:02}"} for n in range(MAX_LIVE + 1)]):
            with self.subTest(suppliers=suppliers), self.assertRaises(ValueError):
                self.approved(suppliers)

    def test_spanish_company_type_is_checked_sent_and_counted(self):
        supplier = {"vat_id": "ESB00000000", "legal_name": "Example SL", "company_type": "ES-3"}
        queries = self.approved([supplier])
        self.assertEqual(queries[0]["traderCompanyType"], "ES-3")
        report = self.live(queries, lambda operation, query: (200, query | {
            "valid": True, "traderNameMatch": "VALID", "traderCompanyTypeMatch": "INVALID"}))
        self.assertEqual(report["by_country"]["ES"]["traderCompanyTypeMatch_INVALID"], 1)
        for company_type in ("SL", "EL-3", "ES-0"):
            with self.subTest(company_type=company_type), self.assertRaises(ValueError):
                self.approved([supplier | {"company_type": company_type}])

    def test_approved_document_and_requester_types_are_checked(self):
        with self.assertRaises(ValueError):
            self.approved([{"vat_id": "DE000000001"}], requester={"vat_id": "ATU00000001"})
        path = self.directory / "approved.json"
        path.write_text("[]")
        with self.assertRaises(ValueError):
            load_approved(path)

    def test_live_report_is_aggregate_and_attempts_once_per_window(self):
        queries = self.approved([{"vat_id": "ATU00000001", "legal_name": "Secret GmbH"}, {"vat_id": "DE000000002"}],
                                requester="ATU00000009")
        sent = []

        def transport(operation, query):
            self.assertEqual(operation, "check-vat-number")
            sent.append(query)
            named = query["countryCode"] == "AT"
            return 200, {"countryCode": query["countryCode"], "vatNumber": query["vatNumber"], "valid": True,
                         "name": "Secret GmbH" if named else "---", "address": "---",
                         "requestIdentifier": "private-reference",
                         "traderNameMatch": "VALID" if named else "NOT_PROCESSED"}

        report = self.live(queries, transport)
        self.assertEqual(report["by_country"]["AT"]["name_returned"], 1)
        self.assertEqual(report["by_country"]["AT"]["traderNameMatch_VALID"], 1)
        self.assertEqual(report["by_country"]["AT"]["name_same"], 1)
        self.assertNotIn("name_returned", report["by_country"]["DE"])
        self.assertEqual(set(report["latency_ms_by_country"]), {"AT", "DE"})
        self.assertEqual(report["by_country"]["DE"]["reference_issued"], 1)
        for private in ("Secret", "00000001", "private-reference"):
            self.assertNotIn(private, json.dumps(report))
        self.assertEqual(self.live(queries, transport)["suppressed"], 2)
        self.assertEqual(len(sent), 2)
        self.live(queries, transport, NOW + timedelta(hours=24))
        self.assertEqual(len(sent), 4)

    def test_different_returned_name_is_counted_without_being_shown(self):
        queries = self.approved([{"vat_id": "ATU00000001", "legal_name": "Printed GmbH"}])
        report = self.live(queries, lambda operation, query: (
            200, {"countryCode": "AT", "vatNumber": "U00000001", "valid": True, "name": "Registered GmbH"}))
        self.assertEqual(report["by_country"]["AT"]["name_differs"], 1)
        self.assertNotIn("Registered", json.dumps(report))

    def test_second_run_with_the_same_ledger_is_refused(self):
        queries = self.approved([{"vat_id": "DE000000001"}])
        sent = []

        def transport(operation, query):
            sent.append(query)
            with self.assertRaisesRegex(RuntimeError, "already using"):
                self.live(queries, lambda *args: sent.append(args))
            return error("TIMEOUT")

        self.assertEqual(self.live(queries, transport)["attempted"], 1)
        self.assertEqual(len(sent), 1)
        self.assertEqual(self.live(queries, transport)["suppressed"], 1)

    def test_uncertain_attempt_still_counts_and_timeout_is_unavailable(self):
        queries = self.approved([{"vat_id": "DE000000001"}])

        def transport(operation, query):
            self.assertIn("DE000000001", json.loads(self.ledger.read_text()))
            raise TimeoutError

        self.assertEqual(self.live(queries, transport)["by_country"]["DE"]["unavailable"], 1)
        self.assertEqual(self.live(queries, transport)["suppressed"], 1)

    def test_truncated_reply_is_unavailable_and_the_batch_continues(self):
        queries = self.approved([{"vat_id": "DE000000001"}, {"vat_id": "ATU00000001"}])

        def transport(operation, query):
            if query["countryCode"] == "DE":
                raise IncompleteRead(b"{")
            return 200, query | {"valid": True}

        report = self.live(queries, transport)
        self.assertEqual(report["by_country"]["DE"], {"unavailable": 1, "reason_transport_error": 1})
        self.assertEqual(report["by_country"]["AT"]["valid"], 1)

    def test_stops_after_service_wide_refusal(self):
        queries = self.approved([{"vat_id": "DE000000001"}, {"vat_id": "ATU00000001"}])
        for reply in (error("IP_BLOCKED"), (403, {})):
            with self.subTest(reply=reply):
                self.ledger.unlink(missing_ok=True)
                report = self.live(queries, lambda operation, query, reply=reply: reply)
                self.assertTrue(report["stopped"])
                self.assertEqual(report["attempted"], 1)

    def test_national_limit_skips_only_that_country(self):
        queries = self.approved([{"vat_id": "DE000000001"}, {"vat_id": "DE000000002"}, {"vat_id": "ATU00000001"}])
        report = self.live(queries, lambda operation, query: error("MS_UNAVAILABLE"))
        self.assertEqual((report["attempted"], report["skipped_paused"]), (2, 1))


if __name__ == "__main__":
    unittest.main()
