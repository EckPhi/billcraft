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
    fields = {}
    for field in FIELDS:
        seller = [obs for obs in observations if obs["field"] == field and obs["role"] == "seller"]
        values = {normalize(obs["raw"]) for obs in seller if obs["state"] == "present"}
        if len(values) > 1:
            fields[field] = {"state": "conflict", "evidence": seller}
        elif values:
            fields[field] = next(obs for obs in seller if obs["state"] == "present")
        else:
            fields[field] = seller[0] if seller else {"state": "missing"}
    return fields, observations


def field_value(fields, key):
    value = fields[key]
    return value["raw"] if value["state"] == "present" else ""


def identifiers(fields):
    """Return exact comparison keys and explicit reasons to review invalid identifiers."""
    keys, diagnostics = [], []
    vat = re.sub(r"\s+", "", field_value(fields, "vat_id")).upper()
    if vat:
        issuer = vat[:2]
        if issuer not in VAT or not re.fullmatch(VAT[issuer], vat):
            diagnostics.append("VAT format unsupported or invalid")
        else:
            keys.append(("vat_id", issuer, "", vat))
    register = field_value(fields, "register_id")
    if register:
        namespace, _, identifier = register.partition("|")
        namespace = namespace.strip().upper()
        identifier = identifier.strip().lower()
        if namespace not in NAMESPACES or not re.fullmatch(NAMESPACES[namespace], identifier):
            diagnostics.append("Register namespace or identifier unsupported or invalid")
        else:
            keys.append(("register_id", namespace[:2], namespace, identifier))
    return keys, diagnostics


def similarity(left, right):
    left_tokens, right_tokens = set(normalize(left).split()), set(normalize(right).split())
    return len(left_tokens & right_tokens) / len(left_tokens | right_tokens) if left_tokens and right_tokens else 0


def rank(fields, vendors, org):
    vendors = [vendor for vendor in vendors if vendor["org"] == org]
    keys, diagnostics = identifiers(fields)
    name = field_value(fields, "legal_name")
    trading = field_value(fields, "trading_name")
    address = field_value(fields, "address")
    country = field_value(fields, "country").upper()
    owners = {key: {v["id"] for v in vendors if list(key) in v["identifiers"]} for key in keys}
    exclusive = {next(iter(ids)) for ids in owners.values() if len(ids) == 1}
    candidates = []
    for vendor in vendors:
        exact = [key for key, ids in owners.items() if vendor["id"] in ids]
        name_score = similarity(name, vendor["name"])
        alias_score = max((similarity(trading, alias) for alias in vendor["aliases"]), default=0)
        address_score = similarity(address, vendor["address"])
        score = 4 * name_score + 3 * address_score + alias_score
        if country and vendor["country"] != country:
            score -= 2
        if exact or score > 0:
            candidates.append(dict(id=vendor["id"], exact=exact, score=round(score, 4),
                                   name=name_score, address=address_score, alias=alias_score))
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
        if name and any(c["name"] == 1 and c["id"] != target for c in candidates):
            diagnostics.append("Legal name contradicts identifier")
            return output
        primary = candidates[0]
        if any(not ids for ids in owners.values()):
            diagnostics.append("Additional identifier requires review")
            return output
        return output | {"action": "link", "id": primary["id"], "tier": "identifier"}
    if any(owners.values()):
        diagnostics.append("Shared identifier requires review")
        return output
    if candidates:
        best = candidates[0]
        gap = best["score"] - (candidates[1]["score"] if len(candidates) > 1 else 0)
        if name and best["name"] == 1 and best["address"] == 1 and gap >= 1:
            if keys:
                diagnostics.append("Name and address agree but identifier has no catalog match")
                return output
            return output | {"action": "link", "id": best["id"], "tier": "name_address"}
    if name and address and country and not diagnostics and keys and all(c["score"] < 3 for c in candidates):
        return output | {"action": "create"}
    return output


def corroborate(fields, snapshots):
    results = []
    for obs in snapshots:
        observed = field_value(fields, obs["field"])
        if obs["status"] == "unavailable":
            outcome = "unavailable"
        elif not observed or not obs.get("value"):
            outcome = "inconclusive"
        else:
            outcome = "match" if normalize(observed) == normalize(obs["value"]) else "conflict"
        results.append(obs | {"outcome": outcome})
    return results


def legacy(case, vendors):
    name = case["intake"].get("name", "").lower()
    domain = case["intake"].get("domain", "").lower()
    for vendor in vendors:
        if vendor["org"] == case["org"] and (name == vendor["name"].lower() or domain in vendor["domains"]):
            return {"action": "link", "id": vendor["id"], "ranked": [{"id": vendor["id"]}]}
    return {"action": "create" if name or domain else "review", "ranked": []}


def evaluate(dataset, mode):
    counts, results = Counter(), []
    for case in dataset["cases"]:
        vendors = dataset["catalog"][case["org"]]
        source = "noisy_pages" if mode == "noisy" else "pages"
        fields, observations = extract(case[source], case["language"], source)
        proposal = legacy(case, vendors) if mode == "legacy" else rank(fields, vendors, case["org"])
        gold = case["gold"]
        action = proposal["action"]
        correct_link = action == "link" and gold.get("id") == proposal.get("id")
        expected_link = gold["action"] == "link"
        top3 = {candidate["id"] for candidate in proposal["ranked"][:3]}
        counts.update({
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
        })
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
