#!/usr/bin/env bash
set -euo pipefail

# install-agent-ops.sh - Hardened, idempotent macOS installer for ~/agent-ops v2.
# Compatible with macOS bash 3.2+ and Linux bash 4/5.

OPS_ROOT="${OPS_ROOT:-$HOME/agent-ops}"
TPF_REPO="${TPF_REPO:-$HOME/Documents/dev/tpf}"
HOPLON_REPO="${HOPLON_REPO:-$HOME/Documents/dev/Hoplon}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
SYNC_SRC="${SYNC_SRC:-$SCRIPT_DIR/agent-ops-sync.sh}"

NODE_FALLBACKS=0
MODE="dry-run"
FORCE_ONLINE=0
HOPLON_BIN=""
SEED_GEMINI_GITCONFIG=0

QUARANTINE_PATTERNS=(
  "brickbuilder-ai"
  "bild-fg-01"
  "models.zip"
)

usage() {
  cat <<'EOF'
Usage: install-agent-ops.sh [--dry-run|--apply] [--force-online] [--hoplon-bin DIR] [--seed-gemini-gitconfig] [-h|--help]

Options:
  --hoplon-bin DIR           Only install a self-contained Hoplon launcher and runtime in DIR.
  --seed-gemini-gitconfig    Opt-in: seed minimal [user] git identity into ~/.gemini/users/*/.gitconfig.
  --dry-run                  Preview all actions without modifying the filesystem (default).
  --apply                    Execute mutations to install/migrate ~/agent-ops v2.
  --force-online             Continue even if live tpf or mcp-server processes are running.
  -h, --help                 Show this help message.

Environment overrides:
  OPS_ROOT      Target ops root (default: $HOME/agent-ops)
  TPF_REPO      Path to tpf Rust repo (default: $HOME/Documents/dev/tpf)
  HOPLON_REPO   Path to Hoplon repo (default: $HOME/Documents/dev/Hoplon)
  SYNC_SRC      Path to agent-ops-sync.sh (default: alongside this script)

Standalone Node setup (requires Python 3.11+ and an installed tpf):
  install-agent-ops.sh --node-fallbacks [--dry-run|--apply]
  Only configure node, npm and npx for desktop sessions with a minimal PATH.
  TPF_BIN selects the target tpf executable (default: tpf on PATH).
EOF
}

parse_args() {
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --node-fallbacks)
        NODE_FALLBACKS=1
        ;;
      --hoplon-bin)
        [ -n "${2:-}" ] || { usage >&2; exit 2; }
        HOPLON_BIN="$2"
        shift
        ;;
      --dry-run)
        MODE="dry-run"
        ;;
      --apply)
        MODE="apply"
        ;;
      --force-online)
        FORCE_ONLINE=1
        ;;
      --seed-gemini-gitconfig)
        SEED_GEMINI_GITCONFIG=1
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        echo "ERROR: unknown argument '$1'" >&2
        usage >&2
        exit 2
        ;;
    esac
    shift
  done
}

log() {
  printf '%s\n' "$*"
}

canonical_path() {
  local p="$1"
  if [ -d "$p" ]; then
    (cd "$p" && pwd -P)
  else
    python3 -c 'import os, sys; print(os.path.realpath(sys.argv[1]))' "$p"
  fi
}

sha256_file() {
  local path="$1"
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$path" | awk '{print $1}'
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$path" | awk '{print $1}'
  else
    python3 -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest())' "$path"
  fi
}

copy_tree_contents() {
  local src="$1"
  local dst="$2"
  mkdir -p "$dst"
  if command -v rsync >/dev/null 2>&1; then
    rsync -a "$src/" "$dst/"
  else
    cp -Rp "$src/." "$dst/"
  fi
}

# ---------------------------------------------------------------------------
# Step 1: Pre-flight & Offline Safety
# ---------------------------------------------------------------------------
check_live_processes() {
  log "  [1.1] Checking for live tpf / mcp-server processes..."
  local matches=""
  if command -v pgrep >/dev/null 2>&1; then
    matches="$(pgrep -fl "tpf|mcp-server" 2>/dev/null \
      | awk -v self="$$" -v parent="$PPID" '$1 != self && $1 != parent' \
      | grep -v "install-agent-ops.sh" \
      | grep -v "pgrep -fl" || true)"
  else
    log "  [WARN] pgrep not found; skipping process check."
    return 0
  fi

  if [ -n "$matches" ]; then
    log "  [WARN] Live tpf / mcp-server processes detected:"
    printf '%s\n' "$matches" | sed 's/^/         /'
    if [ "$FORCE_ONLINE" -eq 1 ]; then
      log "  [WARN] --force-online set; proceeding anyway."
    elif [ "$MODE" = "apply" ]; then
      log "  [ERROR] Aborting offline install. Stop running processes or pass --force-online." >&2
      exit 1
    else
      log "  [DRY-RUN] Would abort in --apply mode unless stopped or --force-online is passed."
    fi
  else
    log "  [OK] No live tpf / mcp-server processes found."
  fi
}

checkpoint_sqlite_wal() {
  local db="$HOME/.local/share/tpf/tracking.db"
  log "  [1.2] Checking SQLite WAL checkpoint for $db..."
  if [ ! -f "$db" ]; then
    log "  [OK] No existing tracking.db found."
    return 0
  fi

  if ! command -v sqlite3 >/dev/null 2>&1; then
    log "  [WARN] sqlite3 CLI not found; cannot run PRAGMA wal_checkpoint(TRUNCATE)."
    return 0
  fi

  if [ "$MODE" = "dry-run" ]; then
    log "  [DRY-RUN] sqlite3 \"$db\" \"PRAGMA wal_checkpoint(TRUNCATE);\""
  else
    local out
    out="$(sqlite3 "$db" "PRAGMA wal_checkpoint(TRUNCATE);")"
    log "  [OK] WAL checkpoint result: $out"
  fi
}

scan_a4_quarantine() {
  local tpf_state="$HOME/.local/share/tpf"
  log "  [1.3] Scanning $tpf_state for A4-quarantined strings..."

  local total_hits=0
  local pat count

  for pat in "${QUARANTINE_PATTERNS[@]}"; do
    count=0
    local hits_summary=""

    local db="$tpf_state/tracking.db"
    if [ -f "$db" ]; then
      local db_hits=0
      if command -v sqlite3 >/dev/null 2>&1; then
        db_hits="$(sqlite3 "$db" .dump 2>/dev/null | grep -c "$pat" || true)"
      else
        db_hits="$(grep -ac "$pat" "$db" 2>/dev/null || true)"
      fi
      db_hits="${db_hits:-0}"
      if [ "$db_hits" -gt 0 ]; then
        count=$((count + db_hits))
        hits_summary="${hits_summary} tracking.db(${db_hits})"
      fi
    fi

    local sub dir_hits
    for sub in artifacts tee learn; do
      if [ -d "$tpf_state/$sub" ]; then
        dir_hits="$( { grep -ra "$pat" "$tpf_state/$sub" 2>/dev/null || true; } | wc -l | tr -d ' ')"
        dir_hits="${dir_hits:-0}"
        if [ "$dir_hits" -gt 0 ]; then
          count=$((count + dir_hits))
          hits_summary="${hits_summary} ${sub}/(${dir_hits})"
        fi
      fi
    done

    if [ "$count" -gt 0 ]; then
      log "  [CONTAMINATED] '$pat': $count hit(s) in${hits_summary}"
      total_hits=$((total_hits + count))
    else
      log "  [CLEAN]        '$pat': 0 hits"
    fi
  done

  if [ "$total_hits" -gt 0 ]; then
    log "  [SUMMARY] A4 contamination detected ($total_hits total hit(s))."
    log "            Quarantined history will NOT be copied into fab-isolated."
  else
    log "  [SUMMARY] A4 scan clean (0 hits across scanned targets)."
  fi

  local fab_dir="$OPS_ROOT/state/fab-isolated/tpf"
  local gen_dir="$OPS_ROOT/state/general/tpf"

  log "  [1.3b] Ensuring isolated state dirs..."
  if [ "$MODE" = "dry-run" ]; then
    log "  [DRY-RUN] mkdir -p \"$fab_dir\" (strictly empty, 0 copied history)"
    log "  [DRY-RUN] mkdir -p \"$gen_dir\""
    if [ -d "$tpf_state" ]; then
      log "  [DRY-RUN] migrate $tpf_state/ -> $gen_dir/ (never to $fab_dir/)"
    fi
  else
    mkdir -p "$fab_dir" "$gen_dir"
    if [ -d "$tpf_state" ]; then
      copy_tree_contents "$tpf_state" "$gen_dir"
      log "  [OK] Migrated $tpf_state -> $gen_dir"
    else
      log "  [OK] No legacy $tpf_state directory to migrate."
    fi
    local fab_count
    fab_count="$(find "$fab_dir" -mindepth 1 -maxdepth 1 2>/dev/null | wc -l | tr -d ' ')"
    if [ "$fab_count" -ne 0 ]; then
      log "  [ERROR] $fab_dir is not empty ($fab_count entries). Refusing to continue." >&2
      exit 1
    fi
    log "  [OK] $fab_dir verified strictly empty (0 entries)."
  fi
}

update_codex_writable_roots() {
  local codex_cfg="$HOME/.codex/config.toml"
  local target_tpf
  target_tpf="$(canonical_path "$OPS_ROOT/state/general/tpf")"
  log "  [1.4] Checking $codex_cfg for symlinked or old ~/.local/share/tpf writable_roots..."

  if [ ! -e "$codex_cfg" ] && [ ! -L "$codex_cfg" ]; then
    log "  [OK] No $codex_cfg present."
    return 0
  fi

  if [ -L "$codex_cfg" ]; then
    log "  [WARN] $codex_cfg is currently a symlink -> $(readlink "$codex_cfg")"
  fi

  python3 - "$codex_cfg" "$HOME" "$target_tpf" "$MODE" <<'PY' | sed 's/^/         /'
import os
import re
import sys
import tempfile

cfg_path, home, target_tpf, mode = sys.argv[1:5]
with open(cfg_path, "r", encoding="utf-8") as f:
    text = f.read()

block_re = re.compile(r'(writable_roots\s*=\s*\[)(.*?)(\])', re.DOTALL)
old_tokens = [
    os.path.join(home, ".local/share/tpf"),
    "~/.local/share/tpf",
    "$HOME/.local/share/tpf",
]

found_issues = []

def is_symlink_path(p):
    expanded = os.path.expandvars(os.path.expanduser(p))
    return os.path.islink(expanded) or (os.path.exists(expanded) and os.path.realpath(expanded) != os.path.abspath(expanded))

def replace_block(m):
    prefix, body, suffix = m.group(1), m.group(2), m.group(3)
    def replace_str(sm):
        quote = sm.group(1)
        val = sm.group(2)
        for old in old_tokens:
            if val == old or val.startswith(old + "/"):
                rel = val[len(old):]
                new_val = target_tpf + rel
                found_issues.append(f"old:{val} -> {new_val}")
                return f"{quote}{new_val}{quote}"
        if is_symlink_path(val) and "tpf" in val:
            real_val = os.path.realpath(os.path.expandvars(os.path.expanduser(val)))
            found_issues.append(f"symlink:{val} (resolves {real_val}) -> {target_tpf}")
            return f"{quote}{target_tpf}{quote}"
        return sm.group(0)
    new_body = re.sub(r'(["\'])([^"\']+)\1', replace_str, body)
    return prefix + new_body + suffix

new_text = block_re.sub(replace_block, text)

if not found_issues:
    print("CLEAN")
    sys.exit(0)

for item in found_issues:
    print(f"ISSUE: {item}")

if mode == "apply":
    d = os.path.dirname(os.path.abspath(cfg_path))
    fd, tmp = tempfile.mkstemp(prefix=".config.toml.tmp.", dir=d)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as tf:
            tf.write(new_text)
        st = os.stat(cfg_path)
        os.chmod(tmp, st.st_mode & 0o777)
        os.replace(tmp, cfg_path)
        print("UPDATED")
    except Exception:
        if os.path.exists(tmp):
            os.unlink(tmp)
        raise
else:
    print("DRY_RUN_WOULD_UPDATE")
PY
}

step1_preflight() {
  log "=== Step 1: Pre-flight & Offline Safety ==="
  check_live_processes
  checkpoint_sqlite_wal
  scan_a4_quarantine
  update_codex_writable_roots
}

# ---------------------------------------------------------------------------
# Step 2: Install Binaries & Hoplon Runtime, Read-Only
# ---------------------------------------------------------------------------

unlock_bin_and_hoplon() {
  if [ -d "$OPS_ROOT/bin" ]; then
    if [ "$MODE" = "dry-run" ]; then
      log "  [DRY-RUN] chmod u+w \"$OPS_ROOT/bin\" and existing binaries"
    else
      chmod u+w "$OPS_ROOT/bin"
      chmod u+w "$OPS_ROOT/bin"/* 2>/dev/null || true
    fi
  fi
  if [ -d "$OPS_ROOT/hoplon" ]; then
    if [ "$MODE" = "dry-run" ]; then
      log "  [DRY-RUN] chmod -R u+w \"$OPS_ROOT/hoplon\""
    else
      chmod -R u+w "$OPS_ROOT/hoplon"
    fi
  fi
}

lock_bin_and_hoplon() {
  if [ "$MODE" = "dry-run" ]; then
    log "  [DRY-RUN] chmod 0555 \"$OPS_ROOT/bin\"/* \"$OPS_ROOT/bin\""
    log "  [DRY-RUN] chmod -R a-w \"$OPS_ROOT/hoplon\""
  else
    if [ -d "$OPS_ROOT/bin" ]; then
      local f
      for f in "$OPS_ROOT/bin"/*; do
        [ -e "$f" ] && chmod 0555 "$f"
      done
      chmod 0555 "$OPS_ROOT/bin"
    fi
    if [ -d "$OPS_ROOT/hoplon" ]; then
      chmod -R a-w "$OPS_ROOT/hoplon"
    fi
  fi
}

install_tpf_binary() {
  log "  [2.1] Installing tpf binary into $OPS_ROOT/bin..."
  if [ "$MODE" = "dry-run" ]; then
    log "  [DRY-RUN] cargo install --offline --path \"$TPF_REPO\" --force --root \"$OPS_ROOT\" (fallback without --offline)"
    return 0
  fi

  mkdir -p "$OPS_ROOT/bin"
  if [ ! -d "$TPF_REPO" ]; then
    log "  [WARN] TPF_REPO not found ($TPF_REPO); skipping cargo install."
  elif ! command -v cargo >/dev/null 2>&1; then
    log "  [WARN] cargo not found; skipping cargo install."
  else
    if cargo install --offline --path "$TPF_REPO" --force --root "$OPS_ROOT"; then
      log "  [OK] cargo install --offline succeeded."
    else
      log "  [WARN] Offline cargo install failed; retrying without --offline..."
      cargo install --path "$TPF_REPO" --force --root "$OPS_ROOT"
      log "  [OK] cargo install (online fallback) succeeded."
    fi
  fi
}

retire_cargo_launchers() {
  local old="$HOME/.cargo/bin"
  # A desktop install is independent of agent-ops. Its paths may also be
  # referenced from the copied TPF config. Never remove the destination itself.
  if [ -f "$old/.hoplon-runtime/.tpf-managed" ] || [ "$old" -ef "$OPS_ROOT/bin" ]; then
    return 0
  fi
  if [ "$MODE" = "dry-run" ]; then
    log "  [DRY-RUN] Retire legacy Cargo launchers only after both replacements succeed."
    return 0
  fi
  if [ -d "$TPF_REPO" ] && command -v cargo >/dev/null 2>&1 &&
      [ -d "$HOPLON_REPO" ] && [ -x "$OPS_ROOT/bin/tpf" ] && [ -x "$OPS_ROOT/bin/hoplon" ]; then
    "$OPS_ROOT/bin/tpf" --version >/dev/null
    "$OPS_ROOT/bin/hoplon" --version >/dev/null
    rm -f "$old/tpf" "$old/hoplon"
    log "  [OK] Retired legacy Cargo launchers."
  fi
}

check_hoplon_source() {
  if [ -z "$HOPLON_BIN" ] && { [ -L "$OPS_ROOT/hoplon" ] ||
      [ "$OPS_ROOT/hoplon" -ef "$HOPLON_REPO" ] || [ -e "$OPS_ROOT/hoplon/.git" ]; }; then
    log "Expected a dedicated agent-ops runtime at $OPS_ROOT/hoplon" >&2
    return 1
  fi
  if [ -z "$HOPLON_BIN" ] && [ ! -d "$HOPLON_REPO" ]; then
    return 0
  fi
  if [ ! -f "$HOPLON_REPO/dist/bin/hoplon.js" ]; then
    log "Build Hoplon first: missing $HOPLON_REPO/dist/bin/hoplon.js" >&2
    return 1
  fi
  if [ "$MODE" = "apply" ] && ! command -v node >/dev/null 2>&1; then
    log "Node is required to run Hoplon" >&2
    return 1
  fi
}

verify_hoplon_runtime() {
  local node="$1" runtime="$2" probe="$3"
  mkdir "$probe"
  printf '%s' 'hoplon-install-ok' > "$probe/probe.txt"
  # --version returns before Tree-sitter starts. Force the candidate's own
  # grammar directory even if the checkout has working grammars elsewhere.
  "$node" "$runtime/dist/bin/hoplon.js" query see --root "$probe" \
    --grammars-dir "$runtime/vendor/grammars" --intent read_exact_text \
    --target-file probe.txt --format json --no-provenance > "$probe/result.json"
  "$node" -e '
    const reply = JSON.parse(require("node:fs").readFileSync(process.argv[1], "utf8"));
    const file = reply.data?.data?.results?.[0];
    if (!reply.ok || !reply.data?.ok || file?.content !== "hoplon-install-ok") {
      throw new Error("Staged Hoplon could not read the installation probe");
    }
  ' "$probe/result.json"
}

# Older agent-ops installs have no ownership marker. Keep unrelated files,
# including dotfiles, without inheriting stale dependencies or grammars.
preserve_runtime_extras() (
  local previous="$1" candidate="$2" path
  shopt -s dotglob nullglob
  for path in "$previous"/*; do
    case "${path##*/}" in
      dist|node_modules|package.json) continue ;;
      vendor)
        mkdir -p "$candidate/vendor"
        local asset
        for asset in "$path"/*; do
          [ "${asset##*/}" = grammars ] || cp -Rp "$asset" "$candidate/vendor/"
        done
        ;;
      *) cp -Rp "$path" "$candidate/" ;;
    esac
  done
)

