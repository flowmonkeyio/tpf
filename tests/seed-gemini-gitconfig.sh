#!/usr/bin/env bash
# Run with bash tests/seed-gemini-gitconfig.sh.
set -euo pipefail

# Scrub ambient Git and installer environment variables so developer shells cannot leak state (F17).
unset GIT_CONFIG_GLOBAL GIT_CONFIG_SYSTEM GIT_CONFIG_NOSYSTEM GIT_CONFIG_COUNT \
  GIT_DIR GIT_WORK_TREE GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL \
  GEMINI_USERS_ROOT XDG_CONFIG_HOME
while IFS= read -r var_name; do
  [ -n "$var_name" ] && unset "$var_name"
done < <(compgen -A export | grep -E '^GIT_CONFIG_(KEY|VALUE)_' || true)
export GIT_CONFIG_NOSYSTEM=1

installer="$(cd "$(dirname "$0")/.." && pwd -P)/scripts/install-agent-ops.sh"
tmp="$(mktemp -d)"
trap 'chmod -R u+w "$tmp" 2>/dev/null || true; rm -rf "$tmp"' EXIT

export HOME="$tmp/home"
mkdir -p "$HOME/.gemini/users/user1" "$HOME/.gemini/users/user2" "$HOME/.gemini/users/user_partial" "$tmp/outside"
chmod 0700 "$HOME" "$HOME/.gemini" "$HOME/.gemini/users" \
  "$HOME/.gemini/users/user1" "$HOME/.gemini/users/user2" "$HOME/.gemini/users/user_partial"

# Configure host global git identity PLUS a credential helper that must NOT be copied.
git config --global user.name "Test Sandbox Owner"
git config --global user.email "sandbox-owner@example.test"
git config --global credential.helper "osxkeychain"

# Symlinked user dir and symlinked .gitconfig must both be skipped untouched.
ln -s "$tmp/outside" "$HOME/.gemini/users/symlink_user"
echo "[user]" > "$tmp/outside/target.gitconfig"
mkdir -p "$HOME/.gemini/users/user_sym_cfg"
chmod 0700 "$HOME/.gemini/users/user_sym_cfg"
ln -s "$tmp/outside/target.gitconfig" "$HOME/.gemini/users/user_sym_cfg/.gitconfig"

# Pre-populate user2 with an explicit custom email that must not be overwritten.
git config --file "$HOME/.gemini/users/user2/.gitconfig" user.name "Custom Agent"
git config --file "$HOME/.gemini/users/user2/.gitconfig" user.email "custom@example.org"
chmod 0600 "$HOME/.gemini/users/user2/.gitconfig"

# Pre-populate user_partial with only user.name to verify atomic merge preserves existing name.
git config --file "$HOME/.gemini/users/user_partial/.gitconfig" user.name "Partial Agent"
chmod 0600 "$HOME/.gemini/users/user_partial/.gitconfig"

# 1. Default full install (without --seed-gemini-gitconfig) running REAL step3_dotfiles
# must migrate operational dotdirs while NEVER touching ~/.gemini/users/* (F17).
export OPS_ROOT="$tmp/ops" TPF_REPO="$tmp/tpf" HOPLON_REPO="$tmp/missing-hoplon"
mkdir -p "$OPS_ROOT" "$TPF_REPO"
bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  retire_cargo_launchers() { :; }
  main --apply
' test "$installer" > "$tmp/default.out"
test -d "$OPS_ROOT/dotfiles/gemini"
test -L "$HOME/.gemini/hooks"
test ! -e "$HOME/.gemini/users/user1/.gitconfig"
test ! -e "$tmp/outside/.gitconfig"

# 2. Dry-run with --seed-gemini-gitconfig previews without writing files and redacts PII (F16).
bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  retire_cargo_launchers() { :; }
  main --dry-run --seed-gemini-gitconfig
' test "$installer" > "$tmp/dry.out"
grep -Fq "[DRY-RUN] Seed minimal [user] identity from host global git config into $HOME/.gemini/users/user1/.gitconfig" "$tmp/dry.out"
if grep -Fq "Test Sandbox Owner" "$tmp/dry.out" || grep -Fq "sandbox-owner@example.test" "$tmp/dry.out"; then
  echo "Dry-run output leaked personal git identity values" >&2
  exit 1
fi
test ! -e "$HOME/.gemini/users/user1/.gitconfig"

# 3. Apply with --seed-gemini-gitconfig writes minimal [user] (atomic 0600, zero credential helpers)
# and skips symlinked dirs, symlinked .gitconfig, and already-configured user2.
bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  retire_cargo_launchers() { :; }
  main --apply --seed-gemini-gitconfig
' test "$installer" > "$tmp/apply.out"

test -f "$HOME/.gemini/users/user1/.gitconfig"
test "$(git config --file "$HOME/.gemini/users/user1/.gitconfig" --get user.name)" = "Test Sandbox Owner"
test "$(git config --file "$HOME/.gemini/users/user1/.gitconfig" --get user.email)" = "sandbox-owner@example.test"
if git config --file "$HOME/.gemini/users/user1/.gitconfig" --get credential.helper >/dev/null 2>&1; then
  echo "Unexpected credential.helper leaked into sandbox .gitconfig" >&2
  exit 1
