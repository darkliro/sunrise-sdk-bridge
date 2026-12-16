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

if [[ -z "$out" ]]; then
  id="$(sed -n 's/^[[:space:]]*id[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$manifest" | head -n 1)"
  version="$(sed -n 's/^[[:space:]]*version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$manifest" | head -n 1)"
  if [[ -z "$id" || -z "$version" ]]; then
    echo "pack-smod: unable to derive output path from $manifest" >&2
    exit 1
  fi
  out="$repo_root/dist/$id-$version.smod"
fi

cd "$repo_root"

if [[ ! -f "$src_dir/Cargo.lock" ]]; then
  cargo generate-lockfile --manifest-path "$src_dir/Cargo.toml"
fi

if [[ -n "${SUNRISE_PLUGIN_BIN:-}" ]]; then
  "$SUNRISE_PLUGIN_BIN" pack "$src_dir" "$out"
else
  cargo run --quiet --manifest-path "$repo_root/crates/sunrise-plugin-cli/Cargo.toml" -- pack "$src_dir" "$out"
fi
