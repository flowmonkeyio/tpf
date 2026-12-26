#!/usr/bin/env bash
set -euo pipefail

# agent-ops-sync.sh - Atomic, non-symlink sync for top-level AI CLI config files.
# Compatible with macOS bash 3.2+ and Linux bash 4/5.

OPS_ROOT="${OPS_ROOT:-$HOME/agent-ops}"
DOTFILES_DIR="${DOTFILES_DIR:-$OPS_ROOT/dotfiles}"

TRACKED_FILES=(
  "gemini/settings.json"
  "gemini/GEMINI.md"
  "claude/settings.json"
  "claude/CLAUDE.md"
  "codex/config.toml"
  "codex/AGENTS.md"
)

MODE="status"
FORCE=0
DRY_RUN=0

usage() {
  cat <<'EOF'
Usage: agent-ops-sync [status|push|pull] [--force] [--dry-run] [-h|--help]

Commands:
  status   Show read-only SHA-256 drift table (default).
  push     Atomically copy from $OPS_ROOT/dotfiles/ to ~/.<tool>/.
  pull     Atomically copy from ~/.<tool>/ to $OPS_ROOT/dotfiles/.

Options:
  --force    Allow overwriting a newer destination file.
  --dry-run  Show planned push/pull actions without modifying files.
  -h, --help Show this help message.

Environment:
  OPS_ROOT      Base directory (default: $HOME/agent-ops)
  DOTFILES_DIR  Dotfiles mirror root (default: $OPS_ROOT/dotfiles)
EOF
}

parse_args() {
  local seen_cmd=0
  while [ "$#" -gt 0 ]; do
    case "$1" in
      status|push|pull)
        if [ "$seen_cmd" -eq 1 ]; then
          echo "ERROR: multiple commands specified: '$MODE' and '$1'" >&2
          exit 2
        fi
        MODE="$1"
        seen_cmd=1
        ;;
      --force)
        FORCE=1
        ;;
      --dry-run)
        DRY_RUN=1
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

short_sha() {
  local sha="$1"
  if [ -z "$sha" ] || [ "$sha" = "-" ]; then
    printf '%s' "-"
  else
    printf '%.12s' "$sha"
  fi
}

file_mtime() {
  local path="$1"
  if stat -f %m "$path" >/dev/null 2>&1; then
    stat -f %m "$path"
  else
    stat -c %Y "$path"
  fi
}

atomic_copy() {
  local src="$1"
  local dst="$2"
  local dst_dir
  local tmp

  dst_dir="$(dirname "$dst")"
  mkdir -p "$dst_dir"
  tmp="$(mktemp "${dst}.tmp.XXXXXX")"

  if ! cp -p "$src" "$tmp"; then
    rm -f "$tmp"
    echo "ERROR: failed to copy '$src' to temp file '$tmp'" >&2
    return 1
  fi

  # mv atomically replaces dst (including if dst is a symlink) without following it.
  if ! mv -f "$tmp" "$dst"; then
    rm -f "$tmp"
    echo "ERROR: failed to move temp file '$tmp' to '$dst'" >&2
    return 1
  fi
}

