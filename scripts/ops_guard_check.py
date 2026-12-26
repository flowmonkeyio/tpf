"""Standalone governance guard checks for hardened v2 repositories (FormABrick+).

Python 3.12+ module with zero third-party dependencies, designed to be imported
by or wired into ``tools/tool_guard.py``.

Checks provided:
- ``check_quarantine_store(repo_root, env)``
- ``check_binary_integrity(ops_root)``
- ``check_a4_packet_text(text)``

Run built-in unit tests with:
    python3 -m unittest -v ops_guard_check.py
"""

from __future__ import annotations

from collections.abc import Mapping
from dataclasses import dataclass, field
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import tempfile
from typing import Any
import unittest


QUARANTINE_MARKER_FILE = ".tpf-quarantine-domain"
A4_CONFIG_FILES = (".a4-config", "a4_config.json")
DEFAULT_FAB_DOMAIN = "fab-isolated"
FORMABRICK_REPO_NAME = "formabrick"
REQUIRED_BINARIES = ("bin/tpf", "bin/hoplon")
A4_QUARANTINED_STRINGS = ("brickbuilder-ai", "bild-fg-01", "models.zip")
_A4_PATTERN = re.compile(
    "|".join(re.escape(term) for term in A4_QUARANTINED_STRINGS),
    re.IGNORECASE,
)


@dataclass(frozen=True)
class CheckResult:
    """Result returned by every guard check."""

    ok: bool
    check: str
    errors: tuple[str, ...] = ()
    warnings: tuple[str, ...] = ()
    details: dict[str, Any] = field(default_factory=dict)

    def to_dict(self) -> dict[str, Any]:
        return {
            "ok": self.ok,
            "check": self.check,
            "errors": list(self.errors),
            "warnings": list(self.warnings),
            "details": dict(self.details),
        }


def _sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(65536), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _detect_required_domain(repo_path: Path) -> tuple[str | None, str | None]:
    """Return ``(required_domain, error_message)`` for a repository path."""
    marker = repo_path / QUARANTINE_MARKER_FILE
    if marker.is_file():
        try:
            domain = marker.read_text(encoding="utf-8").strip()
        except OSError as exc:
            return None, f"Failed to read {QUARANTINE_MARKER_FILE}: {exc}"
        if not domain:
            return None, f"{QUARANTINE_MARKER_FILE} is empty; fail closed"
        if domain.lower() == "general":
            return (
                None,
                f"{QUARANTINE_MARKER_FILE} cannot specify shared domain 'general'",
            )
        return domain, None

    if repo_path.name.lower() == FORMABRICK_REPO_NAME:
        return DEFAULT_FAB_DOMAIN, None

    for cfg_name in A4_CONFIG_FILES:
        if (repo_path / cfg_name).is_file():
            return DEFAULT_FAB_DOMAIN, None

    return None, None


def check_quarantine_store(
    repo_root: str | os.PathLike[str],
    env: Mapping[str, str] | None = None,
    *,
    home: str | os.PathLike[str] | None = None,
) -> CheckResult:
    """Fail closed if a quarantined repo resolves TPF state to a shared global store."""
    repo_path = Path(repo_root).expanduser()
    environ = os.environ if env is None else env
    home_path = Path(home).expanduser().resolve() if home is not None else Path.home().resolve()

    required_domain, marker_error = _detect_required_domain(repo_path)
    if marker_error is not None:
        return CheckResult(
            ok=False,
            check="check_quarantine_store",
            errors=(marker_error,),
            details={"repo_root": str(repo_path)},
        )

    if required_domain is None:
        return CheckResult(
            ok=True,
            check="check_quarantine_store",
            details={
                "repo_root": str(repo_path),
                "quarantined": False,
            },
        )

    errors: list[str] = []
    state_domain = (environ.get("TPF_STATE_DOMAIN") or "").strip()
    data_dir_raw = (environ.get("TPF_DATA_DIR") or "").strip()
    global_store = (home_path / ".local" / "share" / "tpf").resolve()

    if not state_domain:
        errors.append(
            f"TPF_STATE_DOMAIN is unset; expected '{required_domain}'"
        )
    elif state_domain.lower() == "general":
        errors.append(
            f"TPF_STATE_DOMAIN resolves to shared global domain 'general'; "
            f"expected '{required_domain}'"
        )
    elif state_domain != required_domain:
        errors.append(
            f"TPF_STATE_DOMAIN='{state_domain}' does not match required "
            f"domain '{required_domain}'"
        )

    resolved_data_dir: Path | None = None
    if not data_dir_raw:
        errors.append(
            f"TPF_DATA_DIR is unset; must resolve to an isolated '{required_domain}' store"
        )
    else:
        resolved_data_dir = Path(data_dir_raw).expanduser().resolve()
        if resolved_data_dir == global_store:
            errors.append(
                f"TPF_DATA_DIR resolves to shared global store '{global_store}'; "
                f"expected isolated '{required_domain}' store"
            )
        elif resolved_data_dir == global_store / "general":
            errors.append(
                f"TPF_DATA_DIR resolves to shared global store '{global_store / 'general'}'; "
                f"expected isolated '{required_domain}' store"
            )
        elif resolved_data_dir.name.lower() == "general":
            errors.append(
                f"TPF_DATA_DIR='{resolved_data_dir}' targets shared domain 'general'; "
                f"expected '{required_domain}'"
            )
        elif required_domain not in resolved_data_dir.parts:
            errors.append(
                f"TPF_DATA_DIR='{resolved_data_dir}' does not contain isolated "
                f"domain segment '{required_domain}'"
            )

    return CheckResult(
        ok=len(errors) == 0,
        check="check_quarantine_store",
        errors=tuple(errors),
        details={
            "repo_root": str(repo_path),
            "quarantined": True,
            "required_domain": required_domain,
            "state_domain": state_domain,
            "data_dir": str(resolved_data_dir) if resolved_data_dir is not None else "",
            "global_store": str(global_store),
        },
    )


