#!/usr/bin/env bash
# Run with bash tests/seed-gemini-gitconfig.sh.
set -euo pipefail

installer="$(cd "$(dirname "$0")/.." && pwd -P)/scripts/install-agent-ops.sh"
tmp="$(mktemp -d)"
trap 'chmod -R u+w "$tmp" 2>/dev/null || true; rm -rf "$tmp"' EXIT

export HOME="$tmp/home"
mkdir -p "$HOME/.gemini/users/user1" "$HOME/.gemini/users/user2" "$tmp/outside"

# Configure host global git identity PLUS a credential helper that must NOT be copied.
git config --global user.name "Adi Levinshtein"
git config --global user.email "adi.levinshtein@gmail.com"
git config --global credential.helper "osxkeychain"

# Symlinked user dir and symlinked .gitconfig must both be skipped untouched.
ln -s "$tmp/outside" "$HOME/.gemini/users/symlink_user"
echo "[user]" > "$tmp/outside/target.gitconfig"
mkdir -p "$HOME/.gemini/users/user_sym_cfg"
ln -s "$tmp/outside/target.gitconfig" "$HOME/.gemini/users/user_sym_cfg/.gitconfig"

# Pre-populate user2 with an explicit custom email that must not be overwritten.
git config --file "$HOME/.gemini/users/user2/.gitconfig" user.name "Custom Agent"
git config --file "$HOME/.gemini/users/user2/.gitconfig" user.email "custom@example.org"

# 1. Default full install (without --seed-gemini-gitconfig) must NEVER touch ~/.gemini/users/*.
export OPS_ROOT="$tmp/ops" TPF_REPO="$tmp/tpf" HOPLON_REPO="$tmp/missing-hoplon"
mkdir -p "$OPS_ROOT" "$TPF_REPO"
bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  step3_dotfiles() { :; }
  retire_cargo_launchers() { :; }
  main --apply
' test "$installer" > "$tmp/default.out"
test ! -e "$HOME/.gemini/users/user1/.gitconfig"
test ! -e "$tmp/outside/.gitconfig"

# 2. Dry-run with --seed-gemini-gitconfig previews without writing files.
bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  step3_dotfiles() { :; }
  retire_cargo_launchers() { :; }
  main --dry-run --seed-gemini-gitconfig
' test "$installer" > "$tmp/dry.out"
grep -Fq "[DRY-RUN] Seed minimal [user] (Adi Levinshtein <adi.levinshtein@gmail.com>)" "$tmp/dry.out"
test ! -e "$HOME/.gemini/users/user1/.gitconfig"

# 3. Apply with --seed-gemini-gitconfig writes minimal [user] (0600, zero credential helpers)
# and skips symlinked dirs, symlinked .gitconfig, and already-configured user2.
bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  step3_dotfiles() { :; }
  retire_cargo_launchers() { :; }
  main --apply --seed-gemini-gitconfig
' test "$installer" > "$tmp/apply.out"

test -f "$HOME/.gemini/users/user1/.gitconfig"
test "$(git config --file "$HOME/.gemini/users/user1/.gitconfig" --get user.name)" = "Adi Levinshtein"
test "$(git config --file "$HOME/.gemini/users/user1/.gitconfig" --get user.email)" = "adi.levinshtein@gmail.com"
if git config --file "$HOME/.gemini/users/user1/.gitconfig" --get credential.helper >/dev/null 2>&1; then
  echo "Unexpected credential.helper leaked into sandbox .gitconfig" >&2
  exit 1
fi

python3 - "$HOME/.gemini/users/user1/.gitconfig" <<'PY'
import sys
from pathlib import Path
mode = Path(sys.argv[1]).stat().st_mode & 0o777
assert mode == 0o600, f"expected 0600, got {oct(mode)}"
PY

# user2 preserved untouched; symlinks untouched.
test "$(git config --file "$HOME/.gemini/users/user2/.gitconfig" --get user.email)" = "custom@example.org"
test ! -e "$tmp/outside/.gitconfig"
grep -Fq "is a symlink; skipping" "$tmp/apply.out"

# 4. Idempotent re-run reports already defined.
bash -c '
  source "$1"
  step1_preflight() { :; }
  step2_install_runtime() { :; }
  step3_dotfiles() { :; }
  retire_cargo_launchers() { :; }
  main --apply --seed-gemini-gitconfig
' test "$installer" > "$tmp/rerun.out"
grep -Fq "already defines user.name and user.email" "$tmp/rerun.out"
