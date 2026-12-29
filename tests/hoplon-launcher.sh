#!/usr/bin/env bash
# Run with bash tests/hoplon-launcher.sh. Stage only a disposable Hoplon runtime.
set -euo pipefail
source "$(dirname "$0")/../scripts/install-agent-ops.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
OPS_ROOT="$tmp/agent ops"
HOPLON_REPO="$tmp/checkout"
MODE=apply
mkdir -p "$HOPLON_REPO/dist/bin" "$HOPLON_REPO/node_modules/fixture"
echo "require('fixture')" > "$HOPLON_REPO/dist/cli.js"
echo "module.exports = true" > "$HOPLON_REPO/node_modules/fixture/index.js"
cat > "$HOPLON_REPO/dist/bin/hoplon.js" <<'JS'
require('../cli');
if (process.argv[2] === '--version') process.exit(0);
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

run_launcher 7
test ! -s "$tmp/err"
printf '%s\n' "$runtime/vendor/grammars" '["--root","two words"]' | cmp - "$tmp/out"

rm "$runtime/dist/bin/hoplon.js"
run_launcher 1
test ! -s "$tmp/out"
grep -Fq "cannot read $runtime/dist/bin/hoplon.js" "$tmp/err"
grep -Fq "Gemini Desktop" "$tmp/err"
grep -Fq "$runtime connected" "$tmp/err"

bin="$tmp/desktop bin"
export HOPLON_REPO
installer="$(dirname "$0")/../scripts/install-agent-ops.sh"
bash "$installer" --hoplon-bin "$bin"
test ! -e "$bin"
bash "$installer" --hoplon-bin "$bin" --apply
bash "$installer" --hoplon-bin "$bin" --apply
mv "$bin" "$tmp/connected"
mv "$HOPLON_REPO" "$tmp/disconnected"
launcher="$tmp/connected/hoplon"
runtime="$(canonical_path "$tmp/connected")/.hoplon-runtime"
PATH=/usr/bin:/bin run_launcher 7
test ! -s "$tmp/err"
printf '%s\n' "$runtime/vendor/grammars" '["--root","two words"]' | cmp - "$tmp/out"

mkdir -p "$HOPLON_REPO/dist/bin"
echo 'process.exit(42)' > "$HOPLON_REPO/dist/bin/hoplon.js"
if bash "$installer" --hoplon-bin "$tmp/connected" --apply; then
  echo "Broken runtime replaced the working installation" >&2
  exit 1
fi
run_launcher 7
