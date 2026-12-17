from __future__ import annotations

import argparse
import sys
from pathlib import Path

from .errors import InputError
from .judge_client import _scenarios_path, _judge_proc, _judge_error


def matrix_paths(paths: list[str]) -> list[Path]:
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
    return sorted(files, key=lambda p: (p.stat().st_mtime, p.name))


def cmd_matrix(args: argparse.Namespace) -> int:
    paths = matrix_paths(args.paths)
    proc = _judge_proc(["matrix", "--scenarios", str(_scenarios_path(args.scenarios)), "--paths-stdin"], payload=list(map(str, paths)))
    if proc.returncode:
        raise InputError(_judge_error(proc))
    sys.stdout.write(proc.stdout)
    return 0
