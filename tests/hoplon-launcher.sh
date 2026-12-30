#!/usr/bin/env bash
# Run with bash tests/hoplon-launcher.sh. Stage only a disposable Hoplon runtime.
set -euo pipefail
source "$(dirname "$0")/../scripts/install-agent-ops.sh"
tmp="$(mktemp -d)"
trap 'chmod -R u+w "$tmp"; rm -rf "$tmp"' EXIT
OPS_ROOT="$tmp/agent ops"
HOPLON_REPO="$tmp/checkout"
MODE=apply
mkdir -p "$HOPLON_REPO/vendor/grammars"
echo valid > "$HOPLON_REPO/vendor/grammars/tree-sitter.wasm"
mkdir -p "$HOPLON_REPO/dist/bin" "$HOPLON_REPO/node_modules/fixture"
echo "require('fixture')" > "$HOPLON_REPO/dist/cli.js"
echo "module.exports = true" > "$HOPLON_REPO/node_modules/fixture/index.js"
cat > "$HOPLON_REPO/dist/bin/hoplon.js" <<'JS'
require('../cli');
if (process.argv[2] === '--version') process.exit(0);
if (process.argv[2] === 'query') {
  const fs = require('node:fs');
  const arg = name => process.argv[process.argv.indexOf(name) + 1];
  const wasm = arg('--grammars-dir') + '/tree-sitter.wasm';
  if (!fs.existsSync(wasm) || fs.readFileSync(wasm, 'utf8').trim() !== 'valid') {
    console.error('Invalid staged grammar');
    process.exit(42);
  }
  const content = fs.readFileSync(arg('--root') + '/' + arg('--target-file'), 'utf8');
  console.log(JSON.stringify({ok: true, data: {ok: true, data: {results: [{content}]}}}));
  process.exit(0);
}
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

mv "$tmp/disconnected" "$HOPLON_REPO"
rm "$HOPLON_REPO/vendor/grammars/tree-sitter.wasm"
if bash "$installer" --hoplon-bin "$tmp/connected" --apply 2> "$tmp/err"; then
  echo "Broken runtime replaced the working installation" >&2
  exit 1
fi
grep -q 'Invalid staged grammar' "$tmp/err"
grep -qx valid "$runtime/vendor/grammars/tree-sitter.wasm"
if compgen -G "$tmp/connected/.hoplon-install.*" > /dev/null; then
  echo "Leaked portable staging directory" >&2
  exit 1
fi
run_launcher 7

# Exercise the real full installer ordering in a new shell so that errexit
# remains active even when the test expects the child process to fail.
export HOME="$tmp/home" OPS_ROOT="$tmp/full" TPF_REPO="$tmp/tpf"
old="$HOME/.cargo/bin"
mkdir -p "$old" "$TPF_REPO" "$OPS_ROOT/bin" "$OPS_ROOT/hoplon"
echo original > "$old/tpf"
echo original > "$old/hoplon"
echo '#!/bin/sh' > "$TPF_REPO/tpf"
chmod +x "$TPF_REPO/tpf"
echo old-sync > "$OPS_ROOT/bin/agent-ops-sync"
mkdir -p "$OPS_ROOT/hoplon/vendor" "$OPS_ROOT/hoplon/dist"
echo previous > "$OPS_ROOT/hoplon/dist/old-version"
echo keep > "$OPS_ROOT/hoplon/.local-file"
echo keep > "$OPS_ROOT/hoplon/vendor/local-file"
full_install() {
  bash -c '
    source "$1"
    step1_preflight() { touch "$HOME/preflight"; }
    scenario="$2"
    step3_dotfiles() {
      SYNC_SRC="$TPF_REPO/tpf"
      if [ "$scenario" = fail-sync ]; then
        cp() { echo "sync copy failure" >&2; return 1; }
      fi
      install_sync_tool
    }
    mv() {
      if [ "$scenario" = fail-launcher ] && [ "${3:-}" = "$OPS_ROOT/bin/hoplon" ]; then
        echo "launcher replacement failure" >&2
        return 1
      fi
      command mv "$@"
    }
    cargo() { cp "$TPF_REPO/tpf" "$OPS_ROOT/bin/tpf"; }
    if [ "$2" = no-node ]; then PATH="$HOME/empty"; fi
    main --apply
  ' test "$installer" "${1:-normal}"
}

expect_failure() {
  if full_install "$1" > "$tmp/out" 2> "$tmp/err"; then
    echo "Expected failed install: $1" >&2
    exit 1
  fi
  grep -qx original "$old/tpf"
  grep -qx original "$old/hoplon"
}

mv "$HOPLON_REPO/dist" "$tmp/unbuilt"
expect_failure unbuilt
grep -q 'Build Hoplon first' "$tmp/err"
mv "$tmp/unbuilt" "$HOPLON_REPO/dist"
expect_failure no-node
grep -q 'Node is required' "$tmp/err"
test ! -e "$HOME/preflight"

echo corrupt > "$HOPLON_REPO/vendor/grammars/tree-sitter.wasm"
expect_failure bad-grammar
grep -q 'Invalid staged grammar' "$tmp/err"
test -f "$HOME/preflight"
assert_locked() {
  python3 - "$OPS_ROOT" <<'PY'
from pathlib import Path
import sys
root = Path(sys.argv[1])
for p in (root / 'bin', root / 'bin/tpf', root / 'bin/agent-ops-sync', root / 'hoplon'):
    assert p.stat().st_mode & 0o222 == 0, p
assert not list((root / 'bin').glob('.agent-ops-sync.*'))
assert not list(root.glob('.hoplon-install.*'))
PY
}
assert_locked
echo valid > "$HOPLON_REPO/vendor/grammars/tree-sitter.wasm"
expect_failure fail-launcher
grep -q 'launcher replacement failure' "$tmp/err"
grep -qx previous "$OPS_ROOT/hoplon/dist/old-version"
test ! -e "$OPS_ROOT/hoplon/dist/bin/hoplon.js"
assert_locked
expect_failure fail-sync
grep -q 'sync copy failure' "$tmp/err"
grep -qx old-sync "$OPS_ROOT/bin/agent-ops-sync"
assert_locked

mkdir "$old/.hoplon-runtime"
touch "$old/.hoplon-runtime/.tpf-managed"
full_install
grep -qx original "$old/tpf"
grep -qx original "$old/hoplon"
rm "$old/.hoplon-runtime/.tpf-managed"
full_install
test ! -e "$old/tpf"
test ! -e "$old/hoplon"
test ! -e "$OPS_ROOT/hoplon/dist/old-version"
grep -qx keep "$OPS_ROOT/hoplon/.local-file"
grep -qx keep "$OPS_ROOT/hoplon/vendor/local-file"
assert_locked
