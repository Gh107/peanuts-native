"""Testlab level 2: build and run the desktop-host conformance lane on lavapipe
(Linux) or MoltenVK (arm64 macOS).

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

from .baselines import short_commit, timestamp_now
from .errors import EnvironmentProblem, InputError
from .host import HostVerdict, format_host_run, host_output
from .judge_client import _judge_json
from .paths import LOG_DIR, REPORT_DIR, REPO
from .util import _display_path, _find_executable, _run_capture, _run_logged, _write_log

DEFAULT_ICD = "/usr/share/vulkan/icd.d/lvp_icd.json"
# macOS: Homebrew's molten-vk (Apple silicon prefix, then Intel's)
DEFAULT_ICD_MACOS = (
    "/opt/homebrew/etc/vulkan/icd.d/MoltenVK_icd.json",
    "/usr/local/etc/vulkan/icd.d/MoltenVK_icd.json",
)
# os_sync_wait_on_address (the replay's futex on macOS) needs 14.4; the C objects target the SDK's own version
MACOS_DEPLOYMENT_TARGET = "15.0"


def default_icd(platform: str = sys.platform) -> str:
    if platform == "darwin":
        for candidate in DEFAULT_ICD_MACOS:
            if Path(candidate).is_file():
                return candidate
        return DEFAULT_ICD_MACOS[0]
    return DEFAULT_ICD


def non_portability_manifest(icd_path: Path, out_dir: Path) -> Path:
    """A copy of a portability driver's manifest (MoltenVK's) that the loader lists without
    VK_KHR_portability_enumeration, which the replay's instance does not enable: the same
    library by its absolute path, with is_portability_driver false. Other manifests pass through."""
    try:
        data = json.loads(Path(icd_path).read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise InputError(f"cannot read Vulkan ICD {icd_path}: {exc}") from exc
    icd = data.get("ICD") if isinstance(data, dict) else None
    if not isinstance(icd, dict) or not icd.get("is_portability_driver"):
        return Path(icd_path)
    lib = Path(str(icd.get("library_path", "")))
    if not lib.is_absolute():
        lib = (Path(icd_path).resolve().parent / lib).resolve()
    icd["library_path"] = str(lib)
    icd["is_portability_driver"] = False
    out_dir.mkdir(parents=True, exist_ok=True)
    out = out_dir / Path(icd_path).name
    out.write_text(json.dumps(data, indent=4) + "\n", encoding="utf-8")
    return out


def desktop_report_name(shortsha: str, timestamp: str) -> str:
    return f"desktop-{shortsha}-{timestamp}.json"


def desktop_binary_name() -> str:
    return "desktop-host.exe" if os.name == "nt" else "desktop-host"


def resolve_icd_path(args: argparse.Namespace, env: dict[str, str]) -> Path:
    raw = getattr(args, "icd", None) or env.get("TESTLAB_ICD") or default_icd()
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
            (
                f"MoltenVK ICD not found: {icd_path}; brew install molten-vk vulkan-loader "
                "or pass --icd PATH or set TESTLAB_ICD"
                if sys.platform == "darwin"
                else f"lavapipe ICD not found: {icd_path}; install mesa-vulkan-drivers "
                "(it provides /usr/share/vulkan/icd.d/lvp_icd.json) or pass --icd PATH "
                "or set TESTLAB_ICD"
            )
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
    if sys.platform == "darwin":
        icd_path = non_portability_manifest(icd_path, log_dir.parent / "icd")
        run_env.setdefault("MACOSX_DEPLOYMENT_TARGET", MACOS_DEPLOYMENT_TARGET)
    run_env["VK_DRIVER_FILES"] = str(icd_path)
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
    exe = desktop_binary_name()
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
    tail = _first_stderr_line(run_proc.stderr or "")
    desktop = {"report": str(report_path), "code": shell_rc, "tail": tail}
    try:
        rendered = _judge_json(["host-run"], payload={"desktop": desktop})
    except (InputError, OSError) as exc:
        if not shell_rc:
            raise
        print(f"testlab: desktop-host exited {shell_rc}; log: {_display_path(run_log, repo)}; {exc}", file=sys.stderr)
        return shell_rc
    shown_report = report_path if report_path.is_file() else None
    sys.stdout.write(host_output(rendered, [build_log, run_log], repo, shown_report))
    failed = rendered["failed"]
    exit_rc = shell_rc or int(bool(failed))
    if shell_rc != 0:
        message = f"testlab: desktop-host exited {shell_rc}"
        if tail:
            message += f": {tail}"
        message += f"; log: {_display_path(run_log, repo)}"
        print(message, file=sys.stderr)
    elif failed:
        names = ", ".join(failed)
        print(
            f"testlab: desktop-host exited 0 but reported NEW-FAIL ({names}); "
            f"log: {_display_path(run_log, repo)}",
            file=sys.stderr,
        )
    return exit_rc
