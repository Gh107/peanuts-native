"""Test lab: off-device verdicts for ``peanuts-conformance/2`` reports.

Usage:
  testlab.py doctor
  testlab.py coverage [--json] [--root <dir>]
  testlab.py run --level {0,1,2} [--icd <lvp_icd.json>] [--filter <id>]
  testlab.py run --device [<serial>] [--sim-mali] [--save-baseline] [--filter <prefix>]
                     [--repeat N (default 3)] [--match-baseline-state] [--inject <name>]
  testlab.py compare <report.json> [--baseline <report.json>]
                     [--scenarios tests/conformance/scenarios.toml]
                     [--known-dir tests/conformance/known] [--json] [--single-run]
  testlab.py rejudge <report.json> ... [--scenarios ...] [--known-dir ...] [--json] [--single-run]
  testlab.py matrix <reports or dirs...> [--scenarios ...]
  testlab.py validate-report <report.json|report.zip|dir> [--format text|tsv|md]
                            [--scenarios ...] [--known-dir ...]
  testlab.py corpus run|job|judge ...   (frame corpus replays: scripts/testlab/corpus.py)

Per scenario, the first matching verdict wins:
  KNOWN       fails (FAIL status, broken/missing budget) and listed in known with expect=FAIL
  NEW-FAIL    FAIL status, broken budget, a missing budgeted metric on a non-SKIP row, or a
              scenario declared in scenarios.toml that is absent from an unfiltered report
  FIXED       listed in known as FAIL/SKIP but now passes
  NEW-SKIP    SKIP now, baseline had PASS/PASS-FALLBACK, not listed as SKIP in known
  REGRESSION  passes but a tracked metric is worse than baseline by more than regress_pct
              (or min(max(regress_pct, 2 x baseline spread), spread_cap_pct) when the
              baseline has a spread block; spread_cap_pct defaults to 30 and the reason
              says "tolerance capped at X%" when the cap lowers the tolerance)
  REGRESSION? same as REGRESSION, but a performance_mode mismatch with the baseline,
              thermal throttling, or a single run (--repeat 1) leaves it unconfirmed:
              rerun in the same performance_mode or with --repeat 3, or re-baseline
              (exit 2); charging differences only warn
  PASS        everything else that passed (PASS or PASS-FALLBACK)
  SKIP        SKIP now and not NEW-SKIP (no baseline, baseline also SKIP/FAIL, or
              listed as SKIP in known)
  NOT-RUN     declared in scenarios.toml but absent from a report whose filter is set;
              it does not affect the exit code

Injected reports (--inject NAME) label rows and counts with [injected=NAME] and
cannot be used as baselines.

Exit codes: 0 no NEW-FAIL/NEW-SKIP/REGRESSION, 1 at least one (NEW-FAIL takes precedence over
REGRESSION?), 2 input problem or REGRESSION?.

validate-report exits 0 when every report is OK or ATTENTION-only, 1 when a report has a
NEW-FAIL, NEW-SKIP or REGRESSION, and 2 for invalid input (bad JSON, zip, unsafe path or format).
"""

from __future__ import annotations

import argparse
import contextlib
import io
import os
import sys
from pathlib import Path

from .device import cmd_run_device
from .desktop import cmd_run_desktop
from .doctor import cmd_doctor
from .corpus import add_parser as add_corpus_parser, cmd_corpus
from .coverage import cmd_coverage
from .errors import EnvironmentProblem, InputError
from .host import cmd_run_level
from .ingest import cap_label, cap_reason, collect_reports, path_label
from .judge_client import _judge_proc, cmd_compare, cmd_rejudge
from .matrix import cmd_matrix
from .paths import DEFAULT_KNOWN_DIR, DEFAULT_SCENARIOS


