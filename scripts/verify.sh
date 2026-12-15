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
POPUP=$(ls extension/.output/chrome-mv3/chunks/popup-*.js | head -1)
MANIFEST="extension/.output/chrome-mv3/manifest.json"

# FR-07: the icon must live in a shadow host, never wrap or reparent the page's input.
grep -q 'attachShadow' "$CONTENT" || fail "content script lost its shadow host"
grep -q 'data-securefox-icon-host' "$CONTENT" || fail "content script lost the icon host marker"
if grep -q 'wrapper.appendChild(this.inputElement)' "$CONTENT"; then
  fail "content script still reparents page inputs"
fi
green "  inline icon: shadow host, no DOM reparenting"

# FR-01/AC-01: the offline screen must be shipped, not just compiled in dev.
grep -q '本地服务未运行' "$POPUP" || fail "offline view missing from popup bundle"
green "  offline view present in popup bundle"

# AC-04 / AC-12 / AC-15: the new entry points must actually reach the bundle.
grep -q '填充' "$POPUP" || fail "fill button missing from popup bundle"
grep -q '密码历史' "$POPUP" || fail "password history section missing"
grep -q '收藏' "$POPUP" || fail "favorites filter missing"
grep -q '生成密码' "$POPUP" || fail "generator entry point missing"
green "  fill button / history / favorites / generator present"

# FR-08: filling must go through the native setter so frameworks observe the change.
grep -q 'getOwnPropertyDescriptor(HTMLInputElement.prototype' "$CONTENT" \
  || fail "native value setter missing from content script"
green "  native value setter present"

# FR-18: extension and CLI versions come from one place.
CARGO_VERSION=$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')
MANIFEST_VERSION=$(node -e "console.log(require('./$MANIFEST').version)")
PKG_VERSION=$(node -e "console.log(require('./extension/package.json').version)")
[[ "$CARGO_VERSION" == "$MANIFEST_VERSION" ]] \
  || fail "manifest version $MANIFEST_VERSION != Cargo $CARGO_VERSION"
[[ "$CARGO_VERSION" == "$PKG_VERSION" ]] \
  || fail "package.json version $PKG_VERSION != Cargo $CARGO_VERSION"
green "  versions agree: $CARGO_VERSION"

# FR-18: exactly one service supervisor.
if grep -rq 'brew services\|is_brew_install' Makefile cli/src 2>/dev/null; then
  fail "a Homebrew service path came back"
fi
green "  no Homebrew service path"

# FR-27: no force-push path may exist. Match the clap attribute, not prose that
# happens to mention the flag in a comment.
if grep -qE 'long[[:space:]]*=[[:space:]]*"force"' cli/src/commands/sync.rs 2>/dev/null; then
  fail "sync push exposes a --force flag"
fi
if grep -qE '"\+refs/' core/src/git_sync.rs 2>/dev/null; then
  fail "a force refspec exists in git_sync"
fi
green "  sync push has no --force"

red "MANUAL: see docs/specs/PLAN-001 §7 for the browser-only checks"
green "\nAll automated gates passed."
