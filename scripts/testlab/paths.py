from __future__ import annotations

import sys
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent.parent

DEFAULT_SCENARIOS = REPO / "tests" / "conformance" / "scenarios.toml"

DEFAULT_KNOWN_DIR = REPO / "tests" / "conformance" / "known"

DEFAULT_BASELINES_DIR = REPO / "tests" / "conformance" / "baselines"

DEFAULT_HOST_KNOWN = REPO / "tests" / "testlab" / "host-known.tsv"

DEFAULT_CERTIFIED = REPO / "tests" / "testlab" / "certified.tsv"

DEFAULT_BUILD_DIR = REPO / "build" / "testlab"

DEFAULT_HOST_KNOWN_LOCAL = DEFAULT_BUILD_DIR / "host-known.local.tsv"

LOG_DIR = DEFAULT_BUILD_DIR / "logs"

REPORT_DIR = DEFAULT_BUILD_DIR / "reports"

DEVICE_STAGE = "/data/local/tmp/testlab"

PREFERRED_NDK = "28.2.13676358"

PREFERRED_PLATFORM = "android-36"

PREFERRED_BUILD_TOOLS = "35.0.0"

MIN_PYTHON = (3, 11)

PYTHON = sys.executable

STATE_SCHEMA = "peanuts-testlab-state/1"

HOST_KNOWN_HEADER = ("step", "test_id", "reason", "issue")

CERTIFIED_HEADER = ("device_key", "model", "gpu", "driver", "ram_gb", "owner", "perf_mode", "notes")

VERDICTS = ("KNOWN", "NEW-FAIL", "FIXED", "NEW-SKIP", "REGRESSION", "REGRESSION?", "PASS", "SKIP")

INJECTIONS = ("leak", "slow", "bcn", "clear", "devlost")

HOST_VERDICTS = ("NEW-FAIL", "KNOWN", "FIXED", "PASS")

ACTIONABLE = frozenset(("NEW-FAIL", "NEW-SKIP", "REGRESSION"))

FLAKY_TESTS = frozenset(("spv_passes_500_shader_benchmark",))
