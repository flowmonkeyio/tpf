#!/usr/bin/env bash
# Run with bash tests/node-fallbacks.sh. Requires tpf, Node and npm 7+.
set -euo pipefail
installer="$(cd "$(dirname "$0")/../scripts" && pwd -P)/install-agent-ops.sh"
tpf_bin="${TPF_BIN:-$(command -v tpf)}"
case "$tpf_bin" in /*) ;; *) tpf_bin="$PWD/$tpf_bin" ;; esac
export TPF_BIN="$tpf_bin"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

unset TPF_CONFIG_PATH TPF_CONFIG_DIR TPF_DB_PATH TPF_DATA_DIR TPF_PIPE
unset TPF_RECIPES_DIR TPF_TEE_DIR TPF_LEARN_DIR
export HOME="$tmp/desktop home" OPS_ROOT="$tmp/agent ops"
export TPF_HOME="$HOME"
export npm_config_offline=true npm_config_update_notifier=false npm_config_cache="$tmp/cache"
config="$HOME/.config/tpf/config.toml"
tools="$HOME/.cargo/bin/.tpf-tools/bin"
mkdir -p "$HOME" "$tmp/node tools" "$tmp/minimal" "$tmp/project"
for tool in node npm npx; do
  ln -s "$(command -v "$tool")" "$tmp/node tools/$tool"
done
ln -s /bin/sh "$tmp/minimal/sh"
export PATH="$tmp/node tools:$PATH"
cd "$tmp/project"

install_fallbacks() { bash "$installer" --node-fallbacks "$@"; }
expect_failure() {
  if install_fallbacks --apply "$@" > "$tmp/log" 2>&1; then
    echo "Unexpected successful install: $*" >&2
    exit 1
  fi
}

install_fallbacks
expect_failure --hoplon-bin "$tmp/hoplon"
test ! -e "$HOME/.config"
test ! -e "$HOME/.cargo"
test ! -e "$tmp/hoplon"

mkdir -p "$(dirname "$config")"
cat > "$tmp/original" <<'TOML'
# keep this comment
[fallback_executables]
rg = "/some/other/tool"

[learn]
enabled = false
TOML
cp "$tmp/original" "$config"

# A failed probe must roll back both new launchers and leave the config alone.
TPF_BIN=/usr/bin/false expect_failure
cmp "$tmp/original" "$config"
test ! -e "$tools/npm"
test ! -e "$tools/npx"
if compgen -G "$config.backup-*" > /dev/null; then
  echo "Failed probe left a backup" >&2
  exit 1
fi

install_fallbacks --apply
grep -Fxq '# keep this comment' "$config"
grep -Fxq 'rg = "/some/other/tool"' "$config"
grep -Fxq 'enabled = false' "$config"
test -x "$tools/npm"
test -x "$tools/npx"
cp -R "$HOME/.config" "$tmp/saved-config"
cp -R "$tools" "$tmp/saved-tools"
install_fallbacks --apply
diff -r "$tmp/saved-config" "$HOME/.config"
diff -r "$tmp/saved-tools" "$tools"
cmp "$tmp/original" "$config".backup-*
test ! -e "$OPS_ROOT"

# Even systems with /usr/bin/node must exercise the missing-command path.
cat > package.json <<'JSON'
{"name":"offline-probe","version":"1.0.0","scripts":{"check":"node --version"}}
JSON
desktop() { PATH="$tmp/minimal" "$tpf_bin" "$@"; }
version="$(node --version)"
test "$(desktop node --version)" = "$version"
test "$(desktop npm run --silent check)" = "$version"
test "$(desktop npx --offline -c 'node --version')" = "$version"

# An explicit config override wins. A conflict must leave both configs intact.
export TPF_CONFIG_PATH="$tmp/custom.toml"
printf '[fallback_executables]\nnode = "/other/node"\n' > "$TPF_CONFIG_PATH"
cp "$TPF_CONFIG_PATH" "$tmp/conflict"
expect_failure
cmp "$tmp/conflict" "$TPF_CONFIG_PATH"
diff -r "$tmp/saved-config" "$HOME/.config"
diff -r "$tmp/saved-tools" "$tools"
unset TPF_CONFIG_PATH

export TPF_CONFIG_DIR="$tmp/alternate"
install_fallbacks --apply
test -f "$TPF_CONFIG_DIR/config.toml"
test "$(desktop node --version)" = "$version"
diff -r "$tmp/saved-config" "$HOME/.config"
unset TPF_CONFIG_DIR

ln -s "$config" "$tmp/link.toml"
TPF_CONFIG_PATH="$tmp/link.toml" expect_failure
test -L "$tmp/link.toml"

# Do not clobber an unrelated launcher or create its sibling on failure.
rm "$tools/npm"
echo original > "$tools/npx"
expect_failure
grep -Fxq original "$tools/npx"
test ! -e "$tools/npm"
diff -r "$tmp/saved-config" "$HOME/.config"
