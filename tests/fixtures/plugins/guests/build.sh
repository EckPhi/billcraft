#!/bin/sh
set -eu
cd "$(dirname "$0")"
target_dir=${CARGO_TARGET_DIR:-"$PWD/target"}
build() {
    cargo build --locked --release --target wasm32-unknown-unknown --target-dir "$target_dir" "$@"
}
publish() {
    python3 - "$1" "$target_dir/wasm32-unknown-unknown/release/billcraft_synthetic_supplier.wasm" <<'PY'
import hashlib
import json
from pathlib import Path
import sys

manifest = Path("..") / f"synthetic-{sys.argv[1]}.json"
definition = json.loads(manifest.read_text())
module = Path(sys.argv[2]).read_bytes()
definition["wasm"] = {
    "sha256": hashlib.sha256(module).hexdigest(),
}
manifest.write_text(json.dumps(definition, indent=2) + "\n")
manifest.with_suffix(".wasm").write_bytes(module)
PY
}
build
publish trade
build --features company
publish company
build --features vat
publish vat
