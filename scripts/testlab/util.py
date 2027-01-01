from __future__ import annotations

import math
import shlex
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

from .errors import EnvironmentProblem
from .paths import REPO


def _warn(message: str) -> None:
    print(f"testlab: warning: {message}", file=sys.stderr)

def _as_number(value: Any) -> float | None:
    if isinstance(value, bool):
        return 1.0 if value else 0.0
    if isinstance(value, (int, float)):
        number = float(value)
        return number if math.isfinite(number) else None
    return None

def _fmt_state_value(value: Any) -> str:
    if isinstance(value, bool):
        return "true" if value else "false"
    if value is None:
        return "none"
    return str(value)

def _display_path(path: Path | None, root: Path = REPO) -> str:
    if path is None:
        return "?"
    try:
        return path.resolve().relative_to(root.resolve()).as_posix()
    except ValueError:
        return str(path)

def _write_log(path: Path, text: str, *, append: bool = True) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    mode = "a" if append else "w"
    with path.open(mode, encoding="utf-8", newline="\n") as handle:
        handle.write(text)
        if text and not text.endswith("\n"):
            handle.write("\n")

def _run_capture(
    cmd: list[str] | tuple[str, ...],
    *,
    env: dict[str, str] | None = None,
    cwd: Path | None = None,
    timeout: float | None = None,
    text: bool = True,
) -> subprocess.CompletedProcess:
    return subprocess.run(
        [str(item) for item in cmd],
        env=env,
        cwd=str(cwd) if cwd is not None else None,
        timeout=timeout,
        text=text,
        capture_output=True,
        errors="replace" if text else None,
    )

def _run_logged(
    cmd: list[str] | tuple[str, ...],
    log_path: Path,
    *,
    env: dict[str, str] | None = None,
    cwd: Path = REPO,
    timeout: float | None = None,
) -> subprocess.CompletedProcess:
    rendered = shlex.join([str(item) for item in cmd])
    _write_log(log_path, f"$ {rendered}\n")
    try:
        proc = _run_capture(cmd, env=env, cwd=cwd, timeout=timeout, text=True)
    except FileNotFoundError as exc:
        raise EnvironmentProblem(
            f"cannot run {cmd[0]!r}: {exc}; check `testlab.py doctor`"
        ) from exc
    except subprocess.TimeoutExpired as exc:
        def partial(stream: bytes | str | None) -> str:
            return stream.decode("utf-8", errors="replace") if isinstance(stream, bytes) else stream or ""

        stdout = partial(exc.stdout)
        stderr = partial(exc.stderr)
        _write_log(log_path, stdout + stderr + f"\n[timeout after {timeout}s]\n")
        return subprocess.CompletedProcess(cmd, 124, stdout, stderr)
    except OSError as exc:
        raise EnvironmentProblem(f"cannot run {cmd[0]!r}: {exc}") from exc
    _write_log(log_path, (proc.stdout or "") + (proc.stderr or ""))
    return proc

def _find_executable(name: str, env: dict[str, str]) -> str | None:
    found = shutil.which(name, path=env.get("PATH"))
    if found:
        return found
    candidate = env.get(name.upper())
    if candidate and Path(candidate).is_file():
        return candidate
    return None

def _first_line(text: str | None, fallback: str) -> str:
    if text:
        lines = [line.strip() for line in text.splitlines() if line.strip()]
        if lines:
            return lines[0]
    return fallback
