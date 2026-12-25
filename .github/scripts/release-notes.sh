#!/usr/bin/env bash
# Print a version's section of a changelog, without its heading, or fail where it is missing or empty.
set -euo pipefail

if [[ $# -ne 2 ]]; then
    echo "usage: release-notes.sh VERSION CHANGELOG" >&2
    exit 2
fi

notes=$(awk -v heading="## [$1]" '
	/^## / { inside = index($0, heading) == 1; next }
	inside
' "$2")

if [[ ! $notes =~ [^[:space:]] ]]; then
    echo "$2 has no release notes under '## [$1]'" >&2
    exit 1
fi
printf '%s\n' "$notes"
