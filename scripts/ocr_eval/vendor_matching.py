#!/usr/bin/env python3
"""Offline seller evidence replay and vendor matching. Python 3.10+, standard library."""
import argparse
import hashlib
import json
import re
import unicodedata
from collections import Counter
from pathlib import Path

FIELDS = ("legal_name", "trading_name", "address", "country", "vat_id", "register_id")
LABELS = {
    "de": ("Rechtlicher Name", "Handelsname", "Anschrift", "Land", "USt-IdNr.", "Register"),
    "en": ("Legal name", "Trading name", "Address", "Country", "VAT ID", "Register"),
}
ROLES = {
    "de": ("Verkäufer", "Käufer", "Marktplatz", "Zahlungsempfänger", "Downloadportal"),
    "en": ("Seller", "Buyer", "Marketplace", "Payment recipient", "Invoice portal"),
}
# The replay supports exactly the fixture namespaces. A format match does not verify issuance.
NAMESPACES = {"DE:AG-BREMEN:HRB": r"[0-9]+", "AT:FN": r"[0-9]+[a-z]"}
VAT = {"DE": r"DE[0-9]{9}", "AT": r"ATU[0-9]{8}"}


def normalize(value):
    decomposed = unicodedata.normalize("NFKD", value.casefold())
    return " ".join(re.findall(r"[^\W_]+", "".join(c for c in decomposed if not unicodedata.combining(c))))


def normalize_address(value):
    """Fold case and spacing while preserving separators within addresses."""
    value = unicodedata.normalize("NFC", value.casefold())
    value = " ".join(value.split())
    return re.sub(r"\s*([,/-])\s*", r"\1", value) if any(c.isalnum() for c in value) else ""


def extract(pages, language, source):
    """Replay fixture-labelled role sections, retaining all observations."""
    observations = []
    labels = dict(zip(LABELS[language], FIELDS))
    roles = dict(zip(ROLES[language], ("seller", "buyer", "marketplace", "payment_recipient", "portal")))
    for page, content in enumerate(pages, 1):
        role = None
        for line in content.splitlines():
            if line in roles:
                role = roles[line]
                continue
            label, separator, raw = line.partition(": ")
            if not role or not separator or label not in labels:
                continue
            state = {"[unreadable]": "unreadable", "[unsupported]": "unsupported",
                     "": "missing"}.get(raw, "present")
            observations.append(dict(field=labels[label], raw=raw, state=state, role=role,
                                     page=page, quote=line, source=source, version=1))
    return seller_fields(observations), observations


def seller_fields(observations, absent="missing", field_names=FIELDS):
    fields = {}
    for field in field_names:
        seller = [obs for obs in observations if obs["field"] == field and obs["role"] == "seller"]
        values = {
            comparison_key(field, observed_value(obs)) or normalize(obs["raw"])
            for obs in seller if obs["state"] == "present"
        }
        if len(values) > 1:
            fields[field] = {"state": "conflict", "evidence": seller}
        elif values:
            fields[field] = next(obs for obs in seller if obs["state"] == "present")
        else:
            fields[field] = seller[0] if seller else {"state": absent}
    return fields


def observed_value(observation):
    return observation.get("match_value", observation["raw"])


def field_value(fields, key):
    value = fields[key]
    return observed_value(value) if value["state"] == "present" else ""


def identifier_key(field, raw):
    if field == "vat_id":
        vat = re.sub(r"\s+", "", raw).upper()
        issuer = vat[:2]
        if issuer in VAT and re.fullmatch(VAT[issuer], vat):
            return field, issuer, "", vat
    elif field == "register_id":
        namespace, _, identifier = raw.partition("|")
        namespace = namespace.strip().upper()
        identifier = identifier.strip().lower()
        if namespace in NAMESPACES and re.fullmatch(NAMESPACES[namespace], identifier):
            return field, namespace[:2], namespace, identifier
    return None


def comparison_key(field, raw):
    if field in ("vat_id", "register_id"):
        return identifier_key(field, raw)
    if field in {"address", "street", "postal_code", "city"}:
        return normalize_address(raw)
    return normalize(raw)


