#!/usr/bin/env python3
"""Tag the current commit of main and start CI for the tag, which publishes the release.

Usage: start_release.py [VERSION]

Runs in the "Release" workflow. Without VERSION, it releases the version in Cargo.toml.
"""

import json
import os
import pathlib
import re
import subprocess
import sys
import time

import bump_version

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Strict semantic versions, as build.rs requires. Docker tags allow no build metadata.
NUMBER = r"(?:0|[1-9]\d*)"
IDENTIFIER = rf"(?:{NUMBER}|\d*[A-Za-z-][0-9A-Za-z-]*)"
VERSION = re.compile(
    rf"({NUMBER})\.({NUMBER})\.({NUMBER})(?:-({IDENTIFIER}(?:\.{IDENTIFIER})*))?", re.ASCII
)

# CI publishes a test build for every push to main. They do not limit the next release.
TEST_BUILD = re.compile(r"v.+-dev\.\d+", re.ASCII)

# CI on main takes about 15 minutes, longer if runners are busy. The job's timeout is higher.
POLL_SECONDS = 30
CI_POLLS = 120
# GitHub creates the CI run a moment after the push.
NEW_RUN_POLLS = 4


class ReleaseError(Exception):
    pass


def order(version):
    """Return a sort key with the precedence of semantic versions, or None for other text."""
    match = VERSION.fullmatch(version)
    if not match:
        return None
    # A numeric part sorts before text, and a prerelease before its final version.
    prerelease = tuple(
        (0, int(part), "") if part.isdigit() else (1, 0, part)
        for part in (match[4] or "").split(".")
        if part
    )
    return tuple(int(part) for part in match.group(1, 2, 3)), not prerelease, prerelease


def source_version(root=ROOT):
    match = bump_version.ENTRIES["Cargo.toml"].search(
        (root / "Cargo.toml").read_text(encoding="utf-8")
    )
    if not match:
        raise ReleaseError("No billcraft version in Cargo.toml.")
    return match.group(2)


class GitHub:
    def __init__(self, repository):
        self.base = f"repos/{repository}"

    def call(self, path, *args):
        return subprocess.run(
            ["gh", "api", f"{self.base}/{path}", *args], capture_output=True, text=True
        )

    def api(self, path, *args):
        result = self.call(path, *args)
        if result.returncode:
            raise ReleaseError(f"GitHub refused {path}: {result.stderr.strip()}")
        return json.loads(result.stdout) if result.stdout.strip() else None

    def tags(self):
        pages = self.api("git/matching-refs/tags/v?per_page=100", "--paginate", "--slurp")
        return [ref["ref"].removeprefix("refs/tags/") for page in pages for ref in page]

    def commit(self, ref):
        return self.api(f"commits/{ref}")

    def is_published(self, tag):
        result = self.call(f"releases/tags/{tag}")
        if result.returncode == 0:
            return not json.loads(result.stdout)["draft"]
        if "HTTP 404" in result.stderr:
            return False
        raise ReleaseError(f"Could not look up the release {tag}: {result.stderr.strip()}")

    def ci_run(self, **filters):
        """Return the newest CI run that matches, or None."""
        query = "&".join(f"{name}={value}" for name, value in filters.items())
        runs = self.api(f"actions/workflows/ci.yml/runs?per_page=1&{query}")["workflow_runs"]
        return runs[0] if runs else None

    def run(self, run_id):
        return self.api(f"actions/runs/{run_id}")

    def create_tag(self, tag, sha):
        self.api("git/refs", "-f", f"ref=refs/tags/{tag}", "-f", f"sha={sha}")

    def start_ci(self, tag):
        self.api("actions/workflows/ci.yml/dispatches", "-f", f"ref={tag}")


def is_version_bump(commit):
    """CI's own version change on main. GitHub starts no CI run for it."""
    return (
        (commit["author"] or {}).get("login") == "github-actions[bot]"
        and len(commit["parents"]) == 1
        and {file["filename"] for file in commit["files"]} <= set(bump_version.ENTRIES)
    )


def find_ci_run(github, commit, sleep):
    """Return the CI run of a commit on main, or None for CI's own version change."""
    for attempt in range(NEW_RUN_POLLS + 1):
        if attempt:
            sleep(POLL_SECONDS)
        run = github.ci_run(head_sha=commit["sha"], branch="main", event="push")
        if run or is_version_bump(commit):
            return run
    raise ReleaseError(
        "CI has not run for the latest commit on main yet. Try again when it has started."
    )


