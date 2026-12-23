#!/bin/sh
set -eu
cd "$(dirname "$0")"
target_dir=${CARGO_TARGET_DIR:-"$PWD/target"}
for kind in folder webhook paperless sevdesk lexware email; do
    BILLCRAFT_EXPORTER="$kind" cargo build --locked --release --target wasm32-unknown-unknown --target-dir "$target_dir"
    python3 - "../billcraft-$kind.json" "$target_dir/wasm32-unknown-unknown/release/billcraft_exporter_guest.wasm" <<'PY'
import base64
import hashlib
import json
from pathlib import Path
import sys

manifest = Path(sys.argv[1])
definition = json.loads(manifest.read_text())
module = Path(sys.argv[2]).read_bytes()
definition["wasm"] = {
    "sha256": hashlib.sha256(module).hexdigest(),
    "base64": base64.b64encode(module).decode("ascii"),
}
manifest.write_text(json.dumps(definition, indent=2) + "\n")
PY
done
