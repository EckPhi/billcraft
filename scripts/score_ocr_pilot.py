"""Summarize BillCraft's OCR pilot results without emitting invoice values or source quotes."""
import argparse
import collections
import json
import math
from pathlib import Path


def ratio(numerator, denominator):
    return round(numerator / denominator, 4) if denominator else None


def percentile(values, threshold):
    values = sorted(values)
    return values[math.ceil(len(values) * threshold) - 1] if values else None


def score_arm(cases, arm):
    measurements = [(case, case[arm]) for case in cases if arm in case]
    if not measurements:
        return None
    scores = [measurement["scores"] for _, measurement in measurements]
    pages = [page for score in scores for page in score["text"]]
    invoice = [field for score in scores for field in score["invoice"].values()]
    payment = [field for score in scores for slip in score["slips"] for field in slip["fields"].values()]
    words = sum(page["words"] for page in pages)
    characters = sum(page["characters"] for page in pages)
    text_pages = [page for page in pages if page["characters"]]
    slip = {key: sum(score["slip_detection"][key] for score in scores) for key in ("tp", "fp", "fn")}
    latency = [measurement["ms" if arm == "hosted" else "text_ms"] for _, measurement in measurements]

    def fields(values):
        expected = [field for field in values if field["outcome"] not in ("correct_absence", "unexpected")]
        return {
            "outcomes": collections.Counter(field["outcome"] for field in values),
            "expected_page_evidence": ratio(sum(field["page_evidence"] is not None for field in expected), len(expected)),
            "expected_region_evidence": ratio(sum(field["region"] for field in expected), len(expected)),
        }

    result = {
        "cases": len(scores),
        "correct_classifications": sum(score["classification"] == score["expected_classification"] for score in scores),
        "partial": sum(score["partial"] for score in scores),
        "cer": ratio(sum(page["character_errors"] for page in text_pages), characters),
        "wer": ratio(sum(page["word_errors"] for page in text_pages), words),
        "missing_text_pages": sum(page["missing"] for page in text_pages),
        "invoice": fields(invoice),
        "payment": fields(payment),
        "slip_detection": {**slip, "precision": ratio(slip["tp"], slip["tp"] + slip["fp"]),
                           "recall": ratio(slip["tp"], slip["tp"] + slip["fn"])},
        "latency_ms": {"p50": percentile(latency, 0.5), "p95": percentile(latency, 0.95)},
        "paired_payment_amounts": collections.Counter(
            pair["comparison"] for score in scores for pair in score["paired_payment_amounts"]
        ),
    }
    invoice_payments = [score["invoice_payments"] for score in scores if score.get("invoice_payments") is not None]
    if invoice_payments:
        accounts = {key: sum(row[key] for row in invoice_payments) for key in ("tp", "fp", "fn")}
        printed_invoice_fields = [
            field for row in invoice_payments for account in row["accounts"] for field in account["fields"].values()
        ]
        result["invoice_payments"] = {
            "cases": len(invoice_payments),
            "accounts": {
                **accounts,
                "precision": ratio(accounts["tp"], accounts["tp"] + accounts["fp"]),
                "recall": ratio(accounts["tp"], accounts["tp"] + accounts["fn"]),
            },
            "fields": fields(printed_invoice_fields),
        }
    detailed = [row["detailed"] for _, row in measurements if "detailed" in row]
    if detailed:
        groups = collections.defaultdict(list)
        for row in detailed:
            for name, field in row["fields"].items():
                groups[name.partition(".")[0]].append(field)
        result["detailed"] = {
            "cases": len(detailed),
            "unscored_predictions": sum(row["unscored_predictions"] for row in detailed),
            "groups": {
                name: {
                    **fields(group),
                    "correct_page": ratio(
                        sum(field["correct_page"] is True for field in group),
                        sum(field["correct_page"] is not None for field in group),
                    ),
                }
                for name, group in sorted(groups.items())
            },
        }
    if arm == "hosted":
        assisted = [row["qr_assisted"] for _, row in measurements if "qr_assisted" in row]
        if assisted:
            result["qr_assisted"] = {
                "cases": len(assisted),
                **{key: sum(row[key] for row in assisted) for key in ("expected", "exact", "unexpected", "unreadable")},
                "retry_ms": {
                    "p50": percentile([row["ms"] for row in assisted], 0.5),
                    "p95": percentile([row["ms"] for row in assisted], 0.95),
                },
            }
        attempted = [(case, row) for case, row in measurements if case["invoice_case"]]
        successful = sum(row["status"] == "completed" for _, row in attempted)
        spend = sum(row["estimated_usd"] for _, row in attempted)
        result["cost_usd"] = {
            "estimated_total": round(sum(row["estimated_usd"] for _, row in measurements), 4),
            "reported_usage_pages": sum(row["usage_pages"] or 0 for _, row in measurements),
            "missing_usage_cases": sum(row["usage_pages"] is None for _, row in measurements),
            "estimated_per_attempted_invoice": ratio(spend, len(attempted)),
            "estimated_per_successful_invoice": ratio(spend, successful),
        }
        result["statuses"] = collections.Counter(row["status"] for _, row in measurements)
    else:
        result["intake_fields"] = collections.Counter(
            outcome for _, row in measurements for outcome in row["intake_invoice"].values()
        )
    return result


