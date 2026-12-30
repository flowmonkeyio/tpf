"""Standalone --node-fallbacks mode of install-agent-ops.sh."""

import fcntl
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile

try:
    import tomllib
except ImportError:
    sys.exit("Node fallback setup requires Python 3.11+ on PATH as python3.")


def executable(name):
    target = shutil.which(name)
    if not target or not os.path.isabs(target):
        sys.exit(f"Expected an executable on an absolute PATH entry for {name}")
    return Path(target)


def config_path(tpf):
    # Follow Config::config_path and ops_root_from_exe in src/config.rs.
    for key, suffix in (("TPF_CONFIG_PATH", ""), ("TPF_CONFIG_DIR", "config.toml"),
                        ("TPF_HOME", ".config/tpf/config.toml")):
        value = os.getenv(key, "").strip()
        if value:
            return Path(value) / suffix
    bindir = tpf.resolve().parent
    root = bindir.parent
    if bindir.name == "bin" and (root.name == "agent-ops" or
                                 (root / "config/tpf").is_dir() or (root / "state").is_dir()):
        return root / "config/tpf/config.toml"
    return Path.home() / ".config/tpf/config.toml"


def merge_config(original, targets):
    text = original.decode("utf-8")
    before = tomllib.loads(text)
    current = before.get("fallback_executables", {})
    if not isinstance(current, dict):
        sys.exit("Expected a [fallback_executables] table.")
    lines = []
    for name, path in targets.items():
        if name in current:
            if current[name] != path:
                sys.exit(f"Conflicting {name} fallback. Review the existing mapping first.")
        else:
            lines.append(f"{name} = {json.dumps(path, ensure_ascii=False)}")
    if not lines:
        return original

    # Preserve comments, unrelated keys and line endings. Validate the full
    # result so a header in a multiline string can never redirect the edit.
    newline = "\r\n" if "\r\n" in text else "\n"
    additions = newline.join(lines) + newline
    if text and not text.endswith("\n"):
        text += newline
    if "fallback_executables" in before:
        header = re.search(r"(?m)^[ \t]*\[[ \t]*fallback_executables[ \t]*\][ \t]*(?:#[^\n]*)?\r?\n", text)
        if not header:
            sys.exit("Use an explicit [fallback_executables] section before installing.")
        text = text[:header.end()] + additions + text[header.end():]
    else:
        text += "[fallback_executables]" + newline + additions
    if tomllib.loads(text) != {**before, "fallback_executables": {**current, **targets}}:
        sys.exit("Unexpected config difference. No changes made.")
    return text.encode()


def launcher(node_dir, command):
    # Keep /usr/bin/env node working for both the entry point and its children.
    if ":" in node_dir or "\n" in node_dir:
        sys.exit("The Node directory cannot be represented safely in PATH.")
    escaped = re.sub(r'([\\$"`])', r'\\\1', node_dir)
    return ('#!/bin/sh\n'
            f'export PATH="{escaped}${{PATH:+:$PATH}}"\n'
            f'exec {shlex.quote(str(command))} "$@"\n').encode()


def read_existing(path):
    if path.is_symlink() or (path.exists() and not path.is_file()):
        sys.exit(f"Refusing a symlink or non-file at {path}")
    return path.read_bytes() if path.exists() else None


def verify(tpf, updated):
    # Even /usr/bin may contain Node. Use an empty search path and a
    # disposable TPF config and tracking store before publishing the change.
    with tempfile.TemporaryDirectory() as tmp:
        probe = Path(tmp) / "config.toml"
        probe.write_bytes(updated)
        # Do not inherit TPF_PIPE (its exit status can mask a failed command).
        env = dict(HOME=tmp, PATH=tmp, TPF_HOME=tmp, TPF_CONFIG_PATH=str(probe),
                   TPF_DB_PATH=str(Path(tmp) / "test.db"),
                   npm_config_offline="true", npm_config_update_notifier="false")
        for name in ("node", "npm", "npx"):
            version = subprocess.check_output([tpf, "--raw", name, "--version"], cwd=tmp,
                                              env=env, text=True, timeout=20).strip()
            if not re.fullmatch(r"v?\d+\.\d+\.\d+[-+.\w]*", version):
                sys.exit(f"Unexpected version output for {name}. Check TPF_BIN and PATH.")
            print(f"  {name} {version}")


