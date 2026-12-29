#!/usr/bin/env bash
# Zero-residue check for removed legacy brand references in the working tree.
set -euo pipefail
cd "$(dirname "$0")/.."
pattern='\b[Pp][Ii]\b|\.p[i](/|\b)|\b[P][I]_[A-Z0-9_]+|p[i]\.dev|packages/coding-[a]gent|marioz[e]chner'
if rg -n --hidden --glob '!target/**' --glob '!.git/**' -e "$pattern" .; then
  echo "legacy brand references found" >&2
  exit 1
fi
echo "legacy brand check: clean"
