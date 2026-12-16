from __future__ import annotations

import os
import subprocess
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .errors import InputError
from .judge_client import _judge_json
from .paths import DEFAULT_BASELINES_DIR, REPO
from .util import _run_capture


def timestamp_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y%m%d-%H%M%S")

def short_commit(repo: Path = REPO) -> str:
    try:
        proc = _run_capture(["git", "rev-parse", "--short", "HEAD"], cwd=repo, timeout=10)
    except (OSError, subprocess.TimeoutExpired):
        return "unknown"
    if proc.returncode == 0 and (proc.stdout or "").strip():
        return proc.stdout.strip()
    return "unknown"

def device_report_name(device_key_value: str, shortsha: str, timestamp: str) -> str:
    return f"{device_key_value}-{shortsha}-{timestamp}.json"

def baseline_path_for(device_key_value: str, baselines_dir: Path = DEFAULT_BASELINES_DIR) -> Path:
    return Path(baselines_dir) / f"{device_key_value}.json"

def is_desktop_report_info(info: dict[str, Any]) -> bool:
    if info.get("is_desktop"):
        return True
    platform = str(info.get("platform") or "").strip().lower()
    return platform.startswith(("desktop", "software"))

def device_baseline(
    info: dict[str, Any],
    baselines_dir: Path = DEFAULT_BASELINES_DIR,
) -> tuple[str, Path | None]:
    if is_desktop_report_info(info):
        raise InputError(
            "desktop/software reports are correctness-only and cannot be used as "
            "device baselines"
        )
    key = str(info["device_key"])
    path = baseline_path_for(key, baselines_dir)
    return key, (path if path.is_file() else None)

def _model_matches(baseline_model: str, device_model: str) -> bool:
    b = baseline_model.strip().lower()
    d = device_model.strip().lower()
    if not b or not d:
        return False
    return b == d or b.endswith(f" {d}")

def find_preflight_baseline(
    adb: str,
    serial: str,
    sim_mali: bool,
    env: dict[str, str] | None = None,
    run=None,
    baselines_dir: Path | None = None,
) -> tuple[Path | None, dict[str, Any] | None, dict[str, Any] | None]:
    """Find the baseline report/sidecar matching this run before building anything."""
    env = dict(os.environ if env is None else env)
    run = run or _run_capture
    directory = Path(DEFAULT_BASELINES_DIR if baselines_dir is None else baselines_dir)
    if not directory.is_dir():
        return None, None, None
    candidates: list[tuple[Path, dict[str, Any], str]] = []
    paths = [p for p in sorted(directory.glob("*.json"))
             if not p.name.startswith(".") and not p.name.endswith(".state.json")]
    if not paths:
        return None, None, None
    infos = _judge_json(["report-info", "--batch", "--paths-stdin"], payload=list(map(str, paths)))
    for path, info in zip(paths, infos, strict=True):
        if "error" in info:  # unrelated or invalid reports are not baseline candidates
            continue
        if is_desktop_report_info(info):
            continue
        key = str(info["device_key"])
        if key.endswith("-sim") != bool(sim_mali):
            continue
        candidates.append((path, info, key))
    if not candidates:
        return None, None, None
    model = ""
    try:
        proc = run(
            [adb, "-s", serial, "shell", "getprop", "ro.product.model"],
            env=env,
            timeout=10,
        )
        if getattr(proc, "returncode", 1) == 0:
            model = (proc.stdout or "").strip()
    except (OSError, subprocess.TimeoutExpired):
        model = ""
    if model:
        candidates = [
            item
            for item in candidates
            if _model_matches(str(item[1].get("model", "")), model)
        ]
    if len(candidates) != 1:
        return None, None, None
    path, info, _key = candidates[0]
    state = info["state"]
    injected = str(info.get("injected") or "")
    if injected:
        raise InputError(
            f"baseline {path} is an injected report (injected={injected}); "
            "injected reports cannot be used as baselines"
        )
    return path, info, state