cmd_status() {
  printf '%-24s  %-14s  %-14s  %-9s  %s\n' "FILE" "DOTFILES_SHA" "HOME_SHA" "NEWER" "STATE"
  printf '%-24s  %-14s  %-14s  %-9s  %s\n' "------------------------" "--------------" "--------------" "---------" "-----"

  local rel ops_path home_path ops_exists home_exists ops_sha home_sha ops_mtime home_mtime
  local newer state sym_note

  for rel in "${TRACKED_FILES[@]}"; do
    ops_path="${DOTFILES_DIR}/${rel}"
    home_path="${HOME}/.${rel}"
    ops_exists=0
    home_exists=0
    ops_sha="-"
    home_sha="-"
    ops_mtime=0
    home_mtime=0
    newer="-"
    sym_note=""

    if [ -e "$ops_path" ]; then
      ops_exists=1
      ops_sha="$(sha256_file "$ops_path")"
      ops_mtime="$(file_mtime "$ops_path")"
    fi

    if [ -L "$home_path" ]; then
      sym_note=" (home is symlink)"
    fi
    if [ -e "$home_path" ]; then
      home_exists=1
      home_sha="$(sha256_file "$home_path")"
      home_mtime="$(file_mtime "$home_path")"
    fi

    if [ "$ops_exists" -eq 0 ] && [ "$home_exists" -eq 0 ]; then
      state="MISSING_BOTH"
    elif [ "$ops_exists" -eq 1 ] && [ "$home_exists" -eq 0 ]; then
      state="MISSING_HOME"
      newer="dotfiles"
    elif [ "$ops_exists" -eq 0 ] && [ "$home_exists" -eq 1 ]; then
      state="MISSING_OPS"
      newer="home"
    elif [ "$ops_sha" = "$home_sha" ]; then
      state="IN_SYNC"
      newer="equal"
    else
      state="DRIFT"
      if [ "$ops_mtime" -gt "$home_mtime" ]; then
        newer="dotfiles"
      elif [ "$home_mtime" -gt "$ops_mtime" ]; then
        newer="home"
      else
        newer="same-ts"
      fi
    fi

    printf '%-24s  %-14s  %-14s  %-9s  %s%s\n' \
      "$rel" "$(short_sha "$ops_sha")" "$(short_sha "$home_sha")" "$newer" "$state" "$sym_note"
  done
}

cmd_sync() {
  local direction="$1"
  local rel src dst src_sha dst_sha src_mtime dst_mtime
  local copied=0 skipped=0 conflicts=0

  echo "Sync mode: $direction (dry-run=$DRY_RUN, force=$FORCE)"
  echo "  OPS_ROOT:     $OPS_ROOT"
  echo "  DOTFILES_DIR: $DOTFILES_DIR"

  for rel in "${TRACKED_FILES[@]}"; do
    if [ "$direction" = "push" ]; then
      src="${DOTFILES_DIR}/${rel}"
      dst="${HOME}/.${rel}"
    else
      src="${HOME}/.${rel}"
      dst="${DOTFILES_DIR}/${rel}"
    fi

    if [ ! -f "$src" ]; then
      echo "  [SKIP]     $rel (source missing: $src)"
      skipped=$((skipped + 1))
      continue
    fi

    src_sha="$(sha256_file "$src")"

    if [ -e "$dst" ] && [ ! -L "$dst" ]; then
      dst_sha="$(sha256_file "$dst")"
      if [ "$src_sha" = "$dst_sha" ]; then
        echo "  [IN_SYNC]  $rel ($(short_sha "$src_sha"))"
        skipped=$((skipped + 1))
        continue
      fi

      src_mtime="$(file_mtime "$src")"
      dst_mtime="$(file_mtime "$dst")"
      if [ "$dst_mtime" -gt "$src_mtime" ] && [ "$FORCE" -ne 1 ]; then
        echo "  [CONFLICT] $rel: destination is newer than source ($dst mtime=$dst_mtime > $src mtime=$src_mtime); use --force to overwrite" >&2
        conflicts=$((conflicts + 1))
        continue
      fi
    elif [ -L "$dst" ]; then
      echo "  [INFO]     $rel: destination is a symlink; atomic copy will replace it with a regular file"
    fi

    if [ "$DRY_RUN" -eq 1 ]; then
      echo "  [DRY-RUN]  $rel: atomic copy $src -> $dst ($(short_sha "$src_sha"))"
      copied=$((copied + 1))
    else
      atomic_copy "$src" "$dst"
      echo "  [COPIED]   $rel: $src -> $dst ($(short_sha "$src_sha"))"
      copied=$((copied + 1))
    fi
  done

  echo "Summary: copied=$copied skipped=$skipped conflicts=$conflicts"
  if [ "$conflicts" -gt 0 ]; then
    return 1
  fi
}

main() {
  parse_args "$@"
  case "$MODE" in
    status)
      cmd_status
      ;;
    push|pull)
      cmd_sync "$MODE"
      ;;
  esac
}

main "$@"
