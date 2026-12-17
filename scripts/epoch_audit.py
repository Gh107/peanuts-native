#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Audit Universal Epoch Gates, retire_by deadlines, engine-family lag, and promote baselines."""

from __future__ import annotations

import argparse
import datetime
import json
import re
import sys
from collections import Counter
from pathlib import Path
from typing import Any

REPO = Path(__file__).resolve().parents[1]
TITLE_ID_RE = re.compile(r"\b(0[14]00[0-9A-Fa-f]{12})\b")


def classify_engine(text: str) -> str:
    low = text.lower()
    if "unreal 5" in low or "ue5" in low or "ue 5" in low:
        return "UE5"
    if "unreal" in low or "ue4" in low or "ue 4" in low:
        return "UE4"
    if "ue3" in low or "unreal 3" in low:
        return "UE3"
    if "re engine" in low or ("capcom" in low and "re " in low):
        return "RE Engine"
    if "unity" in low:
        return "Unity"
    if any(k in low for k in ("sead", "lunchpack", "nintendo", "epd", "bezel", "pia", "nex")):
        return "Nintendo/SEAD"
    if "game freak" in low or "gflib" in low:
        return "Game Freak"
    if "monolith" in low:
        return "Monolith"
    if "koei" in low or "ktgl" in low or "katana" in low:
        return "KTGL/Koei"
    if "falcom" in low or "phyre" in low:
        return "Falcom"
    if "platinum" in low:
        return "Platinum"
    if "monogame" in low or "xna" in low or "fna" in low or ".net" in low:
        return "DotNet/MonoGame"
    return "Other/Custom"


def load_engine_families(root: Path) -> dict[str, str]:
    readme = root / "games" / "README.md"
    if not readme.is_file():
        return {}
    families: dict[str, str] = {}
    for line in readme.read_text(encoding="utf-8", errors="replace").splitlines():
        if not line.startswith("|"):
            continue
        m = TITLE_ID_RE.search(line)
        if m:
            families[m.group(1).upper()] = classify_engine(line)
    return families


def parse_rt_epochs(root: Path) -> dict[str, Any]:
    epochs_rs = root / "crates" / "rt-config" / "src" / "epochs.rs"
    if not epochs_rs.is_file():
        return {"floor": 0, "current": 0, "gates": []}
    text = epochs_rs.read_text(encoding="utf-8", errors="replace")
    floor_m = re.search(r"pub const PN_EPOCH_FLOOR:\s*u32\s*=\s*(\d+)\s*;", text)
    cur_m = re.search(r"pub const PN_EPOCH_CURRENT:\s*u32\s*=\s*(\d+)\s*;", text)

    doc_switch: dict[str, str] = {}
    for m in re.finditer(
        r"///[^\n]*?\(`((?:DM|DMSH_VK)_[A-Z0-9_]+)`\)[^\n]*\n\s*([A-Z][A-Za-z0-9]+)\s*=\s*\d+",
        text,
    ):
        doc_switch[m.group(2)] = m.group(1)

    engine_corpus = ""
    engine_dir = root / "engine"
    if engine_dir.is_dir():
        parts = [
            p.read_text(encoding="utf-8", errors="replace")
            for p in engine_dir.rglob("*")
            if p.is_file()
            and p.suffix in (".c", ".h", ".cpp", ".hpp", ".inc")
            and "/tests/" not in p.as_posix()
            and p.name != "pn_engine_config.h"
        ]
        engine_corpus = "\n".join(parts)

    gates: list[dict[str, Any]] = []
    for m in re.finditer(r"PnEpochGateInfo\s*\{([^}]+)\}", text):
        body = m.group(1)
        vm = re.search(r"id:\s*PnEpochGateId::([A-Z][A-Za-z0-9]+)", body)
        sm = re.search(r"subsystem:\s*PnEpochSubsystem::([A-Z][A-Za-z0-9]+)", body)
        em = re.search(r"epoch:\s*(\d+)", body)
        om = re.search(r"old_default:\s*(-?\d+)", body)
        rm = re.search(r"retired:\s*(true|false)", body)
        if not (vm and sm and em and om and rm):
            continue
        var = vm.group(1)
        gates.append(
            {
                "variant": var,
                "subsystem": sm.group(1),
                "epoch": int(em.group(1)),
                "old_default": int(om.group(1)),
                "retired": rm.group(1) == "true",
                "switch": doc_switch.get(var),
                "c_wired": f"PnEpochGateId_{var}" in engine_corpus if engine_corpus else False,
            }
        )
    return {
        "floor": int(floor_m.group(1)) if floor_m else 0,
        "current": int(cur_m.group(1)) if cur_m else 0,
        "gates": gates,
    }