def _extract_manifest_sha256(manifest: Mapping[str, Any], rel_path: str) -> str | None:
    """Extract expected SHA-256 hex digest for ``rel_path`` from MANIFEST.json."""
    containers: list[Mapping[str, Any]] = [manifest]
    for key in ("binaries", "files", "artifacts"):
        sub = manifest.get(key)
        if isinstance(sub, Mapping):
            containers.append(sub)

    for container in containers:
        if rel_path not in container:
            continue
        entry = container[rel_path]
        if isinstance(entry, str) and entry.strip():
            return entry.strip().lower()
        if isinstance(entry, Mapping):
            for digest_key in ("sha256", "hash"):
                val = entry.get(digest_key)
                if isinstance(val, str) and val.strip():
                    return val.strip().lower()
    return None


def check_binary_integrity(
    ops_root: str | os.PathLike[str],
    *,
    home: str | os.PathLike[str] | None = None,
) -> CheckResult:
    """Verify MANIFEST.json SHA-256 hashes, non-writable mode, and no cargo tpf shadow."""
    ops_path = Path(ops_root).expanduser()
    home_path = Path(home).expanduser().resolve() if home is not None else Path.home().resolve()
    manifest_path = ops_path / "MANIFEST.json"

    errors: list[str] = []
    warnings: list[str] = []
    checked: dict[str, dict[str, Any]] = {}

    if not manifest_path.is_file():
        return CheckResult(
            ok=False,
            check="check_binary_integrity",
            errors=(f"Missing manifest file: {manifest_path}",),
            details={"ops_root": str(ops_path)},
        )

    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as exc:
        return CheckResult(
            ok=False,
            check="check_binary_integrity",
            errors=(f"Failed to parse MANIFEST.json: {exc}",),
            details={"ops_root": str(ops_path)},
        )

    if not isinstance(manifest, Mapping):
        return CheckResult(
            ok=False,
            check="check_binary_integrity",
            errors=("MANIFEST.json root must be a JSON object",),
            details={"ops_root": str(ops_path)},
        )

    for rel_path in REQUIRED_BINARIES:
        expected_hash = _extract_manifest_sha256(manifest, rel_path)
        bin_path = ops_path / rel_path
        entry_info: dict[str, Any] = {
            "expected_sha256": expected_hash,
            "actual_sha256": None,
            "mode": None,
        }
        checked[rel_path] = entry_info

        if not expected_hash:
            errors.append(f"MANIFEST.json missing sha256 entry for '{rel_path}'")
            continue

        if not bin_path.exists():
            errors.append(f"Missing required binary: {bin_path}")
            continue

        try:
            st = bin_path.lstat()
        except OSError as exc:
            errors.append(f"Unable to stat '{rel_path}': {exc}")
            continue

        if stat.S_ISLNK(st.st_mode):
            errors.append(f"Required binary '{rel_path}' must not be a symlink")
            continue

        if not stat.S_ISREG(st.st_mode):
            errors.append(f"Required binary '{rel_path}' is not a regular file")
            continue

        mode_bits = stat.S_IMODE(st.st_mode)
        entry_info["mode"] = oct(mode_bits)
        if mode_bits & 0o222:
            errors.append(
                f"Required binary '{rel_path}' is writable (mode={oct(mode_bits)}); "
                f"expected mode & 0o222 == 0"
            )

        try:
            actual_hash = _sha256_file(bin_path)
        except OSError as exc:
            errors.append(f"Failed to hash '{rel_path}': {exc}")
            continue

        entry_info["actual_sha256"] = actual_hash
        if actual_hash != expected_hash:
            errors.append(
                f"SHA-256 mismatch for '{rel_path}': "
                f"expected {expected_hash}, got {actual_hash}"
            )

    cargo_tpf = home_path / ".cargo" / "bin" / "tpf"
    if cargo_tpf.exists() or cargo_tpf.is_symlink():
        msg = (
            f"Conflicting binary detected at '{cargo_tpf}'; "
            f"remove or quarantine ~/.cargo/bin/tpf"
        )
        warnings.append(msg)
        errors.append(msg)

    return CheckResult(
        ok=len(errors) == 0,
        check="check_binary_integrity",
        errors=tuple(errors),
        warnings=tuple(warnings),
        details={
            "ops_root": str(ops_path),
            "binaries": checked,
            "cargo_tpf_present": cargo_tpf.exists() or cargo_tpf.is_symlink(),
        },
    )


