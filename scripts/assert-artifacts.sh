#!/usr/bin/env bash
# Build-artifact assertions shared by scripts/verify.sh and CI.
#
# These catch regressions a compiler cannot: a feature that exists in source but never
# reached the bundle, or an invariant (no --force, one supervisor) quietly reintroduced.
# Expects the extension to already be built and Cargo.toml version to be authoritative.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

green() { printf '\033[0;32m%s\033[0m\n' "$1"; }
red()   { printf '\033[0;31m%s\033[0m\n' "$1"; }
fail()  { red "FAIL: $1"; exit 1; }

CONTENT="extension/.output/chrome-mv3/content-scripts/content.js"
POPUP=$(ls extension/.output/chrome-mv3/chunks/popup-*.js | head -1)
MANIFEST="extension/.output/chrome-mv3/manifest.json"

[ -f "$CONTENT" ] || fail "content script not built; run the extension build first"
[ -f "$POPUP" ]   || fail "popup bundle not built; run the extension build first"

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

# PLAN-002: the password health page and its entry point must reach the bundle.
grep -q '密码健康' "$POPUP" || fail "health view missing from popup bundle"
grep -q '已泄露' "$POPUP" || fail "health sections missing from popup bundle"
grep -q '/api/audit' "$POPUP" || fail "audit endpoint call missing from popup bundle"
# ...and reachable: MainView checks `showSettings` before `showHealth`, so the settings
# page must clear its own flag when it opens the health page, or navigation is swallowed.
grep -q 'setShowSettings(false);' extension/components/MainView.tsx \
  && grep -A3 'onOpenHealth={() => {' extension/components/MainView.tsx | grep -q 'setShowSettings(false);' \
  || fail "opening the health page does not clear the settings flag (navigation is swallowed)"
green "  password health page reachable from settings"

# PLAN-003: the health page must stream over the WebSocket, not wait on one request.
grep -q 'new WebSocket' "$POPUP" || fail "health page lost its WebSocket stream"
grep -q 'wsTicket' "$POPUP" || fail "health page is not requesting a streaming audit"
green "  health page streams via WebSocket"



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

# Release notes must not send users down the sudo path we removed.
if grep -q 'usr/local/bin' .github/workflows/release.yml 2>/dev/null; then
  fail "release notes still reference /usr/local/bin"
fi
green "  release notes use the user-local install path"
