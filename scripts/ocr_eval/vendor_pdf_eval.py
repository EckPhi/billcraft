"""Score structured invoice claims against a frozen, locally held PDF corpus."""

import argparse
import hashlib
import json
from collections import Counter, defaultdict
from pathlib import Path

from score import normalized
from vendor_matching import (
    FIELDS,
    comparison_key,
    legacy,
    rank,
    score_proposal,
    seller_fields,
)

PARTY_ROLES = {"seller", "buyer", "marketplace", "payment_recipient", "portal"}
FIELD_STATES = {"present", "missing", "unreadable", "unsupported", "conflict"}


def index_cases(cases):
    indexed = {}
    for case in cases:
        key = case["id"]
        if key in indexed:
            raise ValueError(f"Duplicate case: {key}")
        indexed[key] = case
    return indexed


def checked_occurrence(claim, page_count):
    page = claim["page"]
    if (
        claim["role"] not in PARTY_ROLES
        or claim["field"] not in FIELDS
        or type(page) is not int
        or not 1 <= page <= page_count
        or not normalized(claim["raw"])
        or normalized(claim["raw"]) not in normalized(claim["quote"])
    ):
        raise ValueError("Invalid party claim or page anchor")
    return claim["field"], page, normalized(claim["quote"]), normalized(claim["raw"])


def outcomes(fields, reference):
    result = {}
    for field in FIELDS:
        actual, expected = fields[field], reference[field]
        if expected["state"] not in FIELD_STATES:
            raise ValueError(f"Invalid reference state for {field}")
        state_match = actual["state"] == expected["state"]
        value_match = state_match and expected["state"] == "present" and (
            comparison_key(field, expected["raw"]) or normalized(expected["raw"])
        ) == (
            comparison_key(field, actual["raw"]) or normalized(actual["raw"])
        )
        result[field] = {
            "fields": 1,
            "state_correct": state_match,
            "expected_present": expected["state"] == "present",
            "predicted_present": actual["state"] == "present",
            "value_correct": value_match,
        }
    return result


def compare_case(case, prediction, text, vendors):
    page_count = case["page_count"]
    if type(page_count) is not int or page_count < 1:
        raise ValueError("Invalid reference page count")
    pages = text["text"].split("\f")
    if len(pages) > page_count:
        raise ValueError("More extracted pages than reference pages")
    if text["pages"] != page_count and text["status"] in {"extracted", "empty"}:
        raise ValueError("Complete extraction has a different page count")
    complete = (
        text["status"] in {"extracted", "empty"}
        and text["unread_pages"] == 0
        and len(pages) == page_count
    )
    gold_roles = {
        (checked_occurrence(claim, page_count), claim["role"])
        for claim in case["observations"]
    }
    predicted_roles = set()
    observations = []
    unsupported = set()
    for claim in prediction["observations"]:
        key = checked_occurrence(claim, page_count)
        role_key = (key, claim["role"])
        if role_key in predicted_roles:
            raise ValueError("Duplicate party observation")
        predicted_roles.add(role_key)
        page = claim["page"]
        if page > len(pages) or normalized(claim["quote"]) not in normalized(pages[page - 1]):
            unsupported.add(role_key)
            continue
        observations.append(claim | {"state": "present"})

    # Multiple role assignments for the same source occurrence need review.
    roles_by_location = defaultdict(set)
    for anchor, role in predicted_roles:
        roles_by_location[anchor].add(role)

    fields = seller_fields(observations, absent="missing" if complete else "unreadable")
    for field, state in prediction.get("field_states", {}).items():
        if field not in FIELDS or state not in {"unreadable", "unsupported"}:
            raise ValueError("Invalid explicit seller field state")
        if fields[field]["state"] in {"present", "conflict"}:
            raise ValueError("Explicit seller field state contradicts sourced observations")
        fields[field] = {"state": state}
    proposal = rank(fields, vendors, case["org"])
    if (
        any(role == "seller" for _, role in unsupported)
        or any("seller" in roles and len(roles) > 1 for roles in roles_by_location.values())
        or (proposal["action"] == "create" and not complete)
    ):
        proposal = {"action": "review", "ranked": proposal["ranked"]}
    comparison = {
        "party_expected": len(gold_roles),
        "party_predicted": len(predicted_roles),
        "party_correct": len((predicted_roles - unsupported) & gold_roles),
        "seller_expected": sum(role == "seller" for _, role in gold_roles),
        "seller_predicted": sum(role == "seller" for _, role in predicted_roles),
        "seller_correct": sum(
            role == "seller" for _, role in (predicted_roles - unsupported) & gold_roles
        ),
        "seller_page_supported": sum(claim["role"] == "seller" for claim in observations),
        "page_supported": len(observations),
        "page_unsupported": len(unsupported),
        "incomplete_cases": not complete,
        "readable_expected_links": complete and case["gold"]["action"] == "link",
        "readable_top3_links": complete and case["gold"]["action"] == "link"
        and case["gold"]["id"] in {c["id"] for c in proposal["ranked"][:3]},
    }
    return {
        "matching": score_proposal(case["gold"], proposal),
        "legacy": score_proposal(case["gold"], legacy(case, vendors)),
        "evidence": comparison,
        "fields": outcomes(fields, case["fields"]),
    }