def check_a4_packet_text(text: str) -> CheckResult:
    """Scan outgoing subagent brief text for A4-quarantined strings and fail closed."""
    if not isinstance(text, str):
        return CheckResult(
            ok=False,
            check="check_a4_packet_text",
            errors=(f"Expected str brief text, got {type(text).__name__}",),
            details={"match_count": 0, "matches": []},
        )

    matches: list[dict[str, Any]] = []
    for line_no, line in enumerate(text.splitlines(), start=1):
        for found in _A4_PATTERN.finditer(line):
            matches.append(
                {
                    "term": found.group(0),
                    "line": line_no,
                }
            )

    errors = tuple(
        f"A4-quarantined string '{item['term']}' found on line {item['line']}"
        for item in matches
    )
    return CheckResult(
        ok=len(matches) == 0,
        check="check_a4_packet_text",
        errors=errors,
        details={
            "match_count": len(matches),
            "matches": matches,
            "quarantined_terms": list(A4_QUARANTINED_STRINGS),
        },
    )


class TestOpsGuardCheck(unittest.TestCase):
    """Built-in unit tests covering pass and fail-closed cases."""

    def _create_ops_root(
        self,
        root: Path,
        *,
        tpf_mode: int = 0o555,
        hoplon_mode: int = 0o555,
        manifest_override: dict[str, Any] | None = None,
    ) -> Path:
        ops_root = root / "ops"
        bin_dir = ops_root / "bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        tpf = bin_dir / "tpf"
        hoplon = bin_dir / "hoplon"
        tpf.write_bytes(b"tpf-binary-stub-v2")
        hoplon.write_bytes(b"hoplon-binary-stub-v2")
        os.chmod(tpf, tpf_mode)
        os.chmod(hoplon, hoplon_mode)

        manifest = manifest_override
        if manifest is None:
            manifest = {
                "binaries": {
                    "bin/tpf": {"sha256": _sha256_file(tpf)},
                    "bin/hoplon": {"sha256": _sha256_file(hoplon)},
                }
            }
        (ops_root / "MANIFEST.json").write_text(
            json.dumps(manifest, indent=2),
            encoding="utf-8",
        )
        return ops_root

    def _restore_writable(self, ops_root: Path) -> None:
        for rel in REQUIRED_BINARIES:
            path = ops_root / rel
            if path.exists() and not path.is_symlink():
                os.chmod(path, 0o644)

    def test_quarantine_store_pass_formabrick(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            repo = tmp_path / "FormABrick"
            repo.mkdir()
            env = {
                "TPF_STATE_DOMAIN": "fab-isolated",
                "TPF_DATA_DIR": str(tmp_path / "tpf-state" / "fab-isolated"),
            }
            res = check_quarantine_store(repo, env, home=tmp_path)
            self.assertTrue(res.ok, res.errors)
            self.assertEqual(res.details["required_domain"], "fab-isolated")

    def test_quarantine_store_fail_shared_general_domain(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            repo = tmp_path / "FormABrick"
            repo.mkdir()
            env = {
                "TPF_STATE_DOMAIN": "general",
                "TPF_DATA_DIR": str(tmp_path / ".local" / "share" / "tpf"),
            }
            res = check_quarantine_store(repo, env, home=tmp_path)
            self.assertFalse(res.ok)
            self.assertGreaterEqual(len(res.errors), 2)

    def test_quarantine_store_fail_missing_env(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            repo = tmp_path / "FormABrick"
            repo.mkdir()
            res = check_quarantine_store(repo, {}, home=tmp_path)
            self.assertFalse(res.ok)
            self.assertEqual(len(res.errors), 2)

    def test_quarantine_store_marker_file_override(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            repo = tmp_path / "OtherRepo"
            repo.mkdir()
            (repo / QUARANTINE_MARKER_FILE).write_text("custom-iso\n", encoding="utf-8")
            bad = check_quarantine_store(
                repo,
                {
                    "TPF_STATE_DOMAIN": "fab-isolated",
                    "TPF_DATA_DIR": str(tmp_path / "tpf" / "fab-isolated"),
                },
                home=tmp_path,
            )
            self.assertFalse(bad.ok)
            good = check_quarantine_store(
                repo,
                {
                    "TPF_STATE_DOMAIN": "custom-iso",
                    "TPF_DATA_DIR": str(tmp_path / "tpf" / "custom-iso"),
                },
                home=tmp_path,
            )
            self.assertTrue(good.ok, good.errors)

    def test_quarantine_store_empty_marker_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            repo = tmp_path / "OtherRepo"
            repo.mkdir()
            (repo / QUARANTINE_MARKER_FILE).write_text("   \n", encoding="utf-8")
            res = check_quarantine_store(repo, {}, home=tmp_path)
            self.assertFalse(res.ok)

    def test_quarantine_store_unquarantined_repo_passes(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            repo = tmp_path / "StandardRepo"
            repo.mkdir()
            res = check_quarantine_store(repo, {}, home=tmp_path)
            self.assertTrue(res.ok)
            self.assertFalse(res.details["quarantined"])

    def test_binary_integrity_pass(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            ops_root = self._create_ops_root(tmp_path)
            try:
                res = check_binary_integrity(ops_root, home=tmp_path)
                self.assertTrue(res.ok, res.errors)
                self.assertFalse(res.details["cargo_tpf_present"])
            finally:
                self._restore_writable(ops_root)

    def test_binary_integrity_fail_bad_hash(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            ops_root = self._create_ops_root(
                tmp_path,
                manifest_override={
                    "binaries": {
                        "bin/tpf": {"sha256": "0" * 64},
                        "bin/hoplon": {"sha256": "f" * 64},
                    }
                },
            )
            try:
                res = check_binary_integrity(ops_root, home=tmp_path)
                self.assertFalse(res.ok)
                self.assertEqual(len(res.errors), 2)
            finally:
                self._restore_writable(ops_root)

    def test_binary_integrity_fail_writable_binary(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            ops_root = self._create_ops_root(tmp_path, tpf_mode=0o755)
            try:
                res = check_binary_integrity(ops_root, home=tmp_path)
                self.assertFalse(res.ok)
                self.assertTrue(any("writable" in err for err in res.errors))
            finally:
                self._restore_writable(ops_root)

    def test_binary_integrity_fail_cargo_tpf_shadow(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            ops_root = self._create_ops_root(tmp_path)
            cargo_bin = tmp_path / ".cargo" / "bin"
            cargo_bin.mkdir(parents=True)
            (cargo_bin / "tpf").write_bytes(b"shadow-tpf")
            try:
                res = check_binary_integrity(ops_root, home=tmp_path)
                self.assertFalse(res.ok)
                self.assertTrue(res.details["cargo_tpf_present"])
                self.assertTrue(any(".cargo/bin/tpf" in err for err in res.errors))
            finally:
                self._restore_writable(ops_root)

    def test_binary_integrity_fail_missing_manifest(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            res = check_binary_integrity(Path(tmp) / "missing-ops", home=Path(tmp))
            self.assertFalse(res.ok)

    def test_a4_packet_text_pass(self) -> None:
        brief = (
            "Tier 2 brief: implement pure helper using staged fixture subset.\n"
            "A4 negative-check logged: 0 quarantined terms present.\n"
        )
        res = check_a4_packet_text(brief)
        self.assertTrue(res.ok, res.errors)
        self.assertEqual(res.details["match_count"], 0)

    def test_a4_packet_text_fail_quarantined_terms(self) -> None:
        brief = (
            "Compare against BrickBuilder-AI output.\n"
            "Fixture ref: bild-fg-01 and archive models.zip\n"
        )
        res = check_a4_packet_text(brief)
        self.assertFalse(res.ok)
        self.assertEqual(res.details["match_count"], 3)
        found_terms = {m["term"].lower() for m in res.details["matches"]}
        self.assertEqual(
            found_terms,
            {"brickbuilder-ai", "bild-fg-01", "models.zip"},
        )

    def test_a4_packet_text_fail_non_string(self) -> None:
        res = check_a4_packet_text(None)  # type: ignore[arg-type]
        self.assertFalse(res.ok)


if __name__ == "__main__":
    unittest.main()