def parse_tsv_gates(root: Path, today: datetime.date) -> dict[str, Any]:
    tsv = root / "peanuts-docs" / "reference" / "env_switches.tsv"
    retired_tsv = root / "peanuts-docs" / "reference" / "env_gates_retired.tsv"
    gates: list[dict[str, Any]] = []
    floor = 0
    if retired_tsv.is_file():
        for line in retired_tsv.read_text(encoding="utf-8", errors="replace").splitlines()[1:]:
            cols = line.split("\t")
            if len(cols) >= 2 and cols[1].isdigit():
                floor = max(floor, int(cols[1]))

    current = floor
    if tsv.is_file():
        for line in tsv.read_text(encoding="utf-8", errors="replace").splitlines()[1:]:
            cols = line.split("\t")
            if len(cols) >= 6 and cols[3].isdigit():
                ep = int(cols[3])
                current = max(current, ep)
                retire = cols[5]
                days_left: int | None = None
                try:
                    days_left = (datetime.date.fromisoformat(retire) - today).days
                except ValueError:
                    days_left = None
                gates.append(
                    {
                        "switch": cols[0],
                        "epoch": ep,
                        "old_default": cols[4],
                        "retire_by": retire,
                        "days_left": days_left,
                    }
                )
    return {"floor": floor, "current": current, "gates": gates}


def collect_status(root: Path, today: datetime.date) -> dict[str, Any]:
    rt = parse_rt_epochs(root)
    tsv = parse_tsv_gates(root, today)
    families = load_engine_families(root)

    tsv_by_sw = {g["switch"]: g for g in tsv["gates"]}
    for g in rt["gates"]:
        sw = g.get("switch")
        g["in_tsv"] = bool(sw and sw in tsv_by_sw)

    baseline_counts: Counter[int] = Counter()
    family_totals: Counter[str] = Counter()
    family_lag_tsv: Counter[str] = Counter()
    family_lag_rt: Counter[str] = Counter()

    games_dir = root / "games"
    total_profiles = 0
    if games_dir.is_dir():
        for p in sorted(games_dir.glob("*/game.tsv")):
            total_profiles += 1
            tid = p.parent.name.upper()
            fam = families.get(tid, "Other/Custom")
            txt = p.read_text(encoding="utf-8", errors="replace")
            m = re.search(r"(?m)^baseline\t([0-9]+)$", txt)
            b = int(m.group(1)) if m else 0
            baseline_counts[b] += 1
            family_totals[fam] += 1
            if b < tsv["current"]:
                family_lag_tsv[fam] += 1
            if b < rt["current"]:
                family_lag_rt[fam] += 1

    family_breakdown = [
        {
            "family": fam,
            "total": family_totals[fam],
            "below_tsv_current": family_lag_tsv[fam],
            "below_rt_current": family_lag_rt[fam],
        }
        for fam in sorted(family_totals, key=lambda k: (-family_totals[k], k))
    ]
    overdue = [g for g in tsv["gates"] if g["days_left"] is not None and g["days_left"] < 0]
    upcoming = [g for g in tsv["gates"] if g["days_left"] is not None and 0 <= g["days_left"] <= 30]

    return {
        "today": today.isoformat(),
        "rt_config": rt,
        "tsv": tsv,
        "profiles": {
            "total": total_profiles,
            "baselines": {str(k): v for k, v in sorted(baseline_counts.items())},
            "by_family": family_breakdown,
        },
        "overdue_count": len(overdue),
        "upcoming_count": len(upcoming),
    }


def render_status(report: dict[str, Any]) -> str:
    rt = report["rt_config"]
    tsv = report["tsv"]
    profs = report["profiles"]
    lines = [
        f"Epoch Audit ({report['today']})",
        f"  rt-config window: [{rt['floor']} .. {rt['current']}] ({len(rt['gates'])} gates)",
        f"  env_switches.tsv window: [{tsv['floor']} .. {tsv['current']}] ({len(tsv['gates'])} gates)",
        "",
        "rt-config gates:",
    ]
    for g in rt["gates"]:
        sw = g["switch"] or "-"
        lines.append(
            f"  epoch={g['epoch']} {g['subsystem']:6s} {g['variant']:26s} "
            f"switch={sw:22s} in_tsv={str(g['in_tsv']):5s} c_wired={g['c_wired']}"
        )
    lines += ["", "env_switches.tsv retire_by status:"]
    for g in tsv["gates"]:
        dl = g["days_left"]
        if dl is None:
            tag = "INVALID"
        elif dl < 0:
            tag = f"OVERDUE ({-dl}d ago)"
        elif dl <= 30:
            tag = f"UPCOMING (in {dl}d)"
        else:
            tag = f"ok ({dl}d)"
        lines.append(f"  {g['switch']:24s} epoch={g['epoch']} retire_by={g['retire_by']}  {tag}")

    lines += [
        "",
        f"Profiles ({profs['total']} total): baselines={profs['baselines']}",
        "Lag by engine family:",
    ]
    for row in profs["by_family"]:
        lines.append(
            f"  {row['family']:16s} total={row['total']:3d}  "
            f"below_tsv({tsv['current']})={row['below_tsv_current']:3d}  "
            f"below_rt({rt['current']})={row['below_rt_current']:3d}"
        )
    return "\n".join(lines) + "\n"


