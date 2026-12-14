"""Test lab: off-device verdicts for ``peanuts-conformance/2`` reports.

Usage:
  testlab.py doctor
  testlab.py run --level {0,1}
  testlab.py compare <report.json> [--baseline <report.json>]
                     [--scenarios tests/conformance/scenarios.toml]
                     [--known-dir tests/conformance/known] [--json] [--single-run]
  testlab.py rejudge <report.json> ... [--scenarios ...] [--known-dir ...] [--json] [--single-run]

Per scenario, the first matching verdict wins:
  KNOWN       fails (FAIL status, broken/missing budget) and listed in known with expect=FAIL
  NEW-FAIL    FAIL status, broken budget, a missing budgeted metric on a non-SKIP row, or a
              scenario declared in scenarios.toml that is absent from an unfiltered report
  FIXED       listed in known as FAIL/SKIP but now passes
  NEW-SKIP    SKIP now, baseline had PASS/PASS-FALLBACK, not listed as SKIP in known
  REGRESSION  passes but a tracked metric is worse than baseline by more than regress_pct
              (or max(regress_pct, 2 x baseline spread) when the baseline has a spread block)
  REGRESSION? same as REGRESSION, but a performance_mode mismatch with the baseline,
              thermal throttling, or a single run (--repeat 1) leaves it unconfirmed:
              rerun in the same performance_mode or with --repeat 3, or re-baseline
              (exit 2); charging differences only warn
  PASS        everything else that passed (PASS or PASS-FALLBACK)
  SKIP        SKIP now and not NEW-SKIP (no baseline, baseline also SKIP/FAIL, or
              listed as SKIP in known)
  NOT-RUN     declared in scenarios.toml but absent from a report whose filter is set;
              it does not affect the exit code

Exit codes: 0 no NEW-FAIL/NEW-SKIP/REGRESSION, 1 at least one (NEW-FAIL takes precedence over
REGRESSION?), 2 input problem or REGRESSION?.
"""

from __future__ import annotations

import argparse
import sys

from .doctor import cmd_doctor
from .errors import EnvironmentProblem, InputError
from .host import cmd_run_level
from .judge_client import cmd_compare, cmd_rejudge
from .paths import DEFAULT_KNOWN_DIR, DEFAULT_SCENARIOS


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

    sub.add_parser("doctor", help="report available tools and devices")

    run = sub.add_parser("run", help="run the host test levels")
    run.add_argument("--level", type=int, choices=(0, 1), required=True, help="host test level (0 fast, 1 full)")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    try:
        if args.command == "compare":
            return cmd_compare(args)
        if args.command == "rejudge":
            return cmd_rejudge(args)
        if args.command == "doctor":
            return cmd_doctor(args)
        return cmd_run_level(args)
    except (InputError, EnvironmentProblem) as exc:
        print(f"testlab: {exc}", file=sys.stderr)
        return 2
