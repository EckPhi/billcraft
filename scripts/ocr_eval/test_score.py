import unittest

from score import score_case, validate_records


class ScoreTests(unittest.TestCase):
    def test_wrong_value_counts_as_false_positive_and_false_negative(self):
        result = score_case({"fields": {"amount": 7.1}}, {"fields": {"amount": 221.0}})
        self.assertEqual((result["tp"], result["fp"], result["fn"]), (0, 1, 1))

    def test_absence_and_unscorable_are_different(self):
        result = score_case(
            {"fields": {"vendor": None}, "unscorable": ["date"]},
            {"fields": {"vendor": "Amazon", "date": "2026-01-01"}},
        )
        self.assertEqual((result["tp"], result["fp"], result["fn"]), (0, 1, 0))
        self.assertEqual(result["unscored_predictions"], ["date"])

    def test_text_errors_preserve_digits_and_umlauts_but_ignore_spacing(self):
        result = score_case(
            {"fields": {}, "text": "Müller 12,48 EUR"},
            {"fields": {}, "text": "Muller\n12,49  EUR"},
        )
        self.assertEqual(result["character_errors"], 2)
        self.assertEqual(result["word_errors"], 2)

    def test_missing_text_is_scored_as_deletions(self):
        result = score_case({"fields": {}, "text": "invoice total"}, {"fields": {}})
        self.assertEqual(result["cer"], 1)
        self.assertEqual(result["wer"], 1)

    def test_no_reference_text_does_not_claim_zero_error(self):
        result = score_case({"fields": {"currency": "EUR"}}, {"fields": {"currency": "EUR"}})
        self.assertIsNone(result["cer"])
        self.assertEqual(result["tp"], 1)

    def test_numeric_probe_is_not_confused_with_field_accuracy(self):
        result = score_case(
            {"fields": {}, "text_probes": ["7,10", "44,44"]},
            {"fields": {}, "text": "SUMME 7,10 EUR"},
        )
        self.assertEqual(result["text_probes"], {"7,10": True, "44,44": False})
        self.assertIsNone(result["cer"])

    def test_partial_run_lists_missing_repeats(self):
        missing = validate_records(
            {"a": {"sha256": "expected"}},
            [{"id": "a", "repeat": 0, "sha256": "expected"}],
        )
        self.assertEqual(missing, [("a", 1), ("a", 2)])

    def test_changed_input_cannot_be_scored_as_frozen_corpus(self):
        with self.assertRaises(ValueError):
            validate_records(
                {"a": {"sha256": "expected"}},
                [{"id": "a", "repeat": 0, "sha256": "changed"}],
            )


if __name__ == "__main__":
    unittest.main()
