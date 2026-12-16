"""Testlab level 2: build and run the desktop-host conformance lane on lavapipe.

The desktop lane is correctness-only. Its report is tagged desktop/software by
desktop-host and can never be used as device evidence or saved as a device
baseline.
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

from .baselines import short_commit, timestamp_now
from .errors import EnvironmentProblem
from .host import HostVerdict, format_host_run
from .paths import LOG_DIR, REPORT_DIR, REPO
from .util import _display_path, _find_executable, _run_capture, _run_logged, _write_log

DEFAULT_ICD = "/usr/share/vulkan/icd.d/lvp_icd.json"


def desktop_report_name(shortsha: str, timestamp: str) -> str:
    return f"desktop-{shortsha}-{timestamp}.json"


def resolve_icd_path(args: argparse.Namespace, env: dict[str, str]) -> Path:
    raw = getattr(args, "icd", None) or env.get("TESTLAB_ICD") or DEFAULT_ICD
    return Path(raw).expanduser().resolve()


def preflight_desktop(
    args: argparse.Namespace,
    env: dict[str, str] | None = None,
    *,
    icd: Path | None = None,
) -> tuple[str, Path]:
    env = dict(os.environ if env is None else env)
    icd_path = Path(icd) if icd is not None else resolve_icd_path(args, env)
    if not icd_path.is_file():
        raise EnvironmentProblem(
            f"lavapipe ICD not found: {icd_path}; install mesa-vulkan-drivers "
            "(it provides /usr/share/vulkan/icd.d/lvp_icd.json) or pass --icd PATH "
            "or set TESTLAB_ICD"
        )
    cargo = _find_executable("cargo", env)
    if not cargo:
        raise EnvironmentProblem(
            "level 2 needs cargo on PATH to build desktop-host; run `testlab.py doctor`"
        )
    return cargo, icd_path


def target_dir(repo: Path, env: dict[str, str]) -> Path:
    raw = env.get("CARGO_TARGET_DIR")
    if raw:
        target = Path(raw)
        return target if target.is_absolute() else repo / target
    return repo / "crates" / "target"


def _first_stderr_line(text: str) -> str:
    text = (text or "").strip()
    for line in reversed(text.splitlines()):
        if line.strip():
            return line.strip()
    return ""


def desktop_verdicts(
    report_path: Path | None,
    desktop_rc: int,
    run_log: Path,
    stderr: str = "",
) -> list[HostVerdict]:
    verdicts: list[HostVerdict] = []
    report: Any = None
    if report_path is not None and report_path.is_file():
        try:
            report = json.loads(report_path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            verdicts.append(
                HostVerdict(
                    "NEW-FAIL",
                    "desktop_report",
                    f"cannot read desktop report {_display_path(report_path)}: {exc}",
                    log=run_log,
                )
            )
    if isinstance(report, dict):
        rows = report.get("results")
        if isinstance(rows, list):
            for row in rows:
                if not isinstance(row, dict):
                    continue
                sid = str(row.get("id", "?"))
                status = str(row.get("status", ""))
                path = str(row.get("path", "?"))
                detail = str(row.get("detail", "") or "")
                if status in ("PASS", "PASS-FALLBACK"):
                    reason = f"path={path}"
                    if detail:
                        reason += f"; {detail}"
                    verdicts.append(HostVerdict("PASS", sid, reason, log=run_log))
                else:
                    what = status or "FAIL"
                    reason = f"{what} path={path}"
                    if detail:
                        reason += f"; {detail}"
                    verdicts.append(HostVerdict("NEW-FAIL", sid, reason, log=run_log))
        if desktop_rc != 0 and not any(row.verdict == "NEW-FAIL" for row in verdicts):
            tail = _first_stderr_line(stderr)
            reason = f"desktop-host exited {desktop_rc}"
            if tail:
                reason += f": {tail}"
            verdicts.append(HostVerdict("NEW-FAIL", "desktop_run", reason, log=run_log))
    if not verdicts:
        reason = f"desktop-host exited {desktop_rc} without a report"
        for line in reversed(stderr.strip().splitlines()):
            if line.strip():
                reason += f": {line.strip()}"
                break
        verdicts.append(HostVerdict("NEW-FAIL", "desktop_run", reason, log=run_log))
    return verdicts


def cmd_run_desktop(args: argparse.Namespace) -> int:
    env = dict(os.environ)
    cargo, icd_path = preflight_desktop(args, env)
    repo = REPO
    report_dir = REPORT_DIR
    log_dir = LOG_DIR
    report_dir.mkdir(parents=True, exist_ok=True)
    log_dir.mkdir(parents=True, exist_ok=True)
    timestamp = timestamp_now()
    shortsha = short_commit(repo)
    build_log = log_dir / f"level2-desktop-build-{timestamp}.log"
    run_log = log_dir / f"level2-desktop-run-{timestamp}.log"
    report_path = report_dir / desktop_report_name(shortsha, timestamp)
    report_path.unlink(missing_ok=True)
    run_env = dict(env)
    run_env["VK_ICD_FILENAMES"] = str(icd_path)
    _write_log(build_log, "# testlab level 2 desktop build\n", append=False)
    build_cmd = [
        cargo,
        "build",
        "--locked",
        "--manifest-path",
        "crates/Cargo.toml",
        "-p",
        "desktop-host",
        "--features",
        "native-replay",
    ]
    build_proc = _run_logged(build_cmd, build_log, env=run_env, cwd=repo, timeout=1800)
    if build_proc.returncode != 0:
        verdict = HostVerdict(
            "NEW-FAIL",
            "desktop_build",
            f"cargo build failed (exit {build_proc.returncode}); "
            f"log: {_display_path(build_log, repo)}",
            log=build_log,
        )
        sys.stdout.write(
            format_host_run([verdict], [build_log], root=repo, report_path=None)
        )
        return 1
    exe = "desktop-host.exe" if os.name == "nt" else "desktop-host"
    binary = target_dir(repo, run_env) / "debug" / exe
    if not binary.is_file():
        verdict = HostVerdict(
            "NEW-FAIL",
            "desktop_build",
            f"desktop-host binary not found at {binary}",
            log=build_log,
        )
        sys.stdout.write(
            format_host_run([verdict], [build_log], root=repo, report_path=None)
        )
        return 1
    run_cmd = [str(binary), "--out", str(report_path)]
    filter_value = getattr(args, "filter", None)
    if filter_value is not None:
        run_cmd += ["--filter", filter_value]
    _write_log(
        run_log,
        f"# testlab level 2 desktop run (icd {icd_path})\n$ {' '.join(run_cmd)}\n",
        append=False,
    )
    started = time.monotonic()
    try:
        run_proc = _run_capture(run_cmd, env=run_env, cwd=repo, timeout=600, text=True)
    except subprocess.TimeoutExpired:
        elapsed = time.monotonic() - started
        _write_log(run_log, f"\ntimeout after {elapsed:.3f}s\n")
        verdict = HostVerdict(
            "NEW-FAIL",
            "desktop_run",
            f"desktop-host timed out after {elapsed:.0f}s",
            log=run_log,
        )
        sys.stdout.write(
            format_host_run([verdict], [build_log, run_log], root=repo, report_path=None)
        )
        print(
            f"testlab: desktop-host timed out after {elapsed:.0f}s; "
            f"log: {_display_path(run_log, repo)}",
            file=sys.stderr,
        )
        return 1
    elapsed = time.monotonic() - started
    _write_log(
        run_log,
        (run_proc.stdout or "")
        + (run_proc.stderr or "")
        + f"\nexit={run_proc.returncode} elapsed={elapsed:.3f}s\n",
    )
    desktop_rc = int(run_proc.returncode)
    shell_rc = 128 + (-desktop_rc) if desktop_rc < 0 else desktop_rc
    verdicts = desktop_verdicts(
        report_path,
        shell_rc,
        run_log,
        stderr=run_proc.stderr or "",
    )
    shown_report = report_path if report_path.is_file() else None
    sys.stdout.write(
        format_host_run(
            verdicts,
            [build_log, run_log],
            root=repo,
            report_path=shown_report,
        )
    )
    failed = [verdict for verdict in verdicts if verdict.verdict == "NEW-FAIL"]
    exit_rc = shell_rc
    if exit_rc == 0 and failed:
        exit_rc = 1
    if shell_rc != 0:
        tail = _first_stderr_line(run_proc.stderr or "")
        message = f"testlab: desktop-host exited {shell_rc}"
        if tail:
            message += f": {tail}"
        message += f"; log: {_display_path(run_log, repo)}"
        print(message, file=sys.stderr)
    elif failed:
        names = ", ".join(verdict.name for verdict in failed)
        print(
            f"testlab: desktop-host exited 0 but reported NEW-FAIL ({names}); "
            f"log: {_display_path(run_log, repo)}",
            file=sys.stderr,
        )
    return exit_rc
