#!/usr/bin/env python3
"""Manually probe the official VIES REST service and print aggregate results only.

The default run uses the Commission's synthetic test service. A live run needs an
explicit list of approved suppliers and a ledger that limits repeated attempts.
"""

import argparse
import fcntl
import json
import os
import re
from collections import Counter, defaultdict
from contextlib import contextmanager
from datetime import UTC, datetime
from http.client import HTTPException
from pathlib import Path
from statistics import median
from time import perf_counter
from urllib.error import HTTPError
from urllib.request import HTTPRedirectHandler, Request, build_opener

from vies_pilot import DEADLINE, MATCH_KEYS, WINDOW, comparison_value, interpret_reply, vat_parts

BASE = "https://ec.europa.eu/taxation_customs/vies/rest-api/"
MAX_LIVE = 10
TRADER_KEYS = MATCH_KEYS | {"company_type": "traderCompanyType"}
MAX_REPLY = 64 * 1024
# Values and answers documented in checkVatTestService.wsdl.
TEST_CASES = {
    "100": ("valid", None), "200": ("invalid", None),
    "201": ("inconclusive", "INVALID_INPUT"), "202": ("inconclusive", "INVALID_REQUESTER_INFO"),
    "300": ("unavailable", "SERVICE_UNAVAILABLE"), "301": ("unavailable", "MS_UNAVAILABLE"),
    "302": ("unavailable", "TIMEOUT"), "400": ("unavailable", "VAT_BLOCKED"),
    "401": ("unavailable", "IP_BLOCKED"), "500": ("unavailable", "GLOBAL_MAX_CONCURRENT_REQ"),
    "501": ("unavailable", "GLOBAL_MAX_CONCURRENT_REQ_TIME"),
    "600": ("unavailable", "MS_MAX_CONCURRENT_REQ"), "601": ("unavailable", "MS_MAX_CONCURRENT_REQ_TIME"),
}


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def official(operation, query):
    request = Request(BASE + operation, data=json.dumps(query).encode(),
                      headers={"Content-Type": "application/json", "Accept": "application/json"})
    try:
        # Limits each blocking network step. A slowly delivered reply can take longer in total.
        response = build_opener(NoRedirect).open(request, timeout=DEADLINE)
    except HTTPError as error:
        response = error
    with response:
        body = response.read(MAX_REPLY + 1)
        status = response.status
    try:
        return status, json.loads(body) if len(body) <= MAX_REPLY else None
    except ValueError:
        return status, None


def attempt(transport, operation, query):
    started = perf_counter()
    try:
        status, payload = transport(operation, query)
    except TimeoutError:
        outcome, payload = ("unavailable", "timeout", None), {}
    except (OSError, HTTPException) as error:
        timed_out = isinstance(getattr(error, "reason", None), TimeoutError)
        outcome, payload = ("unavailable", "timeout" if timed_out else "transport_error", None), {}
    else:
        outcome = interpret_reply(query, status, payload)
    return outcome, payload, 1000 * (perf_counter() - started)


def latency(samples):
    return {"min": round(min(samples)), "median": round(median(samples)), "max": round(max(samples))} if samples else None


def probe_test_service(transport, countries):
    mismatches, samples = [], []
    for country in countries:
        for number, expected in TEST_CASES.items():
            outcome, _, elapsed = attempt(transport, "check-vat-test-service",
                                          {"countryCode": country, "vatNumber": number})
            samples.append(elapsed)
            if outcome[:2] != expected:
                mismatches.append({"country": country, "number": number, "expected": expected, "actual": outcome[:2]})
    return {"mode": "test-service", "calls": len(samples), "mismatches": mismatches, "latency_ms": latency(samples)}


