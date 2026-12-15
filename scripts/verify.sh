#!/usr/bin/env bash
# Single entry point for the project's verification gates.
#
# Layers:
#   1. Rust unit + integration tests (core / api / cli)
#   2. Extension type check
#   3. Extension production build
#   4. Build-artifact assertions for the invariants that are cheap to check statically
#
# Anything that genuinely needs a browser is listed in the final report and must be
# checked by hand; this script never pretends to cover it.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

green() { printf '\033[0;32m%s\033[0m\n' "$1"; }
red()   { printf '\033[0;31m%s\033[0m\n' "$1"; }
step()  { printf '\n\033[0;36m== %s ==\033[0m\n' "$1"; }

fail() { red "FAIL: $1"; exit 1; }

step "1/4 Rust tests"
cargo test --workspace 2>&1 | grep -E 'test result|running' | sed 's/^/  /'
green "  rust tests ok"

step "2/4 Extension type check"
( cd extension && node ./node_modules/typescript/bin/tsc --noEmit )
green "  tsc ok"

step "3/4 Extension build"
( cd extension && ./node_modules/.bin/wxt build >/tmp/securefox-wxt-build.log 2>&1 ) || {
  tail -20 /tmp/securefox-wxt-build.log
  fail "wxt build"
}
green "  wxt build ok"

step "4/4 Build-artifact assertions"

CONTENT="extension/.output/chrome-mv3/content-scripts/content.js"
step "4/4 Build-artifact assertions"
./scripts/assert-artifacts.sh

red "MANUAL: see docs/specs/PLAN-001 §7 for the browser-only checks"
green "\nAll automated gates passed."