def cmd_run(args: argparse.Namespace) -> int:
    if args.level is not None:
        raw_repeat = getattr(args, "repeat", None)
        if raw_repeat is not None and int(raw_repeat) != 1:
            raise InputError("--repeat requires --device")
        if getattr(args, "match_baseline_state", False):
            raise InputError("--match-baseline-state requires --device")
        if getattr(args, "inject", ""):
            raise InputError("--inject requires --device")
        if args.level == 2:
            if getattr(args, "save_baseline", False):
                raise InputError(
                    "--save-baseline requires --device; desktop runs are correctness-only "
                    "and never save device baselines"
                )
            return cmd_run_desktop(args)
        return cmd_run_level(args)
    return cmd_run_device(args)


def _add_common(parser: argparse.ArgumentParser) -> None:
    parser.add_argument(
        "--scenarios",
        help=f"scenarios TOML (default: {DEFAULT_SCENARIOS})",
    )
    parser.add_argument(
        "--known-dir",
        help=f"known failures directory (default: {DEFAULT_KNOWN_DIR})",
    )
    parser.add_argument("--json", action="store_true", help="emit verdicts as a JSON list")
    parser.add_argument(
        "--single-run",
        action="store_true",
        help="a single-run report: tracked regressions are reported REGRESSION? (exit 2)",
    )


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="testlab.py",
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    sub = parser.add_subparsers(dest="command", required=True)

    compare = sub.add_parser("compare", help="judge a report, optionally against a baseline")
    compare.add_argument("report", help="peanuts-conformance/2 report JSON")
    compare.add_argument("--baseline", help="baseline peanuts-conformance/2 report JSON")
    _add_common(compare)

    rejudge = sub.add_parser("rejudge", help="judge reports without a baseline")
    rejudge.add_argument("reports", nargs="+", metavar="report.json")
    _add_common(rejudge)

    matrix = sub.add_parser("matrix", help="render a markdown matrix of saved reports")
    matrix.add_argument("paths", nargs="+", metavar="report-or-dir")
    matrix.add_argument(
        "--scenarios",
        help=f"scenarios TOML (default: {DEFAULT_SCENARIOS})",
    )

    validate_report = sub.add_parser(
        "validate-report", help="check a tester conformance report, zip or folder"
    )
    validate_report.add_argument(
        "path", help="peanuts-conformance/2 report JSON, zip archive, or folder of them"
    )
    validate_report.add_argument(
        "--format",
        choices=("text", "tsv", "md"),
        default="text",
        help="print verdict blocks (text, default) or one validation-page row per report",
    )
    validate_report.add_argument(
        "--scenarios",
        help=f"scenarios TOML (default: {DEFAULT_SCENARIOS})",
    )
    validate_report.add_argument(
        "--known-dir",
        help=f"known failures directory (default: {DEFAULT_KNOWN_DIR})",
    )

    sub.add_parser("doctor", help="report available tools and devices")
    add_corpus_parser(sub)

    coverage = sub.add_parser(
        "coverage", help="static NVN coverage numbers and switch-to-profile census"
    )
    coverage.add_argument("--json", action="store_true", help="emit the report as JSON")
    coverage.add_argument(
        "--root",
        metavar="DIR",
        help="checkout to inspect (default: this repository)",
    )

    run = sub.add_parser("run", help="run host levels or the on-device conformance suite")
    group = run.add_mutually_exclusive_group(required=True)
    group.add_argument(
        "--level",
        type=int,
        choices=(0, 1, 2),
        help="host test level (0 fast, 1 full, 2 desktop lavapipe correctness lane)",
    )
    group.add_argument(
        "--device",
        nargs="?",
        const="",
        metavar="SERIAL",
        help="run the conformance suite on an adb device (serial optional if one device)",
    )
    run.add_argument("--sim-mali", action="store_true", help="set DM_VK_FORCE_* for simulated Mali mode")
    run.add_argument(
        "--save-baseline",
        action="store_true",
        help="copy a clean device report to tests/conformance/baselines/<device_key>.json",
    )
    run.add_argument(
        "--filter",
        default=None,
        help=(
            "pass a scenario id/prefix filter to nxconformance (an explicit "
            "empty value is an error only for --level 2)"
        ),
    )
    run.add_argument(
        "--icd",
        default=None,
        metavar="PATH",
        help=(
            "lavapipe Vulkan ICD JSON for --level 2 (default: $TESTLAB_ICD or "
            "/usr/share/vulkan/icd.d/lvp_icd.json)"
        ),
    )
    run.add_argument(
        "--repeat",
        type=int,
        default=None,
        metavar="N",
        help="run the device suite N times back-to-back and take medians (default 3)",
    )
    run.add_argument(
        "--match-baseline-state",
        action="store_true",
        help=(
            "set performance_mode to the baseline sidecar value for the run and "
            "restore the original value afterwards"
        ),
    )
    run.add_argument(
        "--inject",
        default="",
        metavar="NAME",
        help="build with a compile-time TESTLAB_INJECT_<NAME> regression injection (leak, slow, bcn, clear)",
    )
    return parser