def _parse_titles(titles_arg: str | None, titles_file: Path | None) -> list[str]:
    out: list[str] = []
    if titles_arg:
        for tok in titles_arg.split(","):
            t = tok.strip().upper()
            if t:
                out.append(t)
    if titles_file:
        for raw in titles_file.read_text(encoding="utf-8").splitlines():
            t = raw.strip().split("#", 1)[0].strip().upper()
            if t:
                out.append(t)
    return list(dict.fromkeys(out))


def promote_baselines(
    root: Path,
    epoch: int,
    titles: list[str],
    *,
    apply: bool = False,
    force: bool = False,
) -> tuple[int, list[str]]:
    tsv = parse_tsv_gates(root, datetime.date.today())
    rt = parse_rt_epochs(root)
    floor = tsv["floor"]
    ceiling = tsv["current"]
    if epoch < floor or epoch > ceiling:
        hint = ""
        if ceiling < epoch <= rt["current"]:
            hint = (
                f" (games/game.py bounds baselines by env_switches.tsv [{floor} .. {ceiling}] "
                f"until epoch {epoch} gates are registered there)"
            )
        return 1, [f"epoch {epoch} is outside active window [{floor} .. {ceiling}]{hint}"]
    if not titles:
        return 1, ["no title IDs specified (--titles or --titles-file)"]

    messages: list[str] = []
    for tid in titles:
        path = root / "games" / tid / "game.tsv"
        if not path.is_file():
            return 1, [f"missing profile: {path}"]
        text = path.read_text(encoding="utf-8")
        lines = text.splitlines()
        cur = 0
        idx = None
        for i, line in enumerate(lines):
            if line.startswith("baseline\t"):
                idx = i
                val = line.split("\t", 1)[1].strip()
                cur = int(val) if val.isdigit() else 0
                break
        if cur > epoch and not force:
            return 1, [f"{tid}: current baseline {cur} > target {epoch} (pass --force to downgrade)"]
        if cur == epoch:
            messages.append(f"{tid}: already at baseline {epoch}")
            continue
        if idx is not None:
            lines[idx] = f"baseline\t{epoch}"
        else:
            insert_at = 1 if lines and lines[0].startswith("name\t") else 0
            lines.insert(insert_at, f"baseline\t{epoch}")
        new_text = "\n".join(lines) + ("\n" if text.endswith("\n") or not text else "")
        if apply:
            path.write_text(new_text, encoding="utf-8", newline="\n")
        mode = "updated" if apply else "would update"
        messages.append(f"{tid}: {mode} baseline {cur} -> {epoch}")
    return 0, messages


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd")

    p_status = sub.add_parser("status", help="Show epoch parity, retire_by status, and family lag")
    p_status.add_argument("--root", type=Path, default=REPO)
    p_status.add_argument("--json", action="store_true")
    p_status.add_argument("--today", help="Override today's date (YYYY-MM-DD)")
    p_status.add_argument("--strict-retire", action="store_true", help="Exit 1 if any gate is overdue")

    p_prom = sub.add_parser("promote", help="Promote baseline in selected games/<id>/game.tsv files")
    p_prom.add_argument("--root", type=Path, default=REPO)
    p_prom.add_argument("--epoch", type=int, required=True)
    p_prom.add_argument("--titles", help="Comma-separated title IDs")
    p_prom.add_argument("--titles-file", type=Path, help="File with one title ID per line")
    p_prom.add_argument("--apply", action="store_true", help="Write changes (default: dry-run)")
    p_prom.add_argument("--force", action="store_true", help="Allow lowering an existing higher baseline")

    raw_args = sys.argv[1:] if argv is None else argv
    if not raw_args or raw_args[0].startswith("-"):
        raw_args = ["status", *raw_args]
    args = parser.parse_args(raw_args)

    if args.cmd == "status":
        today = datetime.date.fromisoformat(args.today) if args.today else datetime.date.today()
        report = collect_status(args.root.resolve(), today)
        if args.json:
            sys.stdout.write(json.dumps(report, indent=2) + "\n")
        else:
            sys.stdout.write(render_status(report))
        if args.strict_retire and report["overdue_count"] > 0:
            return 1
        return 0

    titles = _parse_titles(args.titles, args.titles_file)
    rc, msgs = promote_baselines(args.root.resolve(), args.epoch, titles, apply=args.apply, force=args.force)
    stream = sys.stderr if rc else sys.stdout
    for m in msgs:
        print(m, file=stream)
    return rc


if __name__ == "__main__":
    raise SystemExit(main())