stage_hoplon_runtime() (
  # Bash 3.2 can unwind function locals before an EXIT trap runs. Keep
  # the two recovery paths in this subshell for the lifetime of the trap.
  dst="$OPS_ROOT/hoplon"
  local bin="$OPS_ROOT/bin" node_bin stage=""
  if [ -n "$HOPLON_BIN" ]; then
    bin="$HOPLON_BIN"
    dst="$bin/.hoplon-runtime"
  fi
  local launcher="$bin/hoplon"
  if [ -d "$launcher" ]; then
    log "Expected a launcher file, found a directory at $launcher" >&2
    return 1
  fi
  log "  [2.2] Staging Hoplon runtime into $dst..."
  if [ -z "$HOPLON_BIN" ] && [ ! -d "$HOPLON_REPO" ]; then
    log "  [WARN] HOPLON_REPO not found ($HOPLON_REPO); skipping Hoplon staging."
    return 0
  fi
  if [ "$MODE" = "dry-run" ]; then
    log "  [DRY-RUN] Stage dist/, package.json, vendor/grammars/ and runtime dependencies."
    [ -z "$HOPLON_BIN" ] || log "  [DRY-RUN] Include Node and verify the isolated CLI."
    log "  [DRY-RUN] Write executable launcher $launcher"
    return 0
  fi

  node_bin="$(command -v node)"
  mkdir -p "$bin"
  local parent
  parent="$(canonical_path "$(dirname "$dst")")"
  work="$(mktemp -d "$parent/.hoplon-install.XXXXXX")"
  # Preserve the previous runtime on interruptions during replacement.
  cleanup_stage() {
    if [ -e "$work/launcher" ]; then
      if [ ! -d "$work/runtime" ] && [ -d "$dst" ]; then
        mv "$dst" "$work/rejected" || return 1
      fi
      if [ -d "$work/previous" ]; then
        mv "$work/previous" "$dst" || return 1
      fi
    fi
    rm -rf "$work"
  }
  trap cleanup_stage EXIT
  stage="$work/runtime"
  mkdir "$stage"
  if [ -n "$HOPLON_BIN" ]; then
    if [ -L "$dst" ] || { [ -e "$dst" ] && [ ! -f "$dst/.tpf-managed" ]; }; then
      log "Refusing to replace unmanaged $dst" >&2
      return 1
    fi
    cp -L "$node_bin" "$stage/node"
    node_bin="$stage/node"
  fi

  copy_tree_contents "$HOPLON_REPO/dist" "$stage/dist"
  if [ -f "$HOPLON_REPO/package.json" ]; then
    cp -p "$HOPLON_REPO/package.json" "$stage/package.json"
  fi
  if [ -d "$HOPLON_REPO/vendor/grammars" ]; then
    copy_tree_contents "$HOPLON_REPO/vendor/grammars" "$stage/vendor/grammars"
  fi
  # The entry point imports local modules which themselves load npm packages.
  if [ -n "$HOPLON_BIN" ] && [ -f "$HOPLON_REPO/package-lock.json" ]; then
    cp "$HOPLON_REPO/package-lock.json" "$stage/"
    npm ci --prefix "$stage" --cache "$work/npm-cache" --omit=dev --ignore-scripts --no-audit --no-fund
  elif [ -d "$HOPLON_REPO/node_modules" ]; then
    copy_tree_contents "$HOPLON_REPO/node_modules" "$stage/node_modules"
  fi

  {
    printf '%s\n' '#!/bin/bash' 'set -euo pipefail'
    if [ -n "$HOPLON_BIN" ]; then
      printf '%s\n' 'root="$(cd "$(dirname "$0")" && pwd -P)/.hoplon-runtime"' 'node_bin="$root/node"'
    else
      printf 'root=%q\nnode_bin=%q\n' "$(canonical_path "$dst")" "$node_bin"
    fi
    cat <<'EOF'
entry="$root/dist/bin/hoplon.js"
if ! (test -f "$entry" && : < "$entry") 2>/dev/null; then
  printf 'hoplon: cannot read %s\n' "$entry" >&2
  printf 'In Gemini Desktop, check that this session has %s connected. If it does, verify the Hoplon build.\n' "$root" >&2
  exit 1
fi
export HOPLON_GRAMMARS_DIR="$root/vendor/grammars"
exec "$node_bin" "$entry" "$@"
EOF
  } > "$work/launcher"
  chmod 0755 "$work/launcher"
  if [ -n "$HOPLON_BIN" ]; then
    touch "$stage/.tpf-managed"
  elif [ -d "$dst" ]; then
    preserve_runtime_extras "$dst" "$stage"
  fi
  verify_hoplon_runtime "$node_bin" "$stage" "$work/probe"
  if [ -d "$dst" ]; then
    mv "$dst" "$work/previous"
  fi
  mv "$stage" "$dst"
  mv -f "$work/launcher" "$launcher"
  log "  [OK] Staged Hoplon runtime and wrote launcher $launcher."
)

