#!/usr/bin/env python3
"""Replay official VIES response shapes against sourced seller observations."""

import argparse
import json
import re
from collections import Counter, defaultdict
from copy import deepcopy
from datetime import datetime, timedelta, timezone
from pathlib import Path
from threading import Lock
from time import perf_counter

from vendor_matching import FIELDS, extract, normalize_address, seller_fields

SOURCE = "European Commission VIES"
# Structures from the Commission FAQ. NL uses the stricter Dutch structure. Codes with letters can still hide an OCR error.
FORMATS = {
    "AT": r"U[0-9]{8}", "BE": r"[01][0-9]{9}", "BG": r"[0-9]{9,10}", "CY": r"[0-9]{8}[A-Z]",
    "CZ": r"[0-9]{8,10}", "DE": r"[0-9]{9}", "DK": r"[0-9]{8}", "EE": r"[0-9]{9}", "EL": r"[0-9]{9}",
    "ES": r"[A-Z][0-9]{7}[A-Z0-9]|[0-9]{8}[A-Z]", "FI": r"[0-9]{8}", "FR": r"[A-Z0-9]{2}[0-9]{9}",
    "HR": r"[0-9]{11}", "HU": r"[0-9]{8}", "IE": r"[0-9][A-Z0-9+*][0-9]{5}[A-Z]|[0-9]{7}[A-Z]{2}",
    "IT": r"[0-9]{11}", "LT": r"[0-9]{9}|[0-9]{12}", "LU": r"[0-9]{8}", "LV": r"[0-9]{11}",
    "MT": r"[0-9]{8}", "NL": r"[0-9]{9}B[0-9]{2}", "PL": r"[0-9]{10}", "PT": r"[0-9]{9}",
    "RO": r"[0-9]{2,10}", "SE": r"[0-9]{12}", "SI": r"[0-9]{8}", "SK": r"[0-9]{10}",
    "XI": r"[0-9]{9}|[0-9]{12}|(?:GD|HA)[0-9]{3}",
}
PREFIX_ALIASES = {"GR": "EL"}
# A country claim names the state, while VIES has its own code for Greece and Northern Ireland.
COUNTRY_CODES = {"GR": "EL", "GB": "XI"}
WINDOW = timedelta(hours=24)
DEADLINE = 10
MATCH_KEYS = {
    "legal_name": "traderName",
    "street": "traderStreet",
    "postal_code": "traderPostalCode",
    "city": "traderCity",
}
IDENTITY_FIELDS = ("legal_name", "address", "street", "postal_code", "city")
UNAVAILABLE_CODES = {
    "MS_UNAVAILABLE", "SERVICE_UNAVAILABLE", "TIMEOUT", "MS_MAX_CONCURRENT_REQ",
    "GLOBAL_MAX_CONCURRENT_REQ", "IP_BLOCKED", "VAT_BLOCKED", "RATE_LIMITED",
    "MS_MAX_CONCURRENT_REQ_TIME", "GLOBAL_MAX_CONCURRENT_REQ_TIME", "SERVER_BUSY",
}
REJECTED_CODES = {"INVALID_INPUT", "INVALID_REQUESTER_INFO"}
PAUSE_SCOPE = {
    "MS_UNAVAILABLE": "country",
    "MS_MAX_CONCURRENT_REQ": "country",
    "MS_MAX_CONCURRENT_REQ_TIME": "country",
    "SERVICE_UNAVAILABLE": "global",
    "GLOBAL_MAX_CONCURRENT_REQ": "global",
    "GLOBAL_MAX_CONCURRENT_REQ_TIME": "global",
    "SERVER_BUSY": "global",
    "RATE_LIMITED": "global",
    "IP_BLOCKED": "global",
}


def sourced_value(claim):
    if (claim.get("state") == "present" and claim.get("role") == "seller"
            and type(claim.get("page")) is int and claim["page"] > 0
            and claim.get("quote") and isinstance(claim.get("raw"), str)):
        return claim["raw"].strip()
    return ""


def vat_parts(raw):
    # Drop documented presentation whitespace only. Keep the original in evidence.
    compact = re.sub(r"[ \t\u00a0\u202f]+", "", raw)
    if not compact.isascii():
        return None
    country, number = compact[:2].upper(), compact[2:].upper()
    country = PREFIX_ALIASES.get(country, country)
    if country in FORMATS and re.fullmatch(FORMATS[country], number):
        return country, number
    return None