def identifiers(fields):
    """Return exact comparison keys and explicit reasons to review invalid identifiers."""
    keys, diagnostics = [], []
    for field, invalid_message in (
        ("vat_id", "VAT format unsupported or invalid"),
        ("register_id", "Register namespace or identifier unsupported or invalid"),
    ):
        raw = field_value(fields, field)
        if raw:
            key = identifier_key(field, raw)
            if key is None:
                diagnostics.append(invalid_message)
            else:
                keys.append(key)
    return keys, diagnostics


def similarity(left, right):
    left_tokens, right_tokens = set(normalize(left).split()), set(normalize(right).split())
    return len(left_tokens & right_tokens) / len(left_tokens | right_tokens) if left_tokens and right_tokens else 0


def exclusive_owner(key, owners, vendors_by_id):
    if len(owners) != 1:
        return None
    owner = next(iter(owners))
    kind, _, namespace, value = key
    if kind == "register_id" and namespace in NAMESPACES:
        # Seeded register claims in these synthetic catalogs stand for authoritative entries.
        return owner
    if kind == "vat_id":
        ownership = vendors_by_id[owner].get("vat_ownership", {}).get(value, "unknown")
        if ownership == "exclusive":
            return owner
    return None


def rank(fields, vendors, org):
    vendors = [vendor for vendor in vendors if vendor["org"] == org]
    keys, diagnostics = identifiers(fields)
    name = field_value(fields, "legal_name")
    trading = field_value(fields, "trading_name")
    address = field_value(fields, "address")
    address_key = normalize_address(address)
    country = field_value(fields, "country").upper()
    owners = {key: {v["id"] for v in vendors if list(key) in v["identifiers"]} for key in keys}
    vendors_by_id = {vendor["id"]: vendor for vendor in vendors}
    exclusive = {
        owner for key, ids in owners.items()
        if (owner := exclusive_owner(key, ids, vendors_by_id)) is not None
    }
    seller_names = {normalize(value) for value in (name, trading)} - {""}
    candidates = []
    for vendor in vendors:
        exact = [key for key, ids in owners.items() if vendor["id"] in ids]
        name_score = similarity(name, vendor["name"])
        alias_score = max((similarity(trading, alias) for alias in vendor["aliases"]), default=0)
        address_score = similarity(address, vendor["address"])
        score = 4 * name_score + 3 * address_score + alias_score
        country_conflict = bool(country and vendor["country"] and country != vendor["country"].upper())
        if country_conflict:
            score -= 2
        catalog_names = {normalize(value) for value in (vendor["name"], *vendor["aliases"])}
        identity_collision = bool(seller_names & catalog_names)
        if exact or score > 0 or identity_collision:
            candidates.append(dict(
                id=vendor["id"], exact=exact, score=round(score, 4),
                name=name_score, address=address_score, alias=alias_score,
                name_matches=bool(name and normalize(name) == normalize(vendor["name"])),
                address_matches=bool(address_key and address_key == normalize_address(vendor["address"])),
                country_conflict=country_conflict, identity_collision=identity_collision,
            ))
    candidates.sort(key=lambda c: (c["id"] not in exclusive, -len(c["exact"]), -c["score"], c["id"]))
    output = {"action": "review", "tier": None, "ranked": candidates, "diagnostics": diagnostics}
    if any(field["state"] == "conflict" for field in fields.values()) or len(exclusive) > 1:
        diagnostics.append("Conflicting seller evidence")
        return output
    if exclusive:
        target = next(iter(exclusive))
        if any(ids and target not in ids for ids in owners.values()):
            diagnostics.append("Identifier owners disagree")
            return output
        # A registered name on another catalog entry directly contradicts the exact ID.
        if name and any(c["name_matches"] and c["id"] != target for c in candidates):
            diagnostics.append("Legal name contradicts identifier")
            return output
        primary = candidates[0]
        if any(not ids for ids in owners.values()):
            diagnostics.append("Additional identifier requires review")
            return output
        return output | {"action": "link", "id": primary["id"], "tier": "identifier"}
    if any(owners.values()):
        diagnostics.append("Shared or unverified identifier ownership requires review")
        return output
    eligible_exact = [
        candidate for candidate in candidates
        if candidate["name_matches"] and candidate["address_matches"] and not candidate["country_conflict"]
    ]
    if len(eligible_exact) > 1:
        diagnostics.append("Multiple vendors match the legal name and address")
        return output
    if candidates:
        best = candidates[0]
        gap = best["score"] - (candidates[1]["score"] if len(candidates) > 1 else 0)
        if best["name_matches"] and best["address_matches"] and gap >= 1:
            if best["country_conflict"]:
                diagnostics.append("Address countries disagree")
                return output
            if keys:
                diagnostics.append("Name and address agree but identifier has no catalog match")
                return output
            return output | {"action": "link", "id": best["id"], "tier": "name_address"}
    if name and address and country and not diagnostics and keys:
        if any(c["identity_collision"] for c in candidates):
            diagnostics.append("Seller name or alias already appears in the vendor catalog")
        elif all(c["score"] < 3 for c in candidates):
            return output | {"action": "create"}
    return output