copy_tpf_config() {
  local src="$HOME/.config/tpf"
  local dst="$OPS_ROOT/config/tpf"
  log "  [2.3] Copying ~/.config/tpf/ -> $dst/..."

  if [ ! -d "$src" ]; then
    log "  [OK] No $src directory found."
    return 0
  fi

  if [ "$MODE" = "dry-run" ]; then
    [ -f "$src/config.toml" ] && log "  [DRY-RUN] cp -p \"$src/config.toml\" \"$dst/config.toml\""
    [ -d "$src/recipes" ] && log "  [DRY-RUN] copy tree \"$src/recipes\" -> \"$dst/recipes\""
    return 0
  fi

  mkdir -p "$dst"
  if [ -f "$src/config.toml" ]; then
    cp -p "$src/config.toml" "$dst/config.toml"
  fi
  if [ -d "$src/recipes" ]; then
    copy_tree_contents "$src/recipes" "$dst/recipes"
  fi
  log "  [OK] Copied tpf config into $dst."
}

write_manifest() {
  local manifest="$OPS_ROOT/MANIFEST.json"
  log "  [2.4] Writing $manifest..."

  if [ "$MODE" = "dry-run" ]; then
    log "  [DRY-RUN] Write $manifest (tpf_version, binaries.{bin/tpf,bin/hoplon}.sha256, hoplon_entry_sha256, installed_at)"
    return 0
  fi

  local tpf_bin="$OPS_ROOT/bin/tpf"
  local hoplon_entry="$OPS_ROOT/hoplon/dist/bin/hoplon.js"
  local hoplon_launcher="$OPS_ROOT/bin/hoplon"
  local tpf_version="unavailable"
  local tpf_sha="unavailable"
  local hoplon_bin_sha="unavailable"
  local hoplon_entry_sha="unavailable"
  local installed_at
  installed_at="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"

  if [ -x "$tpf_bin" ]; then
    tpf_version="$("$tpf_bin" --version 2>/dev/null | head -n 1 || echo "unknown")"
    tpf_sha="$(sha256_file "$tpf_bin")"
  fi
  if [ -f "$hoplon_launcher" ]; then
    hoplon_bin_sha="$(sha256_file "$hoplon_launcher")"
  fi
  if [ -f "$hoplon_entry" ]; then
    hoplon_entry_sha="$(sha256_file "$hoplon_entry")"
  fi

  python3 - "$manifest" "$tpf_version" "$tpf_sha" "$hoplon_bin_sha" "$hoplon_entry_sha" "$installed_at" <<'PY'
import json
import sys

path, tpf_version, tpf_sha, hoplon_bin_sha, hoplon_entry_sha, installed_at = sys.argv[1:7]
data = {
    "tpf_version": tpf_version,
    "tpf_sha256": tpf_sha,
    "hoplon_sha256": hoplon_bin_sha,
    "hoplon_entry_sha256": hoplon_entry_sha,
    "binaries": {
        "bin/tpf": {"sha256": tpf_sha},
        "bin/hoplon": {"sha256": hoplon_bin_sha},
    },
    "installed_at": installed_at,
}
with open(path, "w", encoding="utf-8") as f:
    json.dump(data, f, indent=2)
    f.write("\n")
PY
  log "  [OK] Wrote $manifest."
}

