#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
src_dir="${1:-$repo_root/templates/plugin-starter}"
out="${2:-}"
manifest="$src_dir/sunrise-mod.toml"

if [[ ! -f "$manifest" ]]; then
  echo "pack-smod: missing $manifest" >&2
  exit 1
fi
if [[ ! -f "$src_dir/Cargo.toml" ]]; then
  echo "pack-smod: missing $src_dir/Cargo.toml" >&2
  exit 1
fi

cd "$repo_root"
cargo run --quiet --example validate_manifest -- "$manifest"

python3 - "$src_dir" "$out" "$repo_root/dist" <<'PY'
import os
import sys
import tomllib
import zipfile

src, out, dist = sys.argv[1:4]
src = os.path.abspath(src)
if not out:
    with open(os.path.join(src, "sunrise-mod.toml"), "rb") as handle:
        manifest = tomllib.load(handle)
    out = os.path.join(dist, f"{manifest['id']}-{manifest['version']}.smod")
out = os.path.abspath(out)
os.makedirs(os.path.dirname(out), exist_ok=True)

skip_dirs = {".git", "target", ".sunrise", ".cargo", "dist"}
files = []
for root, dirs, names in os.walk(src):
    dirs[:] = sorted(name for name in dirs if name not in skip_dirs)
    for name in sorted(names):
        path = os.path.join(root, name)
        if os.path.islink(path) or not os.path.isfile(path):
            continue
        if os.path.abspath(path) == out or name.endswith(".smod"):
            continue
        files.append((path, os.path.relpath(path, src).replace(os.sep, "/")))

names = {rel for _, rel in files}
for required in ("sunrise-mod.toml", "Cargo.toml", "src/lib.rs"):
    if required not in names:
        raise SystemExit(f"pack-smod: missing required package file {required}")

tmp = out + ".tmp"
with zipfile.ZipFile(tmp, "w", compression=zipfile.ZIP_DEFLATED) as archive:
    for path, rel in files:
        archive.write(path, rel)
os.replace(tmp, out)
print(out)
PY