fi

# Partial user keeps existing name and gains host email at 0600.
test "$(git config --file "$HOME/.gemini/users/user_partial/.gitconfig" --get user.name)" = "Partial Agent"
test "$(git config --file "$HOME/.gemini/users/user_partial/.gitconfig" --get user.email)" = "sandbox-owner@example.test"

python3 - "$HOME/.gemini/users/user1/.gitconfig" "$HOME/.gemini/users/user_partial/.gitconfig" <<'PY'
import sys
from pathlib import Path

for arg in sys.argv[1:]:
    mode = Path(arg).stat().st_mode & 0o777
    assert mode == 0o600, f"expected 0600 for {arg}, got {oct(mode)}"
PY

# user2 preserved untouched; symlinks untouched.
test "$(git config --file "$HOME/.gemini/users/user2/.gitconfig" --get user.email)" = "custom@example.org"
test ! -e "$tmp/outside/.gitconfig"
grep -Fq "$HOME/.gemini/users/symlink_user is a symlink; skipping" "$tmp/apply.out"
grep -Fq "$HOME/.gemini/users/user_sym_cfg/.gitconfig is a symlink; skipping" "$tmp/apply.out"

# 4. Idempotent re-run reports already defined.
bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  retire_cargo_launchers() { :; }
  main --apply --seed-gemini-gitconfig
' test "$installer" > "$tmp/rerun.out"
grep -Fq "already defines user.name and user.email" "$tmp/rerun.out"

# 5. Missing host global user.email skips cleanly with exit 0, whereas corrupt host .gitconfig fails closed (F16).
missing_home="$tmp/missing_home"
mkdir -p "$missing_home/.gemini/users/user1"
chmod 0700 "$missing_home" "$missing_home/.gemini" "$missing_home/.gemini/users" "$missing_home/.gemini/users/user1"
HOME="$missing_home" git config --global user.name "Only Name"
HOME="$missing_home" bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  step3_dotfiles() { :; }
  retire_cargo_launchers() { :; }
  main --apply --seed-gemini-gitconfig
' test "$installer" > "$tmp/missing.out"
grep -Fq "Host git user.name or user.email is unset; skipping" "$tmp/missing.out"
test ! -e "$missing_home/.gemini/users/user1/.gitconfig"

corrupt_home="$tmp/corrupt_home"
mkdir -p "$corrupt_home/.gemini/users/user1"
chmod 0700 "$corrupt_home" "$corrupt_home/.gemini" "$corrupt_home/.gemini/users" "$corrupt_home/.gemini/users/user1"
printf '[user\n  broken\n' > "$corrupt_home/.gitconfig"
if HOME="$corrupt_home" bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  step3_dotfiles() { :; }
  retire_cargo_launchers() { :; }
  main --apply --seed-gemini-gitconfig
' test "$installer" > "$tmp/corrupt_host.out" 2>&1; then
  echo "Expected corrupt host .gitconfig to fail closed" >&2
  exit 1
fi

# 6. Corrupt target .gitconfig fails closed without clobbering file (F16).
mkdir -p "$HOME/.gemini/users/user_corrupt"
chmod 0700 "$HOME/.gemini/users/user_corrupt"
printf '[user\n  broken\n' > "$HOME/.gemini/users/user_corrupt/.gitconfig"
chmod 0600 "$HOME/.gemini/users/user_corrupt/.gitconfig"
if bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  step3_dotfiles() { :; }
  retire_cargo_launchers() { :; }
  main --apply --seed-gemini-gitconfig
' test "$installer" > "$tmp/corrupt_target.out" 2>&1; then
  echo "Expected corrupt target .gitconfig to fail closed" >&2
  exit 1
fi
rm -rf "$HOME/.gemini/users/user_corrupt"

# 7. Symlinked GEMINI_USERS_ROOT and world-writable GEMINI_USERS_ROOT fail closed (F10).
ln -s "$tmp/outside" "$tmp/symlink_users_root"
if GEMINI_USERS_ROOT="$tmp/symlink_users_root" bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  step3_dotfiles() { :; }
  retire_cargo_launchers() { :; }
  main --apply --seed-gemini-gitconfig
' test "$installer" > "$tmp/sym_root.out" 2>&1; then
  echo "Expected symlinked GEMINI_USERS_ROOT to fail closed" >&2
  exit 1
fi

mkdir -p "$tmp/world_writable_root/user1"
chmod 0777 "$tmp/world_writable_root"
if GEMINI_USERS_ROOT="$tmp/world_writable_root" bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  step3_dotfiles() { :; }
  retire_cargo_launchers() { :; }
  main --apply --seed-gemini-gitconfig
' test "$installer" > "$tmp/ww_root.out" 2>&1; then
  echo "Expected world-writable GEMINI_USERS_ROOT to fail closed" >&2
  exit 1
fi
