#!/usr/bin/env bash
# Keep the suite's exit code for Actions and its own execution interval for Quest.
set -euo pipefail

echo "started=$(date -u +%Y-%m-%dT%H:%M:%SZ)" >>"$GITHUB_OUTPUT"
status=0
nix develop --command quest test --all --only "$FAST_SUITE" --report "$RUNNER_TEMP/$FAST_SUITE" || status=$?
echo "ended=$(date -u +%Y-%m-%dT%H:%M:%SZ)" >>"$GITHUB_OUTPUT"
exit "$status"