def install_config(config, original, updated):
    if read_existing(config) != original:
        sys.exit(f"{config} changed during installation. Stopping.")
    if original == updated:
        return
    config.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=config.parent) as tmp:
        staged = Path(tmp) / "config.toml"
        staged.write_bytes(updated)
        if original is None:
            os.link(staged, config)  # Never replace a concurrently created config.
            return
        staged.chmod(stat.S_IMODE(config.stat().st_mode) & 0o777)
        with tempfile.NamedTemporaryFile(dir=config.parent, prefix=config.name + ".backup-",
                                         delete=False) as backup:
            backup.write(original)
        print(f"Backup saved to {backup.name}")
        os.replace(staged, config)


def publish(tpf, tools, config, original, updated, missing):
    # Install complete launchers without clobbering an existing file. Retain
    # the staged links until commit so rollback only removes our own inodes.
    with tempfile.TemporaryDirectory(dir=tools) as tmp:
        created = {}
        try:
            for path, body in missing.items():
                staged = Path(tmp) / path.name
                staged.write_bytes(body)
                staged.chmod(0o700)
                os.link(staged, path)
                created[path] = staged
            verify(tpf, updated)
            install_config(config, original, updated)
        except BaseException:
            for path, staged in created.items():
                if not path.is_symlink() and path.exists() and path.samefile(staged):
                    path.unlink()
            raise


def main():
    if sys.argv[1:] not in (["dry-run"], ["apply"]):
        sys.exit("Run install-agent-ops.sh --node-fallbacks [--apply]")
    tpf = executable(os.getenv("TPF_BIN") or "tpf")
    config = config_path(tpf)
    tools = Path.home() / ".cargo/bin/.tpf-tools/bin"
    commands = {name: executable(name) for name in ("node", "npm", "npx")}
    launchers = {}
    targets = {"node": str(commands["node"])}
    for name in ("npm", "npx"):
        command = commands[name]
        path = tools / name
        if command.resolve() == path.resolve():
            sys.exit(f"Remove {tools} from PATH before installing.")
        targets[name] = str(path)
        launchers[path] = launcher(str(commands["node"].parent), command)
    for folder in (config.parent, tools):
        # macOS uses root-level aliases such as /var and /tmp.
        if not folder.is_absolute() or any(p.is_symlink() for p in (folder, *folder.parents)
                                           if len(p.parts) > 2):
            sys.exit(f"Expected an absolute destination without symlinked parents: {folder}")
    original = read_existing(config)
    updated = merge_config(original or b"", targets)
    print(f"TPF config: {config}")
    for name, path in targets.items():
        via = f" -> {commands[name]}" if name != "node" else ""
        print(f"  {name} = {path}{via}")

    lock = None
    try:
        if sys.argv[1] == "apply":
            os.umask(0o077)
            tools.mkdir(parents=True, exist_ok=True)
            lock = os.open(tools, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        missing = {}
        for path, body in launchers.items():
            existing = read_existing(path)
            if existing is None:
                missing[path] = body
            elif existing != body or not os.access(path, os.X_OK):
                sys.exit(f"Refusing to replace an existing launcher at {path}")
        if lock is None:
            if not missing and original == updated:
                print("Dry run. All mappings and launchers already match.")
            else:
                print("Dry run. Use --apply to install and verify.")
            return
        publish(tpf, tools, config, original, updated, missing)
    finally:
        if lock is not None:
            os.close(lock)
    print("Verified node, npm and npx with a minimal PATH.")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"Node fallback setup failed: {error}")