def evaluate(manifest, predictions, measurements, repeat):
    references = index_cases(manifest["cases"])
    candidates = index_cases(predictions["cases"])
    baseline = index_cases(record for record in measurements if record["repeat"] == repeat)
    if not references or references.keys() != candidates.keys() or references.keys() != baseline.keys():
        raise ValueError("The manifest, predictions and selected OCR repeat must cover the same cases")
    slices = defaultdict(lambda: defaultdict(Counter))
    per_case = {}
    for key, case in references.items():
        prediction, record = candidates[key], baseline[key]
        if case["sha256"] != prediction["sha256"] or case["sha256"] != record["sha256"]:
            raise ValueError(f"PDF checksum differs: {key}")
        try:
            result = compare_case(case, prediction, record["text"], manifest["catalog"][case["org"]])
        except (ValueError, KeyError) as error:
            raise ValueError(f"{key}: {error}") from error
        per_case[key] = result
        groups = (
            "overall",
            f"language/{case['language']}",
            f"scenario/{case['scenario']}",
            f"language/{case['language']}/scenario/{case['scenario']}",
        )
        for group in groups:
            for name in ("matching", "legacy", "evidence"):
                slices[group][name].update(result[name])
            for field, counts in result["fields"].items():
                slices[group][f"field/{field}"].update(counts)
    return dict(slices), per_case


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("predictions", type=Path)
    parser.add_argument("measurements", type=Path)
    parser.add_argument("--manifest-sha256", required=True, help="published frozen manifest digest")
    parser.add_argument("--repeat", type=int, default=0, choices=range(3))
    parser.add_argument("--case-details", action="store_true", help="include local case IDs and scores")
    args = parser.parse_args()
    raw = args.manifest.read_bytes()
    digest = hashlib.sha256(raw).hexdigest()
    if digest != args.manifest_sha256:
        parser.error("manifest differs from the frozen digest")
    try:
        predictions = json.loads(args.predictions.read_text())
        if predictions["manifest_sha256"] != digest or predictions["repeat"] != args.repeat:
            raise ValueError("Predictions must identify the frozen manifest and selected OCR repeat")
        if not predictions["extractor"].strip():
            raise ValueError("Predictions must identify the extractor and version")
        measurements = args.measurements.read_bytes()
        if predictions["measurements_sha256"] != hashlib.sha256(measurements).hexdigest():
            raise ValueError("Predictions refer to a different OCR results file")
        report, per_case = evaluate(json.loads(raw), predictions, json.loads(measurements), args.repeat)
    except (ValueError, KeyError, TypeError) as error:
        parser.error(str(error))
    print(json.dumps({
        "manifest_sha256": digest,
        "repeat": args.repeat,
        "extractor": predictions["extractor"],
        "scores": report,
        **({"cases": per_case} if args.case_details else {}),
    }, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
