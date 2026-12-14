from __future__ import annotations

import json
import os
import re
import subprocess
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from .errors import EnvironmentProblem, InputError
from .paths import STATE_SCHEMA
from .util import _as_number, _run_capture


def state_path_for(report_path: Path) -> Path:
    """Sidecar path for a report: ``<report>.state.json`` next to the report."""
    return Path(str(report_path) + ".state.json")

def load_state_sidecar(report_path: Path) -> dict[str, Any] | None:
    path = state_path_for(report_path)
    if not path.is_file():
        fallback = report_path.with_suffix(".state.json")
        if fallback != path and fallback.is_file():
            path = fallback
        else:
            return None
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as exc:
        raise InputError(f"cannot read device state sidecar {path}: {exc}") from exc
    try:
        raw = json.loads(text)
    except ValueError as exc:
        raise InputError(f"invalid JSON in device state sidecar {path}: {exc}") from exc
    if not isinstance(raw, dict):
        raise InputError(f"device state sidecar {path}: top-level JSON must be an object")
    return raw

def write_state_sidecar(report_path: Path, state: dict[str, Any]) -> Path:
    path = state_path_for(report_path)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(state, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    return path

def parse_performance_mode(text: str) -> int | None:
    for line in (text or "").splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        if stripped.lower() == "null":
            return None
        try:
            return int(stripped)
        except ValueError:
            return None
    return None

def parse_battery_state(text: str) -> dict[str, Any]:
    level: int | None = None
    status: int | None = None
    temperature: int | None = None
    powered = False
    saw_power = False
    for line in (text or "").splitlines():
        stripped = line.strip()
        if ":" not in stripped:
            continue
        key, value = stripped.split(":", 1)
        key = key.strip().lower()
        value = value.strip()
        if key == "level":
            try:
                level = int(value)
            except ValueError:
                pass
        elif key == "status":
            try:
                status = int(value)
            except ValueError:
                pass
        elif key == "temperature":
            try:
                temperature = int(value)
            except ValueError:
                pass
        elif key in ("ac powered", "usb powered", "wireless powered"):
            saw_power = True
            if value.lower() == "true":
                powered = True
    # charging is the battery status (2 = CHARGING, 5 = FULL); powered records
    # whether USB/AC/wireless power is connected even when a charge limit keeps
    # the battery in DISCHARGING (3).
    charging: bool | None = None if status is None else status in (2, 5)
    powered_value: bool | None = powered if saw_power else None
    return {
        "battery_level": level,
        "charging": charging,
        "powered": powered_value,
        "battery_temp_c": (temperature / 10.0) if temperature is not None else None,
    }

def parse_thermal_status(text: str) -> int | None:
    match = re.search(r"Thermal Status:\s*(-?\d+)", text or "")
    if not match:
        return None
    return int(match.group(1))

def parse_screen_on(text: str) -> bool | None:
    match = re.search(r"mWakefulness=([A-Za-z_]+)", text or "")
    if match:
        return match.group(1).lower() in ("awake", "dreaming")
    match = re.search(r"mInteractive=(true|false)", text or "")
    if match:
        return match.group(1) == "true"
    return None

def capture_device_state(
    adb: str,
    serial: str,
    env: dict[str, str] | None = None,
    run=None,
) -> dict[str, Any]:
    env = dict(os.environ if env is None else env)
    run = run or _run_capture

    def shell(*args: str) -> str:
        try:
            proc = run(
                [adb, "-s", serial, "shell", *args],
                env=env,
                timeout=15,
            )
        except (OSError, subprocess.TimeoutExpired):
            return ""
        if getattr(proc, "returncode", 1) != 0:
            return ""
        return proc.stdout or ""

    battery = parse_battery_state(shell("dumpsys", "battery"))
    return {
        "format": STATE_SCHEMA,
        "captured_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "performance_mode": parse_performance_mode(
            shell("settings", "get", "system", "performance_mode")
        ),
        "battery_level": battery["battery_level"],
        "charging": battery["charging"],
        "powered": battery["powered"],
        "battery_temp_c": battery["battery_temp_c"],
        "thermal_status": parse_thermal_status(shell("dumpsys", "thermalservice")),
        "screen_on": parse_screen_on(shell("dumpsys", "power")),
    }

def format_device_state(state: dict[str, Any] | None) -> str:
    if not isinstance(state, dict):
        return "unavailable"
    parts: list[str] = []
    if state.get("performance_mode") is not None:
        parts.append(f"perf_mode={state['performance_mode']}")
    if state.get("battery_level") is not None:
        parts.append(f"battery={state['battery_level']}%")
    if isinstance(state.get("charging"), bool):
        parts.append(f"charging={'yes' if state['charging'] else 'no'}")
    if isinstance(state.get("powered"), bool):
        parts.append(f"powered={'yes' if state['powered'] else 'no'}")
    if state.get("battery_temp_c") is not None:
        temp = _as_number(state.get("battery_temp_c"))
        if temp is not None:
            parts.append(f"temp={temp:.1f}C")
    if state.get("thermal_status") is not None:
        parts.append(f"thermal={state['thermal_status']}")
    if isinstance(state.get("screen_on"), bool):
        parts.append(f"screen={'on' if state['screen_on'] else 'off'}")
    return ", ".join(parts) if parts else "unavailable"

def set_device_performance_mode(
    adb: str,
    serial: str,
    value: int | None,
    env: dict[str, str] | None = None,
    run=None,
    *,
    delete: bool = False,
) -> subprocess.CompletedProcess:
    run = run or _run_capture
    if delete:
        args = ["settings", "delete", "system", "performance_mode"]
    else:
        args = ["settings", "put", "system", "performance_mode", str(value)]
    try:
        return run(
            [adb, "-s", serial, "shell", *args],
            env=dict(os.environ if env is None else env),
            timeout=15,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise EnvironmentProblem(f"cannot change performance_mode via adb: {exc}") from exc
