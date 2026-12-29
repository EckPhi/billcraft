#!/usr/bin/env bash
# Installs Ubuntu packages on a CI runner without waiting for a stalled download.
# Usage: scripts/ci-apt-install.sh <package>...
set -euo pipefail

# Only the download is cut off. Stopping dpkg halfway would leave the system broken.
download() {
  sudo timeout --kill-after=10 90 apt-get -o Acquire::Retries=2 -o Acquire::http::Timeout=20 "$@"
}

for attempt in 1 2 3; do
  if download update && download install --yes --download-only "$@"; then
    sudo apt-get install --yes --no-download "$@"
    exit
  fi
  echo "::warning::Package download failed or stalled (attempt $attempt of 3)"
  sleep 5
done
exit 1