def load_approved(path):
    approved = json.loads(Path(path).read_text(encoding="utf-8"))
    if not isinstance(approved, dict):
        raise ValueError("The approved list must be a JSON object")
    suppliers = approved.get("suppliers")
    if set(approved) - {"suppliers", "requester"} or not isinstance(suppliers, list) or not 1 <= len(suppliers) <= MAX_LIVE:
        raise ValueError(f"Approve between 1 and {MAX_LIVE} suppliers")
    requester = {}
    if "requester" in approved:
        parts = vat_parts(approved["requester"]) if isinstance(approved["requester"], str) else None
        if not parts:
            raise ValueError("The requester needs a supported prefixed VAT number")
        requester = dict(zip(("requesterMemberStateCode", "requesterNumber"), parts, strict=True))
    queries, seen = [], set()
    for position, supplier in enumerate(suppliers, 1):
        if not isinstance(supplier, dict) or not all(isinstance(value, str) for value in supplier.values()):
            raise ValueError(f"Supplier {position} must be an object with text values")
        if set(supplier) - {"vat_id", *TRADER_KEYS}:
            raise ValueError(f"Supplier {position} has a field that VIES does not need")
        parts = vat_parts(supplier.get("vat_id", ""))
        if not parts or parts in seen:
            raise ValueError(f"Supplier {position} has an unsupported or repeated VAT number")
        company_type = supplier.get("company_type")
        if company_type and not re.fullmatch(parts[0] + r"-[1-9][0-9]?", company_type):
            raise ValueError(f"Supplier {position} needs an official company type code for its country")
        seen.add(parts)
        queries.append(dict(zip(("countryCode", "vatNumber"), parts, strict=True))
                       | {key: supplier[field] for field, key in TRADER_KEYS.items() if supplier.get(field)}
                       | requester)
    return queries


def record_attempt(path, attempts):
    temporary = path.with_name(path.name + ".tmp")
    with os.fdopen(os.open(temporary, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as output:
        json.dump(attempts, output)
    temporary.replace(path)


@contextmanager
def exclusive(ledger):
    """Hold a sibling lock file, because the ledger itself is replaced on every attempt."""
    with open(ledger.with_name(ledger.name + ".lock"), "w") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise RuntimeError("Another live run is already using this ledger") from None
        yield


def probe_live(queries, ledger, transport, clock=lambda: datetime.now(UTC)):
    ledger = Path(ledger)
    with exclusive(ledger):
        return run_live(queries, ledger, transport, clock)


def run_live(queries, ledger, transport, clock):
    attempts = json.loads(ledger.read_text()) if ledger.exists() else {}
    counts, samples, paused = defaultdict(Counter), defaultdict(list), set()
    report = {"mode": "live", "attempted": 0, "suppressed": 0, "skipped_paused": 0, "stopped": False}
    for query in queries:
        country, vat, now = query["countryCode"], query["countryCode"] + query["vatNumber"], clock()
        if vat in attempts and now - datetime.fromisoformat(attempts[vat]) < WINDOW:
            report["suppressed"] += 1
            continue
        if country in paused:
            report["skipped_paused"] += 1
            continue
        # Record first, so an interrupted or uncertain call is not repeated.
        attempts[vat] = now.isoformat()
        record_attempt(ledger, attempts)
        (validity, reason, scope), payload, elapsed = attempt(transport, "check-vat-number", query)
        report["attempted"] += 1
        samples[country].append(elapsed)
        counts[country].update([validity] + ([f"reason_{reason}"] if reason else []))
        if validity in ("valid", "invalid"):
            if comparison_value(payload.get("requestIdentifier")):
                counts[country]["reference_issued"] += 1
        if validity == "valid":
            counts[country].update(f"{field}_returned" for field in ("name", "address")
                                   if comparison_value(payload.get(field)))
            counts[country].update(f"{key}Match_{payload[key + 'Match']}" for key in TRADER_KEYS.values()
                                   if key in query and payload.get(key + "Match") in ("VALID", "INVALID", "NOT_PROCESSED"))
            returned, submitted = (comparison_value(value) for value in (payload.get("name"), query.get("traderName")))
            if returned and submitted:
                counts[country]["name_same" if returned == submitted else "name_differs"] += 1
        if scope == "country":
            paused.add(country)
        if scope == "global":
            report["stopped"] = True
            break
    return report | {"by_country": {country: dict(count) for country, count in counts.items()},
                     "latency_ms": latency([value for values in samples.values() for value in values]),
                     "latency_ms_by_country": {country: latency(values) for country, values in samples.items()}}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--country", action="append", help="country code for the test service (default AT, DE)")
    parser.add_argument("--live", type=Path, metavar="APPROVED", help="send real lookups for this approved JSON list")
    parser.add_argument("--ledger", type=Path, help="attempt ledger, required with --live")
    args = parser.parse_args()
    if bool(args.live) != bool(args.ledger):
        parser.error("--live and --ledger must be used together")
    if args.live:
        report = probe_live(load_approved(args.live), args.ledger, official)
    else:
        report = probe_test_service(official, args.country or ["AT", "DE"])
    print(json.dumps(report, indent=2))
    return 1 if report.get("mismatches") else 0


if __name__ == "__main__":
    raise SystemExit(main())
