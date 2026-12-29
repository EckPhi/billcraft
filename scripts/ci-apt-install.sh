#!/usr/bin/env bash
# Installs Ubuntu packages on a CI runner without waiting long for a stalled or slow mirror.
# Usage: scripts/ci-apt-install.sh <package>...
set -euo pipefail

# Only downloads are cut off. Stopping dpkg halfway would leave the system broken. APT keeps what
# it has downloaded, so the next attempt continues from there.
download() {
  sudo timeout --kill-after=10 "$limit" \
    apt-get -o Acquire::Retries=2 -o Acquire::http::Timeout=20 "$@"
}

# The last attempt gives a slow mirror enough time to finish.
limits=(90 90 300)
for attempt in 1 2 3; do
  limit=${limits[attempt - 1]}
  # Retry when any package index fails. The last attempt accepts that, so that an outage of a
  # repository that the runner image adds, such as Microsoft's, does not fail the job.
  update=(update --error-on=any)
  if [ "$attempt" = 3 ]; then update=(update); fi
  if download "${update[@]}" && download install --yes --download-only "$@"; then
    sudo apt-get install --yes --no-download "$@"
    exit
  fi
  echo "::warning::Package download failed or took over $limit seconds (attempt $attempt of 3)"
  # GitHub's images prefer the Azure mirror and list others after it.
  if [ -f "${APT_MIRRORS:=/etc/apt/apt-mirrors.txt}" ]; then
    sudo sed -i '/azure\.archive\.ubuntu\.com/d' "$APT_MIRRORS"
  fi
  sleep 5
done
exit 1
