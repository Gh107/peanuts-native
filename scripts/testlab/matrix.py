from __future__ import annotations

import argparse
import sys
from pathlib import Path
from typing import Any

from .errors import InputError
from .judge_client import _scenarios_path, report_info, scenario_ids
from .util import _as_number


def ram_class_for_report(report: dict[str, Any]) -> str:
    raw = report.get("ram_total_mb")
    if raw is None and isinstance(report.get("device"), dict):
        raw = report["device"].get("ram_total_mb")
    total_mb = _as_number(raw)
    if total_mb is None or total_mb <= 0:
        return "unknown"
    gb = total_mb / 1024.0
    if gb <= 6:
        return "<=6"
    if gb <= 8:
        return "8"
    if gb <= 12:
        return "12"
    return "16+"

def matrix_cell(row: dict[str, Any] | None, simulated: bool) -> str:
    if row is None:
        return "-"
    status = str(row.get("status", ""))
    if status == "PASS":
        return "PASS"
    if status == "PASS-FALLBACK":
        return "PASS-FALLBACK [sim]" if simulated else "PASS-FALLBACK"
    if status == "SKIP":
        return "SKIP"
    if status == "FAIL":
        return "FAIL"
    return status or "FAIL"

def collect_matrix_reports(paths: list[str]) -> list[tuple[Path, dict[str, Any]]]:
    files: list[Path] = []
    for raw in paths:
        path = Path(raw)
        if not path.exists():
            raise InputError(f"matrix input not found: {path}")
        if path.is_dir():
            candidates = [
                candidate
                for candidate in sorted(path.rglob("*.json"))
                if candidate.is_file()
                and not candidate.name.startswith(".")
                and not candidate.name.endswith(".state.json")
            ]
            if not candidates:
                raise InputError(f"no report JSON files under {path}")
            files.extend(candidates)
        else:
            files.append(path)
    loaded: list[tuple[Path, dict[str, Any]]] = []
    for path in files:
        loaded.append((path, report_info(path)))
    loaded.sort(key=lambda item: (item[0].stat().st_mtime, item[0].name))
    return loaded

def format_matrix(
    loaded: list[tuple[Path, dict[str, Any]]],
    scenarios: list[str] | None = None,
) -> str:
    groups: dict[tuple[str, str, bool, str], tuple[Path, dict[str, Any]]] = {}
    for path, info in loaded:
        key = str(info["device_key"])
        simulated = bool(info["simulated"]) or key.endswith("-sim")
        ram = ram_class_for_report(info)
        injected = str(info.get("injected") or "")
        groups[(key, ram, simulated, injected)] = (path, info)
    scenario_ids: list[str] = []
    if scenarios:
        scenario_ids.extend(scenarios)
    for _path, info in loaded:
        for row in info.get("results", []):
            if isinstance(row, dict):
                sid = row.get("id")
                if isinstance(sid, str) and sid not in scenario_ids:
                    scenario_ids.append(sid)
    deduped: list[str] = []
    for sid in scenario_ids:
        if sid not in deduped:
            deduped.append(sid)
    scenario_ids = deduped
    headers = ["device_key", "ram_gb", "build", "kind", "injected", *scenario_ids]

    def make_rows(simulated: bool) -> list[list[str]]:
        out: list[list[str]] = []
        for (key, ram, is_sim, injected), (_path, info) in sorted(
            groups.items(),
            key=lambda item: (item[0][0], item[0][1], item[0][3], item[0][2]),
        ):
            if is_sim != simulated:
                continue
            by_id = {
                str(row.get("id", "")): row
                for row in info.get("results", [])
                if isinstance(row, dict)
            }
            commit = info.get("commit")
            build = str(commit) if isinstance(commit, str) and commit else "unknown"
            kind = "simulated" if is_sim else "real"
            if info.get("legacy"):
                kind += " [legacy]"
            row_out = [
                key,
                ram,
                build,
                kind,
                f"[injected={injected}]" if injected else "-",
            ]
            for sid in scenario_ids:
                row_out.append(matrix_cell(by_id.get(sid), is_sim))
            out.append(row_out)
        return out

    def md_table(rows: list[list[str]]) -> str:
        def escape(value: object) -> str:
            return str(value).replace("|", "\\|")

        lines = [
            "| " + " | ".join(escape(cell) for cell in headers) + " |",
            "| " + " | ".join("---" for _ in headers) + " |",
        ]
        for row in rows:
            lines.append("| " + " | ".join(escape(cell) for cell in row) + " |")
        return "\n".join(lines)

    real_rows = make_rows(False)
    sim_rows = make_rows(True)
    chunks: list[str] = []
    if real_rows:
        chunks.append(md_table(real_rows))
    if sim_rows:
        if chunks:
            chunks.append("")
        chunks.append("### Simulated (separate from real)")
        chunks.append("")
        chunks.append(md_table(sim_rows))
    return "\n".join(chunks) + "\n"

def cmd_matrix(args: argparse.Namespace) -> int:
    loaded = collect_matrix_reports(args.paths)
    scenarios = scenario_ids(_scenarios_path(args.scenarios))
    sys.stdout.write(format_matrix(loaded, scenarios))
    return 0
