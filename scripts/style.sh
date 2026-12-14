#!/usr/bin/env bash
# Enforce the per-file line ceiling for the Neo compiler sources.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

max=1000
fail=0

while IFS= read -r file; do
  lines="$(wc -l < "$file")"
  if (( lines > max )); then
    echo "style: $file has $lines lines (limit $max)" >&2
    fail=1
  fi
done < <(find src -type f -name '*.neo' | sort)

if (( fail )); then
  exit 1
fi

echo "style: all Neo sources stay within $max lines"
