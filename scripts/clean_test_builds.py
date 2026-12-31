#!/usr/bin/env python3
"""Delete all but the newest test builds of main: their GitHub prereleases and tags.

Usage: clean_test_builds.py

Runs in CI after a release or test build is published. Releases, release candidates and
Docker images stay.
"""

import json
import os
import sys

from start_release import TEST_BUILD, GitHub, ReleaseError, order

KEEP = 10


def outdated(tags):
    """The tags of all test builds except the newest ones, oldest first."""
    builds = [tag for tag in tags if TEST_BUILD.fullmatch(tag) and order(tag[1:])]
    return sorted(builds, key=lambda tag: order(tag[1:]))[:-KEEP]


def delete(github, path):
    result = github.call(path, "-X", "DELETE")
    # Another CI run can delete the same build at the same time.
    if result.returncode and not any(code in result.stderr for code in ("HTTP 404", "HTTP 422")):
        raise ReleaseError(f"Could not delete {path}: {result.stderr.strip()}")


def clean(github):
    deleted = []
    for tag in outdated(github.tags()):
        result = github.call(f"releases/tags/{tag}")
        if result.returncode == 0:
            release = json.loads(result.stdout)
            if not release["prerelease"]:
                continue
            delete(github, f"releases/{release['id']}")
        elif "HTTP 404" not in result.stderr:
            raise ReleaseError(f"Could not look up {tag}: {result.stderr.strip()}")
        delete(github, f"git/refs/tags/{tag}")
        deleted.append(tag)
    return deleted


if __name__ == "__main__":
    try:
        for name in clean(GitHub(os.environ["GITHUB_REPOSITORY"])):
            print(f"Deleted {name}")
    except ReleaseError as error:
        sys.exit(str(error))
