from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any

from .errors import InputError
from .paths import DEFAULT_KNOWN_DIR, DEFAULT_SCENARIOS
from .util import _find_executable


def _scenarios_path(value: str | None) -> Path:
    return Path(value) if value else DEFAULT_SCENARIOS

def _known_dir(value: str | None) -> Path:
    return Path(value) if value else DEFAULT_KNOWN_DIR

_CODE_REPO = Path(__file__).resolve().parent.parent.parent

def judge_binary_path(env: dict[str, str] | None = None) -> Path:
    env = dict(os.environ if env is None else env)
    raw = env.get("CARGO_TARGET_DIR")
    if raw:
        target = Path(raw)
        if not target.is_absolute():
            target = _CODE_REPO / "crates" / target
    else:
        target = _CODE_REPO / "crates" / "target"
    exe = "conformance-judge.exe" if os.name == "nt" else "conformance-judge"
    return target / "release" / exe

def _judge_sources() -> list[Path]:
    crate = _CODE_REPO / "crates" / "conformance"
    return [
        _CODE_REPO / "crates" / "Cargo.toml",
        _CODE_REPO / "crates" / "Cargo.lock",
        crate / "Cargo.toml",
        *sorted((crate / "src").rglob("*.rs")),
    ]

def _judge_binary_stale(binary: Path) -> bool:
    if not binary.is_file():
        return True
    mtime = binary.stat().st_mtime
    return any(path.is_file() and path.stat().st_mtime > mtime for path in _judge_sources())

def ensure_judge_binary(env: dict[str, str] | None = None) -> Path:
    env = dict(os.environ if env is None else env)
    binary = judge_binary_path(env)
    if not _judge_binary_stale(binary):
        return binary
    cargo = _find_executable("cargo", env)
    if not cargo:
        raise InputError(
            "cannot build conformance-judge: cargo not found on PATH; run `testlab.py doctor`"
        )
    try:
        proc = subprocess.run(
            [cargo, "build", "-p", "conformance", "--release", "--locked"],
            cwd=_CODE_REPO / "crates",
            env=env,
            capture_output=True,
            text=True,
            timeout=1800,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise InputError(f"failed to build conformance-judge: {exc}") from exc
    if proc.returncode != 0:
        lines = [
            line
            for line in ((proc.stderr or "") + (proc.stdout or "")).splitlines()
            if line.strip()
        ]
        tail = "; ".join(lines[-8:])
        raise InputError(f"failed to build conformance-judge: {tail or 'cargo build failed'}")
    if not binary.is_file():
        raise InputError(f"conformance-judge was not built at {binary}")
    return binary

def _judge_proc(argv: list[str], *, paths: list[Path] | None = None) -> subprocess.CompletedProcess[str]:
    binary = ensure_judge_binary()
    try:
        return subprocess.run(
            [str(binary), *argv],
            input=json.dumps(list(map(str, paths))) if paths is not None else None,
            capture_output=True,
            text=True,
            encoding="utf-8",
            timeout=600,
        )
    except subprocess.TimeoutExpired as exc:
        raise InputError(f"conformance-judge timed out after 600s: {exc}") from exc

def _judge_error(proc: subprocess.CompletedProcess[str]) -> str:
    lines = [line for line in (proc.stderr or "").splitlines() if line.strip()]
    for line in reversed(lines):
        if line.startswith("testlab: "):
            return line[len("testlab: ") :]
    if lines:
        return lines[-1]
    return f"conformance-judge failed with exit {proc.returncode}"

def _judge_json(argv: list[str], *, forward_stderr: bool = False, paths: list[Path] | None = None) -> Any:
    proc = _judge_proc(argv, paths=paths)
    if proc.returncode != 0:
        raise InputError(_judge_error(proc))
    if forward_stderr and proc.stderr:
        sys.stderr.write(proc.stderr)
    try:
        return json.loads(proc.stdout)
    except ValueError as exc:
        raise InputError(f"invalid JSON from conformance-judge: {exc}") from exc

def report_info(path: Path) -> dict[str, Any]:
    data = _judge_json(["report-info", str(path)])
    if not isinstance(data, dict):
        raise InputError("conformance-judge report-info did not return an object")
    return data

def scenario_ids(scenarios_path: Path) -> list[str]:
    data = _judge_json(["scenario-list", "--scenarios", str(scenarios_path)])
    ids = data.get("ids") if isinstance(data, dict) else None
    if not isinstance(ids, list):
        raise InputError("conformance-judge scenario-list did not return ids")
    return [str(item) for item in ids]

def scenario_sources(scenarios_path: Path) -> dict[str, str]:
    data = _judge_json(["scenario-list", "--scenarios", str(scenarios_path)])
    sources = data.get("sources") if isinstance(data, dict) else None
    if not isinstance(sources, dict):
        raise InputError("conformance-judge scenario-list did not return sources")
    return {str(key): str(value) for key, value in sources.items()}

def cmd_compare(args: argparse.Namespace) -> int:
    argv = ["compare", args.report]
    if args.baseline:
        argv += ["--baseline", args.baseline]
    argv += ["--scenarios", str(_scenarios_path(args.scenarios))]
    argv += ["--known-dir", str(_known_dir(args.known_dir))]
    if args.json:
        argv.append("--json")
    if getattr(args, "single_run", False):
        argv.append("--single-run")
    proc = _judge_proc(argv)
    if proc.stdout:
        sys.stdout.write(proc.stdout)
    if proc.stderr:
        sys.stderr.write(proc.stderr)
    return proc.returncode

def cmd_rejudge(args: argparse.Namespace) -> int:
    argv = ["rejudge", *args.reports]
    argv += ["--scenarios", str(_scenarios_path(args.scenarios))]
    argv += ["--known-dir", str(_known_dir(args.known_dir))]
    if args.json:
        argv.append("--json")
    if getattr(args, "single_run", False):
        argv.append("--single-run")
    proc = _judge_proc(argv)
    if proc.stdout:
        sys.stdout.write(proc.stdout)
    if proc.stderr:
        sys.stderr.write(proc.stderr)
    return proc.returncode
