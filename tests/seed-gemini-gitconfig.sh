#!/usr/bin/env bash
# Run with bash tests/seed-gemini-gitconfig.sh.
set -euo pipefail

# Scrub ambient Git and installer environment variables so developer shells cannot leak state (F17).
unset GIT_CONFIG GIT_CONFIG_GLOBAL GIT_CONFIG_SYSTEM GIT_CONFIG_NOSYSTEM GIT_CONFIG_COUNT GIT_CONFIG_PARAMETERS \
  GIT_DIR GIT_COMMON_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_OBJECT_DIRECTORY GIT_TEMPLATE_DIR \
  GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL \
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
grep -Fq 'uv venv --python "$HOME/.cargo/bin/.tpf-tools/python312/bin/python3.12"' "$tmp/apply.out"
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

seed_fixture() {
  GEMINI_USERS_ROOT="$1" bash -c '
    source "$1"
    MODE="$2"
    seed_gemini_sandbox_gitconfig
  ' test "$installer" "${2:-apply}"
}

# Read both host global files and trusted relative includes. Never seed a
# repository-local or command-line identity, even when run inside a checkout.
host="$tmp/host"
mkdir -p "$host/xdg/git" "$tmp/host-users/agent"
chmod 0700 "$tmp/host-users" "$tmp/host-users/agent"
printf '[user]\n name = Global Agent\n email = fallback@example.test\n' > "$host/xdg/git/config"
printf '[include]\n path = identity.gitconfig\n' > "$host/.gitconfig"
printf '[user]\n email = included@example.test\n' > "$host/identity.gitconfig"
git init -q "$tmp/local"
git config --file "$tmp/local/.git/config" user.name "Local Agent"
(
  cd "$tmp/local"
  mkdir "time:stamp"
  TMPDIR="$PWD/time:stamp" HOME="$host" XDG_CONFIG_HOME="$host/xdg" GIT_CONFIG_COUNT=1 \
    GIT_CONFIG_KEY_0=user.email GIT_CONFIG_VALUE_0=override@example.test \
    seed_fixture "$tmp/host-users" > "$tmp/host.out"
)
seeded="$tmp/host-users/agent/.gitconfig"
test "$(git config --file "$seeded" --get user.name)" = "Global Agent"
test "$(git config --file "$seeded" --get user.email)" = "included@example.test"

# A disabled or explicitly selected global config takes precedence over HOME.
rm "$seeded"
GIT_CONFIG_GLOBAL=/dev/null seed_fixture "$tmp/host-users" > "$tmp/disabled.out"
test ! -e "$seeded"
grep -Fq "Host git user.name or user.email is unset" "$tmp/disabled.out"
(
  cd "$host"
  GIT_CONFIG_GLOBAL=xdg/git/config seed_fixture "$tmp/host-users" > "$tmp/selected.out"
)
test "$(git config --file "$seeded" --get user.email)" = "fallback@example.test"

# Never expand sandbox includes from the host or shadow an alternate identity.
alternate="$tmp/alternate"
mkdir -p "$alternate/include" "$alternate/conditional" "$alternate/xdg/.config/git" "$alternate/linked"
chmod 0700 "$alternate" "$alternate"/*
printf '[include]\n path = ./identity.gitconfig\n' > "$tmp/include.cfg"
printf '[includeIf "gitdir:~/work/"]\n path = ./work.gitconfig\n' > "$tmp/conditional.cfg"
cp "$tmp/include.cfg" "$alternate/include/.gitconfig"
cp "$tmp/conditional.cfg" "$alternate/conditional/.gitconfig"
cp "$host/xdg/git/config" "$alternate/include/identity.gitconfig"
cp "$host/xdg/git/config" "$alternate/xdg/.config/git/config"
ln -s "$tmp/outside" "$alternate/linked/.config"
for mode in dry-run apply; do
  seed_fixture "$alternate" "$mode" > "$tmp/alternate.out"
  cmp "$tmp/include.cfg" "$alternate/include/.gitconfig"
  cmp "$tmp/conditional.cfg" "$alternate/conditional/.gitconfig"
  cmp "$host/xdg/git/config" "$alternate/xdg/.config/git/config"
  test ! -e "$alternate/xdg/.gitconfig"
  test ! -e "$alternate/linked/.gitconfig"
  test -z "$(find "$alternate" -name .gitconfig.lock -print)"
done

# Duplicate keys ending in a blank value cause Git to reject the write.
# Neither stream may expose the failed command or the host identity.
mkdir -p "$tmp/duplicate/agent"
chmod 0700 "$tmp/duplicate" "$tmp/duplicate/agent"
duplicate="$tmp/duplicate/agent/.gitconfig"
for key in name email; do
  printf '[user]\n %s = custom\n %s =\n' "$key" "$key" > "$tmp/before.cfg"
  cp "$tmp/before.cfg" "$duplicate"
  if seed_fixture "$tmp/duplicate" > "$tmp/failed-write.out" 2>&1; then
    echo "Expected duplicate user.$key to fail" >&2
    exit 1
  fi
  grep -Fq "Failed to write user.$key" "$tmp/failed-write.out"
  if grep -Eq 'Test Sandbox Owner|sandbox-owner@example.test|Traceback' "$tmp/failed-write.out"; then
    echo "Git write diagnostics were not redacted" >&2
    exit 1
  fi
  cmp "$tmp/before.cfg" "$duplicate"
  test ! -e "$duplicate.lock"
done

# Respect Git's lock even when the target does not exist yet.
race_root="$tmp/race-users"
race_cfg="$race_root/user1/.gitconfig"
mkdir -p "$race_root/user1" "$tmp/race-bin"
chmod 0700 "$race_root" "$race_root/user1"
printf 'other writer\n' > "$race_cfg.lock"
if seed_fixture "$race_root" > "$tmp/locked.out" 2>&1; then
  echo "Expected an existing Git lock to block seeding" >&2
  exit 1
fi
test "$(cat "$race_cfg.lock")" = "other writer"
test ! -e "$race_cfg"
rm "$race_cfg.lock"
seed_fixture "$race_root" > "$tmp/unlocked.out"
test -s "$race_cfg"
test ! -e "$race_cfg.lock"

# Simulate a non-Git writer after the initial read, before installation.
printf '[user]\n\tname = Concurrent Writer\n' > "$tmp/concurrent.cfg"
cat > "$tmp/race-bin/git" <<'SH'
#!/usr/bin/env bash
set -eu
case "${1-}:${2-}:${3-}" in
  config:--file:*/staged.gitconfig)
    base="$(dirname "$0")/.."
    target="$base/race-users/user1/.gitconfig"
    test -f "$target.lock"
    cat "$base/concurrent.cfg" > "$target"
    ;;
esac
PATH="${PATH#*:}" exec git "$@"
SH
chmod 0700 "$tmp/race-bin/git"
for change in create edit; do
  rm "$race_cfg"
  if [ "$change" = edit ]; then
    printf '[user]\n\tname = Original Writer\n' > "$race_cfg"
  fi
  if PATH="$tmp/race-bin:$PATH" seed_fixture "$race_root" > "$tmp/$change.out" 2>&1; then
    echo "Expected concurrent $change to stop seeding" >&2
    exit 1
  fi
  cmp "$tmp/concurrent.cfg" "$race_cfg"
  test ! -e "$race_cfg.lock"
done
