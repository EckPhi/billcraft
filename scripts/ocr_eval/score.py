"""Score normalized predictions; never treat an omitted run as a successful extraction."""

import argparse
import json
import unicodedata
from pathlib import Path


def normalized(text):
    return " ".join(unicodedata.normalize("NFC", text).split())


def distance(expected, actual):
    previous = list(range(len(actual) + 1))
    for i, left in enumerate(expected, 1):
        current = [i]
        for j, right in enumerate(actual, 1):
            current.append(min(current[-1] + 1, previous[j] + 1, previous[j - 1] + (left != right)))
        previous = current
    return previous[-1]


def score_case(reference, prediction):
    fields = prediction["fields"]
    tp = fp = fn = 0
    failures = {}
    for name, expected in reference["fields"].items():
        actual = fields.get(name)
        if actual == expected and expected is not None:
            tp += 1
        elif actual != expected:
            fp += actual is not None
            fn += expected is not None
            failures[name] = {"expected": expected, "actual": actual}
    result = {
        "tp": tp,
        "fp": fp,
        "fn": fn,
        "failures": failures,
        "unscored_predictions": [
            name for name in reference.get("unscorable", []) if fields.get(name) is not None
        ],
        "cer": None,
        "wer": None,
        "text_probes": {
            probe: probe in (prediction.get("text") or "")
            for probe in reference.get("text_probes", [])
        },
    }
    if reference.get("text"):
        expected = normalized(reference["text"])
        actual = normalized(prediction.get("text") or "")
        character_errors = distance(expected, actual)
        word_errors = distance(expected.split(), actual.split())
        result.update(
            character_errors=character_errors,
            reference_characters=len(expected),
            word_errors=word_errors,
            reference_words=len(expected.split()),
            cer=character_errors / len(expected),
            wer=word_errors / len(expected.split()),
        )
    return result


def validate_records(references, records):
    expected = {(name, repeat) for name in references for repeat in range(3)}
    seen = set()
    for record in records:
        key = (record["id"], record["repeat"])
        if key in seen or key not in expected:
            raise ValueError(f"Duplicate or unexpected measurement: {key}")
        if record["sha256"] != references[record["id"]]["sha256"]:
            raise ValueError(f"Fixture checksum changed: {record['id']}")
        seen.add(key)
    return sorted(expected - seen)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("results", type=Path)
    args = parser.parse_args()
    references = {case["id"]: case for case in json.loads(args.manifest.read_text())["cases"]}
    records = json.loads(args.results.read_text())
    missing = validate_records(references, records)
    scored = []
    for record in records:
        reference = references[record["id"]]
        scored.append(
            {
                "id": record["id"],
                "repeat": record["repeat"],
                "sha256": record["sha256"],
                "text": score_case(
                    {
                        "fields": {},
                        "text": reference.get("text"),
                        "text_probes": reference.get("text_probes", []),
                    },
                    {"fields": {}, "text": record["text"]["text"]},
                ),
                "scan": score_case(
                    {"fields": reference["fields"], "unscorable": reference.get("unscorable", [])},
                    {"fields": record["scan"]["fields"]},
                ),
                "text_ms": record["text_ms"],
                "scan_ms": record["scan_ms"],
                "text_status": record["text"]["status"],
            }
        )
    print(
        json.dumps({"missing_runs": missing, "measurements": scored}, indent=2, ensure_ascii=False)
    )
    if missing:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
