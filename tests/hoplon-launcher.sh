#!/usr/bin/env bash
# Run with bash tests/hoplon-launcher.sh. Stage only a disposable Hoplon runtime.
set -euo pipefail
source "$(dirname "$0")/../scripts/install-agent-ops.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
OPS_ROOT="$tmp/agent ops"
HOPLON_REPO="$tmp/checkout"
MODE=apply
mkdir -p "$HOPLON_REPO/dist/bin"
cat > "$HOPLON_REPO/dist/bin/hoplon.js" <<'JS'
console.log(process.env.HOPLON_GRAMMARS_DIR);
console.log(JSON.stringify(process.argv.slice(2)));
process.exitCode = 7;
JS
stage_hoplon_runtime
runtime="$(canonical_path "$OPS_ROOT")/hoplon"
launcher="$OPS_ROOT/bin/hoplon"
run_launcher() {
  local status=0
  "$launcher" --root "two words" > "$tmp/out" 2> "$tmp/err" || status=$?
  test "$status" -eq "$1"
}

if [[ -x /usr/local/bin/node ]]; then
  run_launcher 7
  test ! -s "$tmp/err"
  printf '%s\n' "$runtime/vendor/grammars" '["--root","two words"]' | cmp - "$tmp/out"
fi

rm "$runtime/dist/bin/hoplon.js"
run_launcher 1
test ! -s "$tmp/out"
grep -Fq "cannot read $runtime/dist/bin/hoplon.js" "$tmp/err"
grep -Fq "Gemini Desktop" "$tmp/err"
grep -Fq "$runtime connected" "$tmp/err"