step2_install_runtime() (
  log "=== Step 2: Install Binaries & Hoplon Runtime (Read-Only) ==="
  trap lock_bin_and_hoplon EXIT
  unlock_bin_and_hoplon
  install_tpf_binary
  stage_hoplon_runtime
  copy_tpf_config
  write_manifest
)

# ---------------------------------------------------------------------------
# Step 3: Dot-Folder Support via $OPS_ROOT/dotfiles/
# ---------------------------------------------------------------------------
migrate_dotdir_sub() {
  local tool="$1"
  local sub="$2"
  local src="$HOME/.${tool}/${sub}"
  local dst="$OPS_ROOT/dotfiles/${tool}/${sub}"

  if [ -L "$src" ]; then
    local link_target
    link_target="$(readlink "$src")"
    local canon_link=""
    local canon_dst=""
    if [ -d "$src" ]; then
      canon_link="$(canonical_path "$src")"
    fi
    canon_dst="$(canonical_path "$dst")"
    if [ "$link_target" = "$dst" ] || { [ -n "$canon_link" ] && [ "$canon_link" = "$canon_dst" ]; }; then
      log "  [OK] Symlink already correct: $src -> $link_target"
      return 0
    fi
    log "  [WARN] $src is a symlink to unexpected target '$link_target' (expected '$dst'); skipping."
    return 0
  fi

  if [ -d "$src" ]; then
    if [ "$MODE" = "dry-run" ]; then
      log "  [DRY-RUN] Migrate real dir $src -> $dst and replace with symlink"
    else
      mkdir -p "$dst" "$(dirname "$src")"
      copy_tree_contents "$src" "$dst"
      rm -rf "$src"
      ln -s "$dst" "$src"
      log "  [OK] Migrated $src -> $dst and linked $src -> $dst"
    fi
  elif [ ! -e "$src" ]; then
    if [ "$MODE" = "dry-run" ]; then
      log "  [DRY-RUN] Ensure $dst exists and create symlink $src -> $dst"
    else
      mkdir -p "$dst" "$(dirname "$src")"
      ln -s "$dst" "$src"
      log "  [OK] Created $dst and linked $src -> $dst"
    fi
  else
    log "  [WARN] $src exists and is not a directory or symlink; skipping."
  fi
}

