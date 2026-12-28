"""Shared fake-device helpers for the testlab device tests."""

from __future__ import annotations

import os
import subprocess
import tomllib
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
CONFORMANCE = REPO / "tests" / "conformance"
SCENARIO_TABLE = tomllib.loads(
    (CONFORMANCE / "scenarios.toml").read_text(encoding="utf-8")
)["scenario"]
FAKE_PATH = str(Path("fake-bin"))
FAKE_ADB = str(Path(FAKE_PATH) / ("adb.cmd" if os.name == "nt" else "adb"))


def completed(cmd, rc=0, out="", err=""):
    return subprocess.CompletedProcess(cmd, rc, out, err)


def env_runs_for_filter(
    filter_text: str, table: dict | None = None
) -> list[str]:
    table = SCENARIO_TABLE if table is None else table
    return [
        sid
        for sid, entry in table.items()
        if entry.get("env")
        and (
            not filter_text
            or sid == filter_text
            or sid.startswith(filter_text)
        )
    ]


def shell_runs_per_repeat(extra_args, table: dict | None = None) -> int:
    filter_text = ""
    args = [str(arg) for arg in extra_args]
    for index, arg in enumerate(args):
        if arg == "--filter" and index + 1 < len(args):
            filter_text = args[index + 1]
        elif arg.startswith("--filter="):
            filter_text = arg.split("=", 1)[1]
    return 1 + len(env_runs_for_filter(filter_text, table))