def build_query(fields, *, requester=None, match_fields=()):
    observation = fields.get("vat_id", {})
    parts = vat_parts(sourced_value(observation))
    country_claim = fields.get("country", {})
    country = sourced_value(country_claim).upper()
    if not parts or country_claim.get("state") in {"conflict", "unreadable", "unsupported"}:
        return None
    if country and COUNTRY_CODES.get(country, country) != parts[0]:
        return None

    query = dict(zip(("countryCode", "vatNumber"), parts))
    if requester is not None:
        requester_parts = vat_parts(requester)
        if not requester_parts:
            raise ValueError("Requester must have a supported prefixed VAT number")
        query.update(zip(("requesterMemberStateCode", "requesterNumber"), requester_parts))
    for field in match_fields:
        value = sourced_value(fields.get(field, {}))
        if value:
            query[MATCH_KEYS[field]] = value
    return query


def comparison_value(value):
    if not isinstance(value, str) or not any(character.isalnum() for character in value):
        return ""
    normalized = normalize_address(value)
    return "" if normalized in {"n/a", "na", "not available", "not disclosed"} else normalized


def corroboration(field, fields, query, payload):
    raw = comparison_value(sourced_value(fields.get(field, {})))
    if not raw:
        return "inconclusive"
    trader_key = MATCH_KEYS.get(field)
    explicit = payload.get(f"{trader_key}Match") if trader_key in query else None
    if explicit in ("VALID", "INVALID"):
        return "match" if explicit == "VALID" else "conflict"
    # Match flags describe the submitted input. The trader* values may be echoes.
    # Germany withholds the registry values, even when VAT validity is conclusive.
    if query["countryCode"] == "DE" or trader_key in query or field not in ("legal_name", "address"):
        return "inconclusive"
    registry = comparison_value(payload.get("name" if field == "legal_name" else "address"))
    if registry == raw:
        return "match"
    # Free-text addresses carry no coverage information. A difference may be a
    # missing component or formatting. A different name is only a cue for review, because
    # correct companies can be registered under another form. Conflicts need explicit flags.
    return "differs" if field == "legal_name" and registry else "inconclusive"


def service_date(value):
    if isinstance(value, str):
        try:
            return datetime.fromisoformat(value.replace("Z", "+00:00")).isoformat()
        except ValueError:
            pass
    return None


def interpret_reply(query, status, payload):
    if not isinstance(payload, dict):
        payload = {}
    wrappers = payload.get("errorWrappers")
    codes = {entry.get("error") for entry in wrappers if isinstance(entry, dict)
             and isinstance(entry.get("error"), str)} if isinstance(wrappers, list) else set()
    for code, scope in PAUSE_SCOPE.items():
        if code in codes and scope == "global":
            return "unavailable", code, scope
    if status in {401, 403, 429}:
        return "unavailable", f"http_{status}", "global"
    for code, scope in PAUSE_SCOPE.items():
        if code in codes:
            return "unavailable", code, scope
    known_failure = sorted(codes & UNAVAILABLE_CODES)
    if known_failure:
        return "unavailable", known_failure[0], None
    if status >= 500:
        return "unavailable", f"http_{status}", None
    rejected = sorted(codes & REJECTED_CODES)
    if rejected:
        return "inconclusive", rejected[0], None
    if status != 200 or wrappers or payload.get("actionSucceed") is False:
        return "inconclusive", "request_error", None
    if (payload.get("countryCode") != query["countryCode"]
            or payload.get("vatNumber") != query["vatNumber"]):
        return "inconclusive", "response_identifier_mismatch", None
    if type(payload.get("valid")) is not bool:
        return "inconclusive", "missing_validity", None
    return ("valid" if payload["valid"] else "invalid"), None, None


def freshness(checked_at, checked_revision, current_revision, now):
    if checked_at is None:
        return "unchecked"
    return "stale" if checked_revision != current_revision or now - checked_at >= WINDOW else "current"