def wait_for_ci(github, run, sleep):
    """Wait until a CI run has ended, and return its final state."""
    if run["status"] != "completed":
        print(
            f"Waiting for CI on main: {run['html_url']}\n"
            "Changes merged from now on are not part of this release. "
            "To include them, cancel this run and start a new one.",
            flush=True,
        )
    failures = 0
    for _ in range(CI_POLLS):
        if run["status"] == "completed":
            return run
        sleep(POLL_SECONDS)
        try:
            run = github.run(run["id"])
            failures = 0
        except ReleaseError:
            # One failed request must not end a long wait.
            failures += 1
            if failures == 5:
                raise
    if run["status"] == "completed":
        return run
    raise ReleaseError(
        f"CI on main did not finish within an hour. Try again when it has passed: {run['html_url']}"
    )


def check_tags(github, version, seen):
    """Refuse a version below an existing one, or a release without changes since the last one."""
    tags = [tag for tag in github.tags() if order(tag[1:]) and not TEST_BUILD.fullmatch(tag)]
    if not tags:
        return
    newest = max(tags, key=lambda tag: order(tag[1:]))
    if order(newest[1:]) > order(version):
        raise ReleaseError(f"v{version} is lower than {newest}. Enter a higher version.")
    stable = [tag for tag in tags if order(tag[1:])[1]]
    if stable:
        latest = max(stable, key=lambda tag: order(tag[1:]))
        if github.commit(latest)["sha"] in seen and github.is_published(latest):
            raise ReleaseError(f"Nothing new to release: main has no changes since {latest}.")


def check_main(github, version, sha, sleep):
    """Wait for CI on main. Refuse if it fails, or if the version does not suit the other tags."""
    check_tags(github, version, set())
    commit = github.commit(sha)
    seen = {sha}
    while (run := find_ci_run(github, commit, sleep)) is None:
        commit = github.commit(commit["parents"][0]["sha"])
        seen.add(commit["sha"])
    check_tags(github, version, seen)
    waited = run["status"] != "completed"
    run = wait_for_ci(github, run, sleep)
    if run["conclusion"] != "success":
        raise ReleaseError(f"CI did not pass on main: {run['html_url']}")
    if waited:
        # Someone can push a release tag by hand during the wait.
        check_tags(github, version, seen)


def start(github, version, sha, sleep=time.sleep):
    version = version.strip().removeprefix("v") or source_version()
    if order(version) is None:
        raise ReleaseError(
            f"Not a release version: {version!r}. Use a form such as 2.13.1 or 2.13.0-rc.1."
        )
    tag = f"v{version}"
    if tag in github.tags():
        if github.is_published(tag):
            raise ReleaseError(f"{tag} is already released. Enter a higher version.")
        run = github.ci_run(branch=tag)
        if run:
            raise ReleaseError(
                f"The release of {tag} was already started: {run['html_url']} "
                "If it failed, re-run its failed jobs, or fix main and enter a higher version."
            )
        if github.commit(tag)["sha"] != sha:
            raise ReleaseError(
                f"{tag} already exists for another commit, but CI was not started for it. "
                "Re-run the Release run that created it, or enter a higher version."
            )
        # An earlier attempt created the tag but could not start CI.
    else:
        # A re-run keeps the commit of the first attempt.
        if github.commit("heads/main")["sha"] != sha:
            raise ReleaseError(
                "main has changed since this run was started. Start a new one with Run workflow."
            )
        # If main changes during the wait, this still releases the commit it was started for.
        check_main(github, version, sha, sleep)
        github.create_tag(tag, sha)
    # GitHub starts no workflow for a tag created with the workflow's token, so start CI directly.
    for attempt in range(1, 4):
        try:
            github.start_ci(tag)
            return tag
        except ReleaseError as error:
            if attempt == 3:
                raise ReleaseError(
                    f"{tag} was created, but CI did not start. Re-run this job. {error}"
                ) from error
            sleep(attempt * 5)


def main(arguments):
    if len(arguments) > 1:
        sys.exit(__doc__)
    try:
        if os.environ["GITHUB_REF"] != "refs/heads/main":
            raise ReleaseError(
                "Releases are made from main. Choose the main branch and run this again."
            )
        repository = os.environ["GITHUB_REPOSITORY"]
        tag = start(GitHub(repository), "".join(arguments), os.environ["GITHUB_SHA"])
        url = f"{os.environ['GITHUB_SERVER_URL']}/{repository}"
        message = (
            f"Started the release of {tag}. When [CI]({url}/actions/workflows/ci.yml?query=branch%3A{tag}) "
            f"has passed, it appears under [Releases]({url}/releases)."
        )
        code = 0
        print(message)
    except ReleaseError as error:
        message, code = str(error), 1
        print("::error::" + message.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A"))
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        summary.write(message + "\n")
    return code


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
