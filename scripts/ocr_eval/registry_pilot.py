"""Offline evaluation of supplier-register providers and field evidence."""

import argparse
from datetime import date
import json
from pathlib import Path
import re
from time import perf_counter

from vendor_matching import normalize, normalize_address

IDENTIFIERS = {"AT-FN": r"(?:FN\s*)?([0-9]{1,6})\s*([a-z])",
               "AT-GISA": r"(?:GISA\s*)?([0-9]{8})"}
FIELDS = {"legal_name", "trading_name", "registered_office", "business_address",
          "trade_location", "branch_address", "invoice_address"}
OPERATIONS = {"number", "name_location"}


def provider(manifest):
    if (manifest.get("kind"), manifest.get("schema_version")) != ("supplier_registry", 1):
        raise ValueError("Unsupported provider kind or schema version")
    if not manifest["id"] or manifest["country"] != "AT":
        raise ValueError("Expected an Austrian pilot provider")
    if not set(manifest["operations"]) <= OPERATIONS or not manifest["operations"]:
        raise ValueError("Unsupported lookup operation")
    if (not set(manifest["namespaces"]) <= IDENTIFIERS.keys() or not manifest["namespaces"]
            or not set(manifest["fields"]) <= FIELDS):
        raise ValueError("Unsupported namespace or field")
    if set(manifest["fees_cents"]) != set(manifest["operations"]):
        raise ValueError("Expected an estimated fee for every operation")
    if any(type(fee) is not int or fee < 0 for fee in manifest["fees_cents"].values()):
        raise ValueError("Expected nonnegative fee estimates in cents")
    return manifest


def key(namespace, raw):
    if namespace not in IDENTIFIERS:
        return None
    match = re.fullmatch(IDENTIFIERS[namespace], raw.strip(), re.IGNORECASE | re.ASCII)
    return (namespace, "".join(match.groups()).lower()) if match else None


def build_query(manifest, seller):
    fields = seller["fields"]
    name = fields.get("legal_name") or fields.get("trading_name")
    identifier = seller.get("identifier")
    if identifier and identifier["namespace"] in manifest["namespaces"]:
        parsed = key(identifier["namespace"], identifier["raw"])
        if parsed and "number" in manifest["operations"]:
            query = {"operation": "number", "namespace": parsed[0], "number": parsed[1]}
            if not manifest.get("number_requires_holder"):
                return query
            if holder := fields.get("legal_name"):
                return query | {"holder_name": holder}
    location = seller.get("postal_code") or seller.get("municipality")
    if name and location and "name_location" in manifest["operations"]:
        return {"operation": "name_location", "name": name, "location": location}
    return None


def compare(field, supplied, observation, invoice_date):
    value = observation.get("value")
    if not supplied or not value:
        return "inconclusive", "missing comparable invoice or register value"
    effective_from = observation.get("effective_from")
    effective_until = observation.get("effective_until")
    if (effective_from and invoice_date < effective_from
            or effective_until and invoice_date > effective_until
            or observation.get("historical") and not (effective_from or effective_until)):
        return "inconclusive", "register value may apply to another date"
    normalize_field = normalize if field.endswith("_name") else normalize_address
    if normalize_field(supplied) == normalize_field(value):
        return "match", "normalized values agree"
    if not effective_from and invoice_date < observation["retrieved_at"][:10]:
        return "inconclusive", "register value has unknown applicability to invoice date"
    return "conflict", "comparable values differ"


def compare_candidate(manifest, case, record, retrieved_at):
    seller = case["seller"]
    observations = []
    for field in sorted(set(manifest["fields"]) & FIELDS):
        for observation in record["fields"].get(field, []):
            evidence = observation | {"retrieved_at": retrieved_at}
            outcome, reason = compare(field, seller["fields"].get(field), evidence,
                                      case["invoice_date"])
            observations.append(evidence | {"field": field, "outcome": outcome, "reason": reason})
    return {"namespace": record["namespace"], "record_id": record["record_id"],
            "status": record["status"], "linked_entity": record.get("linked_entity"),
            "identity_scope": "trade" if record["namespace"] == "AT-GISA" else "entity",
            "observations": observations}


def evaluate(manifest, case):
    start = perf_counter()
    if case["seller"]["country"] != manifest["country"]:
        raise ValueError("Seller country does not match provider")
    date.fromisoformat(case["invoice_date"])
    query = build_query(manifest, case["seller"])
    result = {"id": case["id"], "provider": manifest["id"], "source": manifest["source"],
              "query": query, "candidates": [], "estimated_fee_cents": 0}
    if not query:
        return result | {"outcome": "inconclusive", "reason": "no supported targeted query"}
    response = case["response"]
    result.update(retrieved_at=response["retrieved_at"],
                  estimated_fee_cents=manifest["fees_cents"][query["operation"]])
    if response["status"] != "ok":
        return result | {"outcome": "unavailable", "reason": response["status"],
                         "retry": "reconcile_charge" if response["status"] == "charge_unknown"
                         else "manual_review"}
    records = response["records"]
    if query["operation"] == "number":
        expected = query["namespace"], query["number"]
        records = [r for r in records if key(r["namespace"], r["record_id"]) == expected]
    candidates = [compare_candidate(manifest, case, r, response["retrieved_at"])
                  for r in records if r["namespace"] in manifest["namespaces"]]
    candidates.sort(key=lambda c: -len({
        obs["field"] for obs in c["observations"] if obs["outcome"] == "match"
    }))
    return result | {"candidates": candidates, "outcome": "candidate" if len(candidates) == 1
                     else "inconclusive", "reason": "multiple_records" if len(candidates) > 1
                     else "single_record" if candidates else "no_record",
                     "comparison_ms": round((perf_counter() - start) * 1000, 3)}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    parser.add_argument("--provider", action="append", type=Path, default=[],
                        help="additional local manifest for offline replay")
    args = parser.parse_args()
    base = Path(__file__).with_name("registry_providers")
    manifests = {}
    for path in [*sorted(base.glob("*.json")), *args.provider]:
        manifest = provider(json.loads(path.read_text()))
        if manifest["id"] in manifests:
            raise ValueError("Duplicate provider ID")
        manifests[manifest["id"]] = manifest
    cases = json.loads(args.fixture.read_text())
    print(json.dumps([evaluate(manifests[c["provider"]], c) for c in cases], indent=2))


if __name__ == "__main__":
    main()