class Pilot:
    """Process-local replay. The injected transport cannot be selected by the CLI."""

    def __init__(self, transport, clock=lambda: datetime.now(timezone.utc), timer=perf_counter):
        self.transport = transport
        self.clock = clock
        self.timer = timer
        self.cache = {}
        self.last_attempt = {}
        self.paused_until = {}
        self.lock = Lock()

    def check(self, org, revision, fields, invoice_date, *, requester=None, match_fields=()):
        if not org or not revision:
            raise ValueError("Organization and evidence revision are required")
        fields = deepcopy(fields)
        query = build_query(fields, requester=requester, match_fields=match_fields)
        evidence = {"org": org, "evidence_revision": revision, "invoice_date": invoice_date,
                    "vat_evidence": fields.get("vat_id"), "source": SOURCE, "mode": "replay",
                    "identity_evidence": {field: fields[field] for field in IDENTITY_FIELDS if field in fields}}
        if query is None:
            return self.result(evidence, "inconclusive", "unverified_seller_vat", "skipped")
        vat = (query["countryCode"], query["vatNumber"])
        evidence["country"] = vat[0]
        key = (org, *sorted(query.items()))
        with self.lock:
            now = self.clock()
            cached = self.cache.get(key)
            if cached and now - cached[0] < WINDOW:
                checked_at, validity, reason, payload = cached
                disposition, elapsed = "cache_hit", None
            else:
                last_attempt = self.last_attempt.get(vat)
                paused = any(self.paused_until.get(scope, now) > now for scope in (vat[0], "*"))
                if paused or (last_attempt is not None and now - last_attempt < WINDOW):
                    reason = "service_cooldown" if paused else "repeat_suppressed"
                    if cached:
                        checked_at, validity, _, payload = cached
                        return self.observation(evidence, fields, query, checked_at, validity,
                                                reason, "deferred", payload, None, now)
                    return self.result(evidence, "unavailable", reason, "deferred")
                self.last_attempt[vat] = now
                started = self.timer()
                try:
                    status, payload = self.transport(dict(query), DEADLINE)
                except TimeoutError:
                    validity, reason, scope, payload = "unavailable", "timeout", None, {}
                except OSError:
                    validity, reason, scope, payload = "unavailable", "transport_error", None, {}
                else:
                    validity, reason, scope = interpret_reply(query, status, payload)
                elapsed = round(1000 * (self.timer() - started), 3)
                checked_at = self.clock()
                disposition = "attempted"
                if scope:
                    self.paused_until[vat[0] if scope == "country" else "*"] = checked_at + WINDOW
                self.cache[key] = checked_at, validity, reason, payload
            return self.observation(evidence, fields, query, checked_at, validity,
                                    reason, disposition, payload, elapsed, self.clock())

    @staticmethod
    def result(evidence, validity, reason, disposition):
        identity_state = "unavailable" if validity == "unavailable" else "inconclusive"
        return evidence | {
            "vat_validity": validity, "identity": dict.fromkeys(IDENTITY_FIELDS, identity_state),
            "reason": reason, "disposition": disposition, "freshness": "unchecked",
        }

    @classmethod
    def observation(cls, evidence, fields, query, checked_at, validity, reason,
                    disposition, payload, elapsed, now):
        result = cls.result(evidence, validity, reason, disposition)
        result.update(
            checked_at=checked_at.isoformat(),
            freshness=freshness(checked_at, evidence["evidence_revision"], evidence["evidence_revision"], now),
            normalized_vat=query["countryCode"] + query["vatNumber"],
            elapsed_ms=elapsed,
        )
        if validity in {"valid", "invalid"}:
            result["service_date"] = service_date(payload.get("requestDate"))
            reference = payload.get("requestIdentifier")
            if ("requesterNumber" in query and isinstance(reference, str)
                    and comparison_value(reference)):
                result["request_reference"] = reference.strip()
        if validity == "valid":
            result["identity"] = {
                field: corroboration(field, fields, query, payload) for field in IDENTITY_FIELDS
            }
        return result


def replay(cases):
    counts = defaultdict(lambda: {"upstream": Counter(), "invoice_decisions": Counter()})
    results = []
    now = datetime(2026, 12, 21, 12, tzinfo=timezone.utc)

    def transport(query, timeout):
        expected = case["request"]
        if query != expected or timeout != DEADLINE:
            raise ValueError(f"{case['id']}: unexpected lookup request")
        reply = case["reply"]
        if reply.get("timeout"):
            raise TimeoutError
        return reply["status"], reply["payload"]

    pilot = Pilot(transport, clock=lambda: now, timer=lambda: 0.0)
    for case in cases:
        now += timedelta(seconds=case.get("advance_seconds", 0))
        if "pages" in case:
            fields, _ = extract(case["pages"], case["language"], "fixture")
        else:
            fields = seller_fields(case["observations"], field_names=(*FIELDS, "street", "postal_code", "city"))
        outcome = pilot.check(case["org"], case["revision"], fields, case["invoice_date"],
                              requester=case.get("requester"), match_fields=case.get("match_fields", ()))
        results.append({"id": case["id"]} | outcome)
        country_counts = counts[outcome.get("country", "no_observation")]
        decisions = [outcome["vat_validity"]]
        decisions.extend(f"{field}_{decision}" for field, decision in outcome["identity"].items())
        if outcome["reason"]:
            decisions.append(f"reason_{outcome['reason']}")
        country_counts["invoice_decisions"].update(decisions)
        country_counts["invoice_decisions"].update([outcome["disposition"], f"freshness_{outcome['freshness']}"])
        if outcome["disposition"] == "attempted":
            country_counts["upstream"].update([*decisions, "attempted"])
            if outcome.get("request_reference"):
                country_counts["upstream"].update(["references"])
    return {"by_country": dict(counts), "cases": results}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fixture", type=Path)
    parser.add_argument("--summary", action="store_true", help="omit per-case evidence")
    args = parser.parse_args()
    outcomes = replay(json.loads(args.fixture.read_text(encoding="utf-8"))["cases"])
    print(json.dumps(outcomes["by_country"] if args.summary else outcomes, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
