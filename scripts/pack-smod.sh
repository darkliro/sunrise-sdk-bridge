#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
src_dir="${1:-$repo_root/templates/plugin-starter}"
out="${2:-}"
manifest="$src_dir/sunrise-mod.toml"
src_dir="$(cd "$src_dir" && pwd)"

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

export CARGO_BUILD_JOBS=2
cargo build --manifest-path "$src_dir/Cargo.toml"

if [[ ! -f "$src_dir/Cargo.lock" ]]; then
  echo "pack-smod: missing $src_dir/Cargo.lock after cargo build" >&2
  exit 1
fi

target_dir="${CARGO_TARGET_DIR:-$src_dir/target}"
if [[ "$target_dir" != /* ]]; then
  target_dir="$repo_root/$target_dir"
fi
profile_dir="$target_dir/debug"

artifact=""
for candidate in "$profile_dir"/lib*.so "$profile_dir"/*.dylib "$profile_dir"/*.dll; do
  if [[ -f "$candidate" ]]; then
    artifact="$candidate"
    break
  fi
done
if [[ -z "$artifact" ]]; then
  echo "pack-smod: no compiled library found in $profile_dir" >&2
  exit 1
fi

stage_dir="$(mktemp -d)"
cleanup() {
  rm -rf "$stage_dir"
}
trap cleanup EXIT

cp "$artifact" "$stage_dir/"
cp "$src_dir/sunrise-mod.toml" "$src_dir/Cargo.toml" "$src_dir/Cargo.lock" "$stage_dir/"
cp -R "$src_dir/src" "$stage_dir/src"

python3 - "$manifest" "$out" "$repo_root/dist" "$stage_dir" <<'PY'
import os
import sys
import tomllib
import zipfile

manifest_path, out, dist, stage = sys.argv[1:5]
with open(manifest_path, "rb") as handle:
    manifest = tomllib.load(handle)
if not out:
    out = os.path.join(dist, f"{manifest['id']}-{manifest['version']}.smod")
out = os.path.abspath(out)
os.makedirs(os.path.dirname(out), exist_ok=True)

files = []
for root, dirs, names in os.walk(stage):
    dirs[:] = sorted(dirs)
    for name in sorted(names):
        path = os.path.join(root, name)
        rel = os.path.relpath(path, stage).replace(os.sep, "/")
        if rel.endswith(".smod"):
            continue
        files.append((path, rel))

names = {rel for _, rel in files}
for required in ("sunrise-mod.toml", "Cargo.toml", "Cargo.lock", "src/lib.rs"):
    if required not in names:
        raise SystemExit(f"pack-smod: missing required package file {required}")
if not any(
    rel.startswith("lib") and rel.endswith((".so", ".dylib", ".dll"))
    for _, rel in files
):
    raise SystemExit("pack-smod: missing compiled native library")

tmp = out + ".tmp"
with zipfile.ZipFile(tmp, "w", compression=zipfile.ZIP_DEFLATED) as archive:
    for path, rel in files:
        archive.write(path, rel)
os.replace(tmp, out)
print(out)
PY