def summarize(cases):
    tags = sorted({tag for case in cases for tag in case["tags"]})
    groups = {"all": cases, **{tag: [case for case in cases if tag in case["tags"]] for tag in tags}}
    return {
        "groups": {
            tag: {
                "local": score_arm(group, "local"),
                "hosted": score_arm(group, "hosted"),
                "qr": {key: sum(case["qr"][key] for case in group) for key in ("expected", "exact", "unexpected", "unreadable")},
            }
            for tag, group in groups.items()
        },
        "failures": [
            {
                "case": case["id"], "arm": arm, "classification": scores["classification"],
                "missing_text_pages": [page["page"] for page in scores["text"] if page["missing"] and page["characters"]],
                "invoice": {key: field["outcome"] for key, field in scores["invoice"].items()
                            if field["outcome"] not in ("correct", "correct_absence")},
                "invoice_payments": [
                    {"page": account["page"], "detected": account["detected"],
                     "fields": {key: field["outcome"] for key, field in account["fields"].items()
                                if field["outcome"] not in ("correct", "correct_absence")}}
                    for account in (scores.get("invoice_payments") or {}).get("accounts", [])
                    if not account["detected"] or any(field["outcome"] not in ("correct", "correct_absence")
                                                      for field in account["fields"].values())
                ],
                "slips": [
                    {"page": slip["page"], "detected": slip["detected"],
                     "fields": {key: field["outcome"] for key, field in slip["fields"].items()
                                if field["outcome"] not in ("correct", "correct_blank")}}
                    for slip in scores["slips"]
                    if not slip["detected"] or any(field["outcome"] not in ("correct", "correct_blank")
                                                    for field in slip["fields"].values())
                ],
            }
            for case in cases for arm in ("local", "hosted") if arm in case
            for scores in [case[arm]["scores"]]
        ],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    parser.add_argument("--compare", type=Path, help="Results for the other template on the same manifest")
    args = parser.parse_args()
    results = json.loads(args.results.read_text())
    if not args.compare:
        print(json.dumps(summarize(results["cases"]), indent=2))
    else:
        other = json.loads(args.compare.read_text())
        if not results.get("manifest_sha256") or results["manifest_sha256"] != other.get("manifest_sha256"):
            parser.error("comparison requires the same frozen manifest")
        if results["hosted"] != other["hosted"] or {results["template"], other["template"]} != {"standard", "detailed"}:
            parser.error("comparison requires standard and detailed results with the same hosted mode")
        print(json.dumps({entry["template"]: summarize(entry["cases"]) for entry in (results, other)}, indent=2))