install_sync_tool() (
  local sync_dst="$OPS_ROOT/bin/agent-ops-sync"
  log "  [3.3] Installing agent-ops-sync into $sync_dst..."

  if [ ! -f "$SYNC_SRC" ]; then
    log "  [WARN] agent-ops-sync.sh not found at $SYNC_SRC; skipping."
    return 0
  fi

  if [ "$MODE" = "dry-run" ]; then
    log "  [DRY-RUN] Unlock $OPS_ROOT/bin, install $SYNC_SRC -> $sync_dst (0555), relock $OPS_ROOT/bin"
    log "  [DRY-RUN] Run initial sync: OPS_ROOT=\"$OPS_ROOT\" \"$sync_dst\" pull --dry-run"
    return 0
  fi

  mkdir -p "$OPS_ROOT/bin"
  # Like the runtime recovery paths, this must outlive function locals.
  sync_tmp=""
  if [ -d "$sync_dst" ]; then
    log "Expected a sync executable at $sync_dst" >&2
    return 1
  fi
  cleanup_sync() {
    if [ -n "$sync_tmp" ]; then
      rm -f "$sync_tmp" || log "  [WARN] Could not remove $sync_tmp" >&2
    fi
    chmod 0555 "$OPS_ROOT/bin"
  }
  trap cleanup_sync EXIT
  chmod u+w "$OPS_ROOT/bin"
  sync_tmp="$(mktemp "$OPS_ROOT/bin/.agent-ops-sync.XXXXXX")"
  cp -p "$SYNC_SRC" "$sync_tmp"
  chmod 0555 "$sync_tmp"
  mv -f "$sync_tmp" "$sync_dst"
  sync_tmp=""
  chmod 0555 "$OPS_ROOT/bin"
  trap - EXIT
  log "  [OK] Installed $sync_dst (mode 0555)."

  log "  [3.4] Running initial top-level dotfile sync (pull)..."
  OPS_ROOT="$OPS_ROOT" "$sync_dst" pull || {
    log "  [WARN] Initial agent-ops-sync pull reported conflicts; run '$sync_dst status' to inspect."
  }
)

