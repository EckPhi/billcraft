"""Score structured invoice claims against a frozen, locally held PDF corpus."""

import argparse
import hashlib
import json
import re
from collections import Counter, defaultdict
from pathlib import Path

from score import normalized
from vendor_matching import (
    FIELDS,
    comparison_key,
    identifier_key,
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
    raw, quote = normalized(claim["raw"]), normalized(claim["quote"])
    if (
        claim["role"] not in PARTY_ROLES
        or claim["field"] not in FIELDS
        or type(page) is not int
        or not 1 <= page <= page_count
        or not raw
        or raw not in quote
    ):
        raise ValueError("Invalid party claim or page anchor")
    return claim["field"], page, quote, raw


def located_role(claim, pages, page_count):
    field, page, quote, raw = checked_occurrence(claim, page_count)
    text = pages[page - 1] if page <= len(pages) else ""
    quote_starts = [found.start() for found in re.finditer(re.escape(quote), text)]
    raw_starts = [found.start() for found in re.finditer(re.escape(raw), quote)]
    offsets = {start + offset for start in quote_starts for offset in raw_starts}
    # Widen an ambiguous quote to identify one occurrence. Keep unresolved annotations
    # in the denominators without matching them across prediction and reference.
    located = len(offsets) == 1
    if located:
        occurrence = (field, page, next(iter(offsets)), raw)
    else:
        occurrence = (field, page, quote, raw)
    return (occurrence, claim["role"]), bool(quote_starts), located


def seller_observation(claim):
    observation = {key: claim[key] for key in ("role", "field", "page", "quote", "raw")}
    observation["state"] = "present"
    if claim["role"] != "seller" or claim["field"] != "register_id":
        return observation

    raw = normalized(claim["raw"])
    quote = normalized(claim["quote"])
    # Require the jurisdictional clue in the source excerpt. The invoice language and
    # seller address cannot establish the issuing register.
    german = re.fullmatch(r"HRB ([0-9]+)", raw, re.IGNORECASE)
    austrian = re.fullmatch(r"FN ([0-9]+) ?([a-z])", raw, re.IGNORECASE | re.ASCII)
    if german and re.search(r"\bAmtsgericht Bremen\b", quote, re.IGNORECASE):
        value = f"DE:AG-BREMEN:HRB|{german[1]}"
    elif austrian and re.search(r"\bFirmenbuch(?:nummer)?\b", quote, re.IGNORECASE):
        value = f"AT:FN|{austrian[1]}{austrian[2]}"
    elif identifier_key("register_id", raw):
        value = raw
    else:
        return observation | {"state": "unsupported"}
    return observation | {"match_value": value}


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
    pages = [normalized(page) for page in pages]
    has_usable_text = text["status"] in {"extracted", "partial"} and any(pages)
    readable = complete and has_usable_text
    gold_roles = set()
    located_gold = set()
    for claim in case["observations"]:
        key, _, located = located_role(claim, pages, page_count)
        if key in gold_roles:
            raise ValueError("Duplicate reference party observation")
        gold_roles.add(key)
        if located:
            located_gold.add(key)

    predicted_roles = set()
    located_predictions = set()
    observations = []
    unsupported = set()
    ambiguous = set()
    for claim in prediction["observations"]:
        key, supported, located = located_role(claim, pages, page_count)
        if key in predicted_roles:
            raise ValueError("Duplicate party observation")
        predicted_roles.add(key)
        if not supported:
            unsupported.add(key)
            continue
        if not located:
            ambiguous.add(key)
            continue
        located_predictions.add(key)
        observations.append(seller_observation(claim))

    # Multiple role assignments for the same source occurrence need review.
    roles_by_location = defaultdict(set)
    for anchor, role in located_predictions:
        roles_by_location[anchor].add(role)

    fields = seller_fields(observations, absent="missing" if readable else "unreadable")
    for field, state in prediction.get("field_states", {}).items():
        if field not in FIELDS or state not in {"unreadable", "unsupported"}:
            raise ValueError("Invalid explicit seller field state")
        if fields[field]["state"] in {"present", "conflict"}:
            raise ValueError("Explicit seller field state contradicts sourced observations")
        fields[field] = {"state": state}
    proposal = rank(fields, vendors, case["org"])
    if (
        any(role == "seller" for _, role in unsupported | ambiguous)
        or any("seller" in roles and len(roles) > 1 for roles in roles_by_location.values())
        or (proposal["action"] == "create" and not readable)
    ):
        proposal = {"action": "review", "ranked": proposal["ranked"]}
    correct_roles = located_predictions & located_gold
    comparison = {
        "party_expected": len(gold_roles),
        "party_predicted": len(predicted_roles),
        "party_correct": len(correct_roles),
        "seller_expected": sum(role == "seller" for _, role in gold_roles),
        "seller_predicted": sum(role == "seller" for _, role in predicted_roles),
        "seller_correct": sum(role == "seller" for _, role in correct_roles),
        "seller_page_supported": sum(role == "seller" for _, role in predicted_roles - unsupported),
        "page_supported": len(predicted_roles) - len(unsupported),
        "ambiguous_occurrences": len(ambiguous),
        "page_unsupported": len(unsupported),
        "incomplete_cases": not complete,
        "no_usable_text_cases": not has_usable_text,
        "readable_expected_links": readable and case["gold"]["action"] == "link",
        "readable_top3_links": readable and case["gold"]["action"] == "link"
        and case["gold"]["id"] in {c["id"] for c in proposal["ranked"][:3]},
    }
    return {
        "matching": score_proposal(case["gold"], proposal),
        "legacy": score_proposal(case["gold"], legacy(case, vendors)),
        "evidence": comparison,
        "fields": outcomes(fields, case["fields"]),
    }


def validate_gold(case, vendors):
    gold = case["gold"]
    action = gold.get("action")
    if action not in ("link", "create", "review"):
        raise ValueError(f"Unknown gold action: {action!r}")
    if action == "link":
        target = gold.get("id")
        if not isinstance(target, str) or not target or not any(
            vendor["id"] == target and vendor["org"] == case["org"] for vendor in vendors
        ):
            raise ValueError(f"Gold link target {target!r} is missing from the case organization")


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
            vendors = manifest["catalog"][case["org"]]
            validate_gold(case, vendors)
            result = compare_case(case, prediction, record["text"], vendors)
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
