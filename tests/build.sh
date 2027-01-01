#!/usr/bin/env bash
# Offline checks for scripts/build.sh helpers (no build, no upload).
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DICTATE_BUILD_HELPERS_ONLY=1 source "$root/scripts/build.sh"
state="$(mktemp)"
trap 'rm -f "$state"' EXIT
rm -f "$state"
check() { [[ "$1" == "$2" ]] || { echo "Expected $2, got $1" >&2; exit 1; }; }
check "$(next_version "$state" 0.1.0)" 0.1.1
check "$(next_version "$state" 0.1.0)" 0.1.2
check "$(next_version "$state" 0.1.0)" 0.1.3
check "$(next_version "$state" 0.2.0)" 0.2.1
echo 0.2.65535 >"$state"
if next_version "$state" 0.2.0 2>/dev/null; then echo 'Expected overflow' >&2; exit 1; fi
echo 'Build helper tests passed'
