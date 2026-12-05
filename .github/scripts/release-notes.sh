#!/usr/bin/env bash
set -euo pipefail

tag="${1:?usage: release-notes.sh vX.Y.Z}"
if [[ ! "$tag" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]; then
  printf 'Invalid stable release tag: %s\n' "$tag" >&2
  exit 1
fi

notes=$(awk -v heading="## $tag" '
  $0 == heading { selected=1; next }
  selected && /^## / { exit }
  selected { print }
' CHANGELOG.md)
if [[ ! "$notes" =~ [^[:space:]] ]]; then
  printf 'No release notes for %s in CHANGELOG.md\n' "$tag" >&2
  exit 1
fi
printf '%s\n' "$notes"