def corroborate(fields, snapshots):
    results = []
    for obs in snapshots:
        observed = field_value(fields, obs["field"])
        if obs["status"] == "unavailable":
            outcome = "unavailable"
        elif obs["status"] != "ok" or not observed or not obs.get("value"):
            outcome = "inconclusive"
        else:
            document_key = comparison_key(obs["field"], observed)
            registry_key = comparison_key(obs["field"], obs["value"])
            if not document_key or not registry_key:
                outcome = "inconclusive"
            else:
                outcome = "match" if document_key == registry_key else "conflict"
        results.append(obs | {"outcome": outcome})
    return results


def legacy(case, vendors):
    name = case["intake"].get("name", "").lower()
    domain = case["intake"].get("domain", "").lower()
    for vendor in vendors:
        if vendor["org"] == case["org"] and (name == vendor["name"].lower() or domain in vendor["domains"]):
            return {"action": "link", "id": vendor["id"], "ranked": [{"id": vendor["id"]}]}
    return {"action": "create" if name or domain else "review", "ranked": []}


def score_proposal(gold, proposal):
    action = proposal["action"]
    correct_link = action == gold["action"] == "link" and gold["id"] == proposal.get("id")
    expected_link = gold["action"] == "link"
    top3 = {candidate["id"] for candidate in proposal["ranked"][:3]}
    return {
        "cases": 1, "expected_links": expected_link, "expected_creates": gold["action"] == "create",
        "expected_review": gold["action"] == "review",
        "correct_links": correct_link,
        "wrong_links": action == "link" and not correct_link,
        "wrong_identifier_links": action == "link" and not correct_link and proposal.get("tier") == "identifier",
        "missed_links": expected_link and not correct_link,
        "top3_links": expected_link and gold["id"] in top3,
        "correct_creates": action == "create" and gold["action"] == "create",
        "duplicate_create_proposals": action == "create" and expected_link,
        "unsafe_create_proposals": action == "create" and gold["action"] == "review",
        "abstentions": action == "review",
        "correct_abstentions": action == "review" and gold["action"] == "review",
    }


def evaluate(dataset, mode):
    counts, results = Counter(), []
    for case in dataset["cases"]:
        vendors = dataset["catalog"][case["org"]]
        source = "noisy_pages" if mode == "noisy" else "pages"
        fields, observations = extract(case[source], case["language"], source)
        proposal = legacy(case, vendors) if mode == "legacy" else rank(fields, vendors, case["org"])
        gold = case["gold"]
        counts.update(score_proposal(gold, proposal))
        results.append(dict(id=case["id"], language=case["language"], scenario=case["scenario"], gold=gold,
                            proposal=proposal, fields=fields, observations=observations,
                            registry=corroborate(fields, case["registry"])))
    return {"counts": dict(counts), "cases": results}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    parser.add_argument("--summary", action="store_true", help="omit per-case evidence")
    args = parser.parse_args()
    content = args.fixture.read_bytes()
    dataset = json.loads(content)
    scores = {"sha256": hashlib.sha256(content).hexdigest()}
    for mode in ("legacy", "document", "noisy"):
        result = evaluate(dataset, mode)
        scores[mode] = result["counts"] if args.summary else result
    print(json.dumps(scores, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