step3_dotfiles() {
  log "=== Step 3: Dot-Folder Support via \$OPS_ROOT/dotfiles/ ==="
  log "  [3.1] Ensuring \$OPS_ROOT/dotfiles/{gemini,claude,codex}..."
  if [ "$MODE" = "dry-run" ]; then
    log "  [DRY-RUN] mkdir -p \"$OPS_ROOT/dotfiles/gemini\" \"$OPS_ROOT/dotfiles/claude\" \"$OPS_ROOT/dotfiles/codex\""
  else
    mkdir -p "$OPS_ROOT/dotfiles/gemini" "$OPS_ROOT/dotfiles/claude" "$OPS_ROOT/dotfiles/codex"
  fi

  log "  [3.2] Migrating operational subdirectories (never touches ~/.gemini/users or ~/.gemini/tasks)..."
  migrate_dotdir_sub "gemini" "hooks"
  migrate_dotdir_sub "gemini" "skills"
  migrate_dotdir_sub "claude" "hooks"
  migrate_dotdir_sub "claude" "commands"

  install_sync_tool
}

seed_gemini_sandbox_gitconfig() {
  log "=== Step 4 (Opt-In): Seed Minimal Git Identity in Gemini Sandbox Homes ==="
  local users_root="${GEMINI_USERS_ROOT:-$HOME/.gemini/users}"
  python3 - "$MODE" "$users_root" <<'PY'
import errno
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from contextlib import contextmanager

mode = sys.argv[1]
users_root = sys.argv[2]

O_NOFOLLOW = os.O_NOFOLLOW
O_DIRECTORY = os.O_DIRECTORY
euid = os.geteuid()
LOCK = ".gitconfig.lock"

# Read both global files in Git's normal order, without repository, system,
# command-line overrides or trace settings from the invoking shell.
git_env = {k: os.environ[k] for k in ("HOME", "PATH", "XDG_CONFIG_HOME") if k in os.environ}
git_env["GIT_CONFIG_NOSYSTEM"] = "1"


def fail(msg: str, code: int = 1) -> "None":
    print(f"  [ERROR] {msg}", file=sys.stderr)
    sys.exit(code)


def git_config(action, *args, missing_ok=False, env=git_env):
    # A CalledProcessError contains argv (including the host name or email).
    # Never forward Git diagnostics or echo the command on failure.
    proc = subprocess.run(
        ["git", "config", *args],
        cwd=stage_dir,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        env=env,
    )
    if proc.returncode == 0:
        return os.fsdecode(proc.stdout).rstrip("\r\n")
    if missing_ok and proc.returncode == 1:
        return None
    fail(f"Failed to {action} (git config exit {proc.returncode}).")


def lstat_at(directory, name):
    try:
        return os.lstat(name, dir_fd=directory)
    except FileNotFoundError:
        return None


def has_xdg_config(user_fd):
    # Do not resolve links or read alternate sandbox files from the host.
    directory = os.dup(user_fd)
    try:
        for component in (".config", "git"):
            child = os.open(component, os.O_RDONLY | O_DIRECTORY | O_NOFOLLOW, dir_fd=directory)
            os.close(directory)
            directory = child
        return any(lstat_at(directory, name) is not None for name in ("config", "config.lock"))
    except FileNotFoundError:
        return False
    except OSError:
        return True  # Uninspectable or symlinked path. Leave this user alone.
    finally:
        os.close(directory)


def version(st):
    if st is None:
        return None
    return (st.st_dev, st.st_ino, st.st_mode, st.st_uid, st.st_size, st.st_mtime_ns, st.st_ctime_ns)


@contextmanager
def config_lock(user_fd, label):
    if mode == "dry-run":
        yield None
        return
    try:
        fd = os.open(LOCK, os.O_WRONLY | os.O_CREAT | os.O_EXCL | O_NOFOLLOW, 0o600, dir_fd=user_fd)
    except FileExistsError:
        fail(f"{label} is locked. Retry after the other writer finishes.")
    try:
        yield fd
    finally:
        try:
            # After rename another Git writer may already own this name.
            current = lstat_at(user_fd, LOCK)
            if current is not None and os.path.samestat(current, os.fstat(fd)):
                os.unlink(LOCK, dir_fd=user_fd)
        finally:
            os.close(fd)


def write_all(fd: int, data: bytes) -> None:
    view = memoryview(data)
    written = 0
    while written < len(view):
        written += os.write(fd, view[written:])


def read_existing(user_fd, expected, label):
    if expected is None:
        return b""
    if not stat.S_ISREG(expected.st_mode) or expected.st_uid != euid:
        fail(f"{label} is not a regular file owned by the current user.")
    fd = os.open(".gitconfig", os.O_RDONLY | O_NOFOLLOW | os.O_NONBLOCK, dir_fd=user_fd)
    with os.fdopen(fd, "rb") as src:
        if version(os.fstat(fd)) != version(expected):
            fail(f"{label} changed during inspection.")
        return src.read()


def seed_user(user_fd, label, lock_fd):
    original = lstat_at(user_fd, ".gitconfig")
    if original is not None and stat.S_ISLNK(original.st_mode):
        print(f"  [WARN] {label} is a symlink; skipping.")
        return
    if has_xdg_config(user_fd):
        print(f"  [WARN] {label} has an alternate or inaccessible XDG config; skipping.")
        return

    existing = read_existing(user_fd, original, label)
    missing = list(host)
    if existing:
        probe = os.path.join(stage_dir, "probe.gitconfig")
        with open(probe, "wb") as dst:
            dst.write(existing)
        # A sandbox include can be relative, conditional or outside its home.
        # Detect the directive itself. Never resolve it as the host.
        options = ("--file", probe, "--no-includes")
        includes = git_config(
            f"inspect {label}", *options, "--name-only", "--get-regexp",
            r"^(include|includeif)\.", missing_ok=True,
        )
        if includes is not None:
            print(f"  [WARN] {label} contains Git includes; skipping.")
            return
        missing = [
            key for key in host
            if not git_config(f"read {key} in {label}", *options, "--get", key, missing_ok=True)
        ]
        os.unlink(probe)

    if not missing:
        print(f"  [OK] {label} already defines user.name and user.email.")
        return
    if mode == "dry-run":
        print(
            f"  [DRY-RUN] Seed minimal [user] identity from host global git config "
            f"into {label} (mode 0600, no credential helpers)"
        )
        return

    staged = os.path.join(stage_dir, "staged.gitconfig")
    with open(staged, "wb") as dst:
        dst.write(existing)
    for key in missing:
        git_config(f"write {key} for {label}", "--file", staged, "--no-includes", key, host[key])
    with open(staged, "rb") as src:
        write_all(lock_fd, src.read())
    os.unlink(staged)
    os.fchmod(lock_fd, 0o600)
    os.fsync(lock_fd)
    written = os.fstat(lock_fd)

    # Git cooperates with the lock. Also check for non-Git writers, including
    # creation, deletion, inode replacement and same-size in-place edits.
    current = lstat_at(user_fd, ".gitconfig")
    if (version(current) != version(original) or has_xdg_config(user_fd)
            or read_existing(user_fd, current, label) != existing):
        fail(f"{label} changed during seeding; leaving the concurrent edit intact.")
    if version(lstat_at(user_fd, LOCK)) != version(written):
        fail(f"{label} lock changed during seeding.")
    if original is None:
        # A link cannot overwrite a config created after the last check.
        os.link(LOCK, ".gitconfig", src_dir_fd=user_fd, dst_dir_fd=user_fd, follow_symlinks=False)
    else:
        os.replace(LOCK, ".gitconfig", src_dir_fd=user_fd, dst_dir_fd=user_fd)

    installed = lstat_at(user_fd, ".gitconfig")
    if (installed is None or not os.path.samestat(installed, written)
            or installed.st_uid != euid or stat.S_IMODE(installed.st_mode) != 0o600):
        fail(f"{label} failed post-install 0600 ownership/inode verification.")
    try:
        os.fsync(user_fd)
    except OSError as exc:
        if exc.errno not in (errno.EINVAL, errno.EBADF, errno.ENOTSUP):
            raise
    print(f"  [OK] Seeded minimal [user] identity in {label} (mode 0600).")


old_umask = os.umask(0o077)
root_fd = -1
stage_dir = ""
try:
    stage_dir = tempfile.mkdtemp(prefix="tpf-gitconfig-stage-")
    # Pin repository discovery to the empty staging directory. A ceiling
    # list cannot represent a TMPDIR containing the path separator (":").
    git_env["GIT_DIR"] = stage_dir
    # Honor a selected identity (including /dev/null) only for host reads.
    # Relative global paths are relative to the caller, not our staging area.
    host_env = git_env.copy()
    if "GIT_CONFIG_GLOBAL" in os.environ:
        selected = os.environ["GIT_CONFIG_GLOBAL"]
        host_env["GIT_CONFIG_GLOBAL"] = os.path.join(os.getcwd(), selected) if selected else ""
    host = {
        key: git_config(
            f"read host global {key}", "--includes", "--get", key, missing_ok=True, env=host_env,
        )
        for key in ("user.name", "user.email")
    }
    if not all(host.values()):
        print("  [WARN] Host git user.name or user.email is unset; skipping sandbox .gitconfig seed.")
        sys.exit(0)

    normalized_root = users_root.rstrip("/") or "/"
    parent_dir = os.path.dirname(normalized_root)
    if os.path.basename(parent_dir) == ".gemini":
        try:
            pst = os.lstat(parent_dir)
        except FileNotFoundError:
            print(f"  [OK] No {users_root} directory present; nothing to seed.")
            sys.exit(0)
        if stat.S_ISLNK(pst.st_mode):
            fail(f"{parent_dir} is a symlink; refusing to seed sandbox .gitconfig.")
        if not stat.S_ISDIR(pst.st_mode):
            fail(f"{parent_dir} is not a directory; refusing to seed sandbox .gitconfig.")
        if pst.st_uid != euid or (pst.st_mode & 0o022) != 0:
            fail(f"{parent_dir} has unsafe ownership or group/world-writable permissions.")

    try:
        root_lst = os.lstat(normalized_root)
    except FileNotFoundError:
        print(f"  [OK] No {users_root} directory present; nothing to seed.")
        sys.exit(0)

    if stat.S_ISLNK(root_lst.st_mode):
        fail(f"{users_root} is a symlink; refusing to seed sandbox .gitconfig.")
    if not stat.S_ISDIR(root_lst.st_mode):
        fail(f"{users_root} is not a directory; refusing to seed sandbox .gitconfig.")
    if root_lst.st_uid != euid or (root_lst.st_mode & 0o022) != 0:
        fail(f"{users_root} has unsafe ownership or group/world-writable permissions.")

    root_fd = os.open(normalized_root, os.O_RDONLY | O_DIRECTORY | O_NOFOLLOW)
    root_fst = os.fstat(root_fd)
    if (
        not stat.S_ISDIR(root_fst.st_mode)
        or (root_fst.st_dev, root_fst.st_ino) != (root_lst.st_dev, root_lst.st_ino)
        or root_fst.st_uid != euid
        or (root_fst.st_mode & 0o022) != 0
    ):
        fail(f"{users_root} failed descriptor ownership/mode verification.")

    for entry in sorted(os.listdir(root_fd)):
        if entry.startswith("."):
            continue
        user_dir_label = os.path.join(normalized_root, entry)
        target_label = os.path.join(user_dir_label, ".gitconfig")
        try:
            ust = os.lstat(entry, dir_fd=root_fd)
        except FileNotFoundError:
            continue
        if stat.S_ISLNK(ust.st_mode):
            print(f"  [WARN] {user_dir_label} is a symlink; skipping.")
            continue
        if not stat.S_ISDIR(ust.st_mode):
            continue
        if ust.st_uid != euid or (ust.st_mode & 0o022) != 0:
            fail(f"{user_dir_label} has unsafe ownership or group/world-writable permissions.")

        user_fd = os.open(entry, os.O_RDONLY | O_DIRECTORY | O_NOFOLLOW, dir_fd=root_fd)
        try:
            ufst = os.fstat(user_fd)
            if (
                not stat.S_ISDIR(ufst.st_mode)
                or (ufst.st_dev, ufst.st_ino) != (ust.st_dev, ust.st_ino)
                or ufst.st_uid != euid
                or (ufst.st_mode & 0o022) != 0
            ):
                fail(f"{user_dir_label} failed descriptor ownership/mode verification.")

            with config_lock(user_fd, target_label) as lock_fd:
                seed_user(user_fd, target_label, lock_fd)
        finally:
            os.close(user_fd)
finally:
    if root_fd >= 0:
        os.close(root_fd)
    if stage_dir and os.path.isdir(stage_dir):
        shutil.rmtree(stage_dir, ignore_errors=True)
    os.umask(old_umask)
PY
  log "  [INFO] Seatbelt-safe Python venv tip: uv venv --python \"\$HOME/.cargo/bin/.tpf-tools/python312/bin/python3.12\""
}

main() {
  parse_args "$@"
  if [ "$NODE_FALLBACKS" -eq 1 ]; then
    local arg
    for arg in "$@"; do
      case "$arg" in
        --node-fallbacks|--apply|--dry-run) ;;
        *) echo "ERROR: --node-fallbacks is a standalone mode" >&2; return 2 ;;
      esac
    done
    python3 -I -B "$SCRIPT_DIR/install-node-fallbacks.py" "$MODE"
    return
  fi
  check_hoplon_source
  if [ -n "$HOPLON_BIN" ]; then
    stage_hoplon_runtime
    return
  fi
  log "install-agent-ops.sh (mode=$MODE, force-online=$FORCE_ONLINE)"
  log "  OPS_ROOT:    $OPS_ROOT"
  log "  TPF_REPO:    $TPF_REPO"
  log "  HOPLON_REPO: $HOPLON_REPO"
  log ""

  step1_preflight
  log ""
  step2_install_runtime
  log ""
  step3_dotfiles
  if [ "$SEED_GEMINI_GITCONFIG" -eq 1 ]; then
    log ""
    seed_gemini_sandbox_gitconfig
  fi
  retire_cargo_launchers
  log ""
  log "Done (mode=$MODE)."
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  main "$@"
fi
