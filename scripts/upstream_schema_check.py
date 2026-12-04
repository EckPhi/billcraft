#!/usr/bin/env python3
"""Compare Invoice Radar's upstream plugin schema with BillCraft's supported surface.

The upstream schema is reduced to a flat "surface": plugin fields, step sections, actions
and their (nested) fields with types, enums, required lists and defaults. That surface is
checked two ways:

* against ``compat/plugin-capabilities.json``: every upstream action and field must be
  mapped to a BillCraft status (supported, differs, ignored, unsupported), and enums/types
  must stay within what the map says BillCraft handles;
* against ``compat/upstream-schema.lock.json``: the last upstream revision someone reviewed.
  Any structural change since then needs review; description-only changes are informational.

Exit codes: 0 compatible, 1 review needed, 2 the check could not run (fetch or parse failure,
or any unexpected error).

Usage:
    upstream_schema_check.py fetch --out DIR
    upstream_schema_check.py check [--schema FILE --source FILE] [--report-md F] [--report-json F]
    upstream_schema_check.py update-lock [--schema FILE --source FILE]
    upstream_schema_check.py verify-lock
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sys
import traceback
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from datetime import UTC, datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CAPABILITIES = ROOT / "compat" / "plugin-capabilities.json"
LOCK = ROOT / "compat" / "upstream-schema.lock.json"

UPSTREAM_REPO = "invoiceradar/plugins"
UPSTREAM_PATH = "schema.json"
UPSTREAM_REF = "main"

EXIT_OK = 0
EXIT_REVIEW = 1
EXIT_UNAVAILABLE = 2

STATUSES = {"supported", "differs", "ignored", "unsupported", "extension"}
# Statuses that must explain themselves.
NEEDS_NOTE = {"differs", "ignored", "unsupported", "extension"}
STRUCTURAL = (
    "types",
    "enum",
    "required",
    "mandatory",
    "variants",
    "additional",
    "actions",
    "default",
)
INFO = ("description",)


class Unavailable(Exception):
    """The check could not run: network, HTTP or parse failure. Not an incompatibility."""


# ---------------------------------------------------------------------------
# Fetching


def _get(url: str, accept: str) -> bytes:
    headers = {"Accept": accept, "User-Agent": "billcraft-upstream-schema-check"}
    token = os.environ.get("GITHUB_TOKEN")
    if token and url.startswith("https://api.github.com/"):
        headers["Authorization"] = f"Bearer {token}"
    request = urllib.request.Request(url, headers=headers)
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return response.read()
    except (urllib.error.URLError, TimeoutError, OSError) as error:
        raise Unavailable(f"fetching {url} failed: {error}") from error


def git_blob_sha(content: bytes) -> str:
    return hashlib.sha1(b"blob %d\0" % len(content) + content).hexdigest()


def fetch(repo: str = UPSTREAM_REPO, path: str = UPSTREAM_PATH, ref: str = UPSTREAM_REF):
    """Download the schema at the latest commit that touched it. Gives (bytes, source)."""
    api = f"https://api.github.com/repos/{repo}/commits?path={path}&sha={ref}&per_page=1"
    try:
        commits = json.loads(_get(api, "application/vnd.github+json"))
        commit = commits[0]["sha"]
        date = commits[0]["commit"]["committer"]["date"]
    except (ValueError, LookupError, TypeError) as error:
        raise Unavailable(f"unexpected answer from {api}: {error}") from error
    url = f"https://raw.githubusercontent.com/{repo}/{commit}/{path}"
    content = _get(url, "application/json")
    source = {
        "repo": repo,
        "path": path,
        "ref": ref,
        "commit": commit,
        "commit_date": date,
        "blob_sha": git_blob_sha(content),
        "url": url,
        "fetched_at": datetime.now(UTC).strftime("%Y-%m-%dT%H:%M:%SZ"),
    }
    return content, source


def load_schema(path: Path) -> dict:
    try:
        schema = json.loads(path.read_bytes())
    except (OSError, ValueError) as error:
        raise Unavailable(f"cannot read schema {path}: {error}") from error
    if not isinstance(schema, dict):
        raise Unavailable(f"schema {path} is not a JSON object")
    return schema


def local_source(schema_path: Path, source_path: Path | None) -> dict:
    if source_path:
        try:
            return json.loads(source_path.read_text())
        except (OSError, ValueError) as error:
            raise Unavailable(f"cannot read source {source_path}: {error}") from error
    content = schema_path.read_bytes()
    return {"path": str(schema_path), "blob_sha": git_blob_sha(content), "commit": None}


# ---------------------------------------------------------------------------
# Normalizing


def _alternatives(node):
    """The node itself or, recursively, its anyOf/oneOf branches."""
    if not isinstance(node, dict):
        return []
    branches = node.get("anyOf") or node.get("oneOf")
    if isinstance(branches, list):
        out = []
        for branch in branches:
            out.extend(_alternatives(branch))
        return out
    return [node]


def _resolve(node, root, depth: int = 0):
    """Follow a local ``$ref`` (``#/$defs/Name``) to the definition it points at."""
    while depth < 16 and isinstance(node, dict) and isinstance(node.get("$ref"), str):
        ref = node["$ref"]
        if not ref.startswith("#/"):
            break
        target = root
        for part in ref[2:].split("/"):
            target = target.get(part) if isinstance(target, dict) else None
        if target is None:
            break
        node, depth = target, depth + 1
    return node


def _action_names(node) -> list[str]:
    props = node.get("properties") if isinstance(node, dict) else None
    if not isinstance(props, dict) or not isinstance(props.get("action"), dict):
        return []
    action = props["action"]
    if "const" in action:
        return [action["const"]]
    names = action.get("enum")
    return [n for n in names if isinstance(n, str)] if isinstance(names, list) else []


def _step_variants(items, root) -> list[dict]:
    branches = (_resolve(alt, root) for alt in _alternatives(_resolve(items, root)))
    return [alt for alt in branches if _action_names(alt)]


def _is_step_list(node, root) -> bool:
    node = _resolve(node, root)
    if not isinstance(node, dict) or node.get("type") != "array":
        return False
    return bool(_step_variants(node.get("items"), root))


def _types(node, root) -> set[str]:
    out = set()
    for alt in _alternatives(_resolve(node, root)):
        if _is_step_list(alt, root):
            out.add("steps")
        elif isinstance(alt.get("type"), list):
            out.update(str(t) for t in alt["type"])
        elif "type" in alt:
            out.add(str(alt["type"]))
        elif "const" in alt:
            out.add(type(alt["const"]).__name__)
        elif alt:
            out.add("any")
    return out


def _add_enum(entry: dict, values) -> None:
    """Merge enum values, keeping their JSON type and a stable order."""
    seen = {json.dumps(v): v for v in entry.get("enum", [])}
    for value in values:
        seen.setdefault(json.dumps(value), value)
    entry["enum"] = [seen[key] for key in sorted(seen)]


def _flatten(node, path: str, surface: dict, root, depth: int = 0) -> None:
    """Describe one field (merging anyOf branches) and recurse into its children."""
    if depth > 32:
        return
    entry = surface.setdefault(path, {"types": [], "enum": [], "description": []})
    entry["types"] = sorted(set(entry["types"]) | _types(node, root))
    children: dict[str, list] = {}
    for alt in _alternatives(_resolve(node, root)):
        alt = _resolve(alt, root)
        if not isinstance(alt, dict):
            continue
        if "enum" in alt and isinstance(alt["enum"], list):
            _add_enum(entry, alt["enum"])
        if "const" in alt:
            _add_enum(entry, [alt["const"]])
        if "default" in alt:
            entry["default"] = alt["default"]
        if isinstance(alt.get("description"), str):
            entry["description"] = sorted(set(entry["description"]) | {alt["description"]})
        if _is_step_list(alt, root):
            continue
        props = alt.get("properties")
        if isinstance(props, dict):
            required = alt.get("required") or []
            for name, child in props.items():
                children.setdefault(name, []).append(child)
                if name in required:
                    entry["required"] = sorted(set(entry.get("required", [])) | {name})
        if isinstance(alt.get("additionalProperties"), dict):
            children.setdefault("*", []).append(alt["additionalProperties"])
        elif alt.get("type") == "object":
            entry["additional"] = bool(alt.get("additionalProperties", True))
        if isinstance(alt.get("items"), dict):
            children.setdefault("[]", []).append(alt["items"])
    for name, nodes in children.items():
        for child in nodes:
            _flatten(child, f"{path}.{name}", surface, root, depth + 1)


def normalize(schema: dict) -> dict:
    """Reduce a plugin JSON schema to a flat, comparable surface."""
    props = schema.get("properties")
    if not isinstance(props, dict):
        raise Unavailable("schema has no top-level properties; not a plugin schema")
    surface: dict[str, dict] = {}
    required = set(schema.get("required") or [])
    actions: dict[str, list[dict]] = {}
    for name, node in props.items():
        if _is_step_list(node, schema):
            variants = _step_variants(_resolve(node, schema).get("items"), schema)
            for variant in variants:
                for action in _action_names(variant):
                    actions.setdefault(action, []).append(variant)
            # "mandatory": the plugin must define this key. "required" stays the list of
            # required child fields, so the two never overwrite each other.
            surface[f"section.{name}"] = {
                "actions": sorted({a for v in variants for a in _action_names(v)}),
                "mandatory": name in required,
            }
        else:
            _flatten(node, f"plugin.{name}", surface, schema)
            surface[f"plugin.{name}"]["mandatory"] = name in required
    for variant in _step_variants(schema.get("$defs", {}).get("Step"), schema):
        for action in _action_names(variant):
            actions.setdefault(action, []).append(variant)
    if not actions:
        raise Unavailable("schema defines no step actions; not a plugin schema")
    for action, variants in actions.items():
        unique = {json.dumps(v, sort_keys=True): v for v in variants}.values()
        base = f"action.{action}"
        requireds = set()
        descriptions = set()
        for variant in unique:
            requireds.add(tuple(sorted(r for r in variant.get("required") or [] if r != "action")))
            for name, child in (variant.get("properties") or {}).items():
                if name != "action":
                    _flatten(child, f"{base}.{name}", surface, schema)
            if isinstance(variant.get("description"), str):
                descriptions.add(variant["description"])
        surface[base] = {
            "variants": sorted(list(r) for r in requireds),
            "additional": any(v.get("additionalProperties", True) for v in unique),
            "description": sorted(descriptions),
        }
    for entry in surface.values():
        if entry.get("description") == []:
            del entry["description"]
        if entry.get("enum") == []:
            del entry["enum"]
    return dict(sorted(surface.items()))


# ---------------------------------------------------------------------------
# Comparing


@dataclass
class Finding:
    level: str  # "review" or "info"
    kind: str
    path: str
    message: str

    def as_dict(self):
        return {"level": self.level, "kind": self.kind, "path": self.path, "message": self.message}


@dataclass
class Report:
    source: dict
    lock_source: dict | None
    findings: list[Finding] = field(default_factory=list)

    @property
    def review(self):
        return [f for f in self.findings if f.level == "review"]

    @property
    def info(self):
        return [f for f in self.findings if f.level == "info"]

    @property
    def status(self) -> str:
        return "review-needed" if self.review else "compatible"

    def exit_code(self) -> int:
        return EXIT_REVIEW if self.review else EXIT_OK


def load_capabilities(path: Path = CAPABILITIES) -> dict:
    caps = json.loads(path.read_text())
    problems = capability_problems(caps)
    if problems:
        raise ValueError(f"{path}: " + "; ".join(problems))
    return caps


def _entry(value) -> dict:
    return {"status": value} if isinstance(value, str) else dict(value)


def _walk(prefix: str, entries: dict, out: dict[str, dict]) -> None:
    for name, value in entries.items():
        entry = _entry(value)
        fields = entry.pop("fields", {})
        entry.pop("example", None)
        path = f"{prefix}.{name}"
        out[path] = entry
        _walk(path, fields, out)


def capability_entries(caps: dict) -> dict[str, dict]:
    """The capability map as a flat {surface path: entry}."""
    out: dict[str, dict] = {}
    _walk("plugin", caps.get("plugin", {}), out)
    _walk("section", caps.get("sections", {}), out)
    _walk("action", caps.get("actions", {}), out)
    return out


def capability_problems(caps: dict) -> list[str]:
    problems = []
    for path, entry in capability_entries(caps).items():
        status = entry.get("status")
        if status not in STATUSES:
            problems.append(f"{path}: unknown status {status!r}")
        elif status in NEEDS_NOTE and not entry.get("note"):
            problems.append(f"{path}: status {status} needs a note")
    for action, value in caps.get("actions", {}).items():
        example = _entry(value).get("example")
        if not isinstance(example, dict) or example.get("action") != action:
            problems.append(f"action.{action}: needs an example step for {action}")
    return problems


def _parent_status(path: str, entries: dict) -> str | None:
    parts = path.split(".")
    for end in range(len(parts) - 1, 1, -1):
        parent = entries.get(".".join(parts[:end]))
        if parent:
            return parent.get("status")
    return None


def compare_capabilities(surface: dict, caps: dict) -> list[Finding]:
    entries = capability_entries(caps)
    findings = []
    for path, desc in surface.items():
        entry = entries.get(path)
        if entry is None:
            # Children of an ignored/unsupported field or action inherit its assessment.
            if _parent_status(path, entries) in {"ignored", "unsupported"}:
                continue
            findings.append(
                Finding(
                    "review",
                    "unmapped",
                    path,
                    f"upstream defines `{path}`, which BillCraft's capability map does not cover",
                )
            )
            continue
        status = entry["status"]
        if status == "extension":
            findings.append(
                Finding(
                    "review",
                    "extension-now-upstream",
                    path,
                    f"upstream now defines `{path}`, a BillCraft extension; check the semantics agree",
                )
            )
        for key in ("enum", "types"):
            if key in entry and key in desc:
                extra = sorted(set(desc[key]) - set(entry[key]))
                if extra:
                    findings.append(
                        Finding(
                            "review",
                            f"unmapped-{key}",
                            path,
                            f"upstream allows {key} {', '.join(extra)} for `{path}`; "
                            f"BillCraft maps {', '.join(entry[key])}",
                        )
                    )
        if path.startswith("section.") and "actions" in desc:
            known = {p.split(".", 1)[1] for p in entries if p.startswith("action.")}
            missing = [a for a in desc["actions"] if a not in known]
            for action in missing:
                findings.append(
                    Finding(
                        "review",
                        "unmapped",
                        f"action.{action}",
                        f"section `{path}` allows action `{action}`, which is not mapped",
                    )
                )
    for path, entry in entries.items():
        if entry["status"] in {"supported", "differs", "ignored"} and path not in surface:
            if path.startswith(("action.", "section.", "plugin.")) and _parent_status(
                path, entries
            ) not in {"extension"}:
                findings.append(
                    Finding(
                        "info",
                        "gone-upstream",
                        path,
                        f"`{path}` is mapped as {entry['status']} but no longer in the upstream "
                        "schema; consider marking it extension",
                    )
                )
    return _dedupe(findings)


def compare_lock(surface: dict, locked: dict) -> list[Finding]:
    findings = []
    for path in sorted(set(surface) | set(locked)):
        new, old = surface.get(path), locked.get(path)
        if old is None:
            findings.append(Finding("review", "added", path, f"`{path}` was added upstream"))
            continue
        if new is None:
            findings.append(Finding("review", "removed", path, f"`{path}` was removed upstream"))
            continue
        for key in STRUCTURAL:
            if new.get(key) != old.get(key):
                findings.append(
                    Finding(
                        "review",
                        f"changed-{key}",
                        path,
                        f"`{path}` {key}: {json.dumps(old.get(key))} -> {json.dumps(new.get(key))}",
                    )
                )
        for key in INFO:
            if new.get(key) != old.get(key):
                findings.append(
                    Finding("info", f"changed-{key}", path, f"`{path}` {key} text changed")
                )
    return findings


def _dedupe(findings: list[Finding]) -> list[Finding]:
    seen, out = set(), []
    for f in findings:
        key = (f.level, f.kind, f.path)
        if key not in seen:
            seen.add(key)
            out.append(f)
    return out


def check(schema: dict, source: dict, caps: dict, lock: dict) -> Report:
    surface = normalize(schema)
    report = Report(source=source, lock_source=lock.get("source"))
    report.findings += compare_capabilities(surface, caps)
    report.findings += compare_lock(surface, lock.get("surface", {}))
    return report


# ---------------------------------------------------------------------------
# Reporting


def _revision(source: dict | None) -> str:
    if not source:
        return "none"
    commit = source.get("commit")
    if commit:
        return (
            f"[`{commit[:12]}`](https://github.com/{source['repo']}/blob/{commit}/{source['path']})"
        )
    return f"local file `{source.get('path')}` (blob `{str(source.get('blob_sha'))[:12]}`)"


def render_markdown(report: Report) -> str:
    title = {
        "compatible": "✅ Upstream plugin schema: compatible",
        "review-needed": "⚠️ Upstream plugin schema: review needed",
    }[report.status]
    lines = [
        f"## {title}",
        "",
        f"- Upstream revision checked: {_revision(report.source)}",
    ]
    if report.source.get("commit_date"):
        lines.append(f"- Upstream commit date: {report.source['commit_date']}")
    lines += [
        f"- Last reviewed revision (lock): {_revision(report.lock_source)}",
        f"- Findings: {len(report.review)} need review, {len(report.info)} informational",
        "",
        "This compares the schema's actions, fields, types and constraints with BillCraft's "
        "capability map. It does not run upstream plugins.",
    ]
    for level, heading in (("review", "Needs review"), ("info", "Informational")):
        items = [f for f in report.findings if f.level == level]
        if items:
            lines += ["", f"### {heading}", "", "| Kind | Path | Detail |", "|---|---|---|"]
            for f in items:
                detail = f.message.replace("|", "\\|")
                lines.append(f"| {f.kind} | `{f.path}` | {detail} |")
    if report.review:
        lines += [
            "",
            "### What to do",
            "",
            "1. Assess each item against `src/plugin.rs` and PLUGINS.md (Known differences).",
            "2. Map new actions or fields in `compat/plugin-capabilities.json` "
            "(supported, differs, ignored or unsupported, with a note).",
            "3. Record the review: `python3 scripts/upstream_schema_check.py update-lock`.",
        ]
    return "\n".join(lines) + "\n"


def render_json(report: Report) -> str:
    return (
        json.dumps(
            {
                "status": report.status,
                "source": report.source,
                "lock_source": report.lock_source,
                "findings": [f.as_dict() for f in report.findings],
            },
            indent=2,
            ensure_ascii=False,
        )
        + "\n"
    )


def unavailable_markdown(error: Exception) -> str:
    return (
        "## ❔ Upstream plugin schema: check could not run\n\n"
        f"{error}\n\nThe check could not run (a fetch, parse or internal failure). "
        "This is not an incompatibility.\n"
    )


# ---------------------------------------------------------------------------
# CLI


def _read_lock(path: Path) -> dict:
    try:
        return json.loads(path.read_text())
    except FileNotFoundError:
        return {}


def _write(path: str | None, text: str) -> None:
    if path:
        Path(path).parent.mkdir(parents=True, exist_ok=True)
        Path(path).write_text(text)


def _schema_and_source(args) -> tuple[dict, dict]:
    if args.schema:
        path = Path(args.schema)
        return load_schema(path), local_source(path, Path(args.source) if args.source else None)
    content, source = fetch()
    try:
        return json.loads(content), source
    except ValueError as error:
        raise Unavailable(f"upstream schema is not valid JSON: {error}") from error


def cmd_fetch(args) -> int:
    content, source = fetch()
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    (out / "schema.json").write_bytes(content)
    (out / "source.json").write_text(json.dumps(source, indent=2) + "\n")
    print(f"fetched {source['repo']}@{source['commit']} ({source['commit_date']})")
    return EXIT_OK


def cmd_check(args) -> int:
    caps = load_capabilities(Path(args.capabilities))
    schema, source = _schema_and_source(args)
    report = check(schema, source, caps, _read_lock(Path(args.lock)))
    markdown = render_markdown(report)
    _write(args.report_md, markdown)
    _write(args.report_json, render_json(report))
    print(markdown)
    return report.exit_code()


def cmd_update_lock(args) -> int:
    caps = load_capabilities(Path(args.capabilities))
    schema, source = _schema_and_source(args)
    surface = normalize(schema)
    unmapped = [f for f in compare_capabilities(surface, caps) if f.level == "review"]
    if unmapped and not args.force:
        for f in unmapped:
            print(f"- {f.path}: {f.message}", file=sys.stderr)
        print("map these in the capability file first (or pass --force)", file=sys.stderr)
        return EXIT_REVIEW
    source = {k: v for k, v in source.items() if k != "fetched_at"}
    lock = {"version": 1, "source": source, "surface": surface}
    Path(args.lock).write_text(json.dumps(lock, indent=2, ensure_ascii=False) + "\n")
    print(f"recorded {_revision(source)} in {args.lock}")
    return EXIT_OK


def cmd_verify_lock(args) -> int:
    """Offline: the reviewed surface is fully covered by the capability map."""
    caps = load_capabilities(Path(args.capabilities))
    lock = _read_lock(Path(args.lock))
    if not lock.get("surface"):
        raise Unavailable(f"{args.lock} has no surface")
    review = [f for f in compare_capabilities(lock["surface"], caps) if f.level == "review"]
    for f in review:
        print(f"- [{f.kind}] {f.path}: {f.message}")
    print(f"lock {_revision(lock.get('source'))}: {len(review)} unmapped item(s)")
    return EXIT_REVIEW if review else EXIT_OK


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)

    def common(p, schema=True):
        p.add_argument("--capabilities", default=str(CAPABILITIES))
        p.add_argument("--lock", default=str(LOCK))
        if schema:
            p.add_argument("--schema", help="local schema file instead of fetching upstream")
            p.add_argument("--source", help="source.json written by `fetch` for --schema")

    p = sub.add_parser("fetch", help="download the upstream schema and its revision")
    p.add_argument("--out", required=True)
    p.set_defaults(run=cmd_fetch)
    p = sub.add_parser("check", help="compare a schema with the capability map and lock")
    common(p)
    p.add_argument("--report-md")
    p.add_argument("--report-json")
    p.set_defaults(run=cmd_check)
    p = sub.add_parser("update-lock", help="record a schema revision as reviewed")
    common(p)
    p.add_argument("--force", action="store_true", help="record even with unmapped items")
    p.set_defaults(run=cmd_update_lock)
    p = sub.add_parser("verify-lock", help="offline: the lock is covered by the capability map")
    common(p, schema=False)
    p.set_defaults(run=cmd_verify_lock)

    args = parser.parse_args(argv)
    try:
        return args.run(args)
    except Exception as error:
        # Anything else (an unexpected schema shape, an invalid capability map, a bug here)
        # also means the check could not run. Python's own exit code for an uncaught
        # exception is 1, which would read as "review needed".
        if not isinstance(error, Unavailable):
            traceback.print_exc()
            error = Unavailable(f"unexpected error: {type(error).__name__}: {error}")
        text = unavailable_markdown(error)
        _write(getattr(args, "report_md", None), text)
        print(text, file=sys.stderr)
        return EXIT_UNAVAILABLE


if __name__ == "__main__":
    sys.exit(main())