def _one_line(text: str) -> str:
    return " ".join(str(text).split())


_UTF8_ENV = {
    "PYTHONIOENCODING": "utf-8",
    "PYTHONUTF8": "1",
    "LC_ALL": "C.UTF-8",
    "LANG": "C.UTF-8",
}


def _force_utf8_output() -> None:
    for stream in (sys.stdout, sys.stderr):
        reconfigure = getattr(stream, "reconfigure", None)
        if reconfigure is None:
            continue
        try:
            reconfigure(encoding="utf-8")
        except (ValueError, OSError, io.UnsupportedOperation):
            pass


@contextlib.contextmanager
def _utf8_child_env():
    previous = {key: os.environ.get(key) for key in _UTF8_ENV}
    try:
        os.environ.update(_UTF8_ENV)
        yield
    finally:
        for key, value in previous.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value


def cmd_validate_report(args: argparse.Namespace) -> int:
    _force_utf8_output()
    label = cap_label(_one_line(path_label(Path(args.path))))
    inputs = None
    failed: list[tuple[str, str]] = []
    try:
        inputs = collect_reports(args.path)
    except InputError as exc:
        failed.append((label, cap_reason(_one_line(str(exc)))))
    try:
        argv = ["validate-report", "--format", args.format]
        if args.scenarios:
            argv += ["--scenarios", args.scenarios]
        if args.known_dir:
            argv += ["--known-dir", args.known_dir]
        paths: list[str] = []
        if inputs is not None:
            for report in inputs.reports:
                argv += ["--label", report.label]
            paths = [str(report.path) for report in inputs.reports]
            for item in inputs.invalid:
                failed.append((item.label, item.reason))
        for item_label, reason in failed:
            argv += ["--invalid-label", item_label, "--invalid-reason", reason]
        argv.append("--")
        argv += paths
        with _utf8_child_env():
            proc = _judge_proc(argv)
    finally:
        if inputs is not None:
            inputs.close()
    if proc.stdout:
        sys.stdout.write(proc.stdout)
        sys.stdout.flush()
    if proc.stderr:
        sys.stderr.write(proc.stderr)
        sys.stderr.flush()
    return proc.returncode


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    try:
        if args.command == "compare":
            return cmd_compare(args)
        if args.command == "rejudge":
            return cmd_rejudge(args)
        if args.command == "doctor":
            return cmd_doctor(args)
        if args.command == "matrix":
            return cmd_matrix(args)
        if args.command == "validate-report":
            return cmd_validate_report(args)
        if args.command == "coverage":
            return cmd_coverage(args)
        if args.command == "corpus":
            return cmd_corpus(args)
        return cmd_run(args)
    except (InputError, EnvironmentProblem) as exc:
        print(f"testlab: {exc}", file=sys.stderr)
        return 2
