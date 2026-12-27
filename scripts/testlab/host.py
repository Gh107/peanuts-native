from __future__ import annotations

import argparse
import os
import platform
import re
import subprocess
import sys
import time
from dataclasses import dataclass, field
from datetime import datetime, timezone
from pathlib import Path

from .doctor import (
    _rust_component_names,
    find_lz4_python,
    python_has_packages,
    rust_missing_components,
)
from .errors import EnvironmentProblem, InputError
from .judge_client import _judge_json
from .paths import (
    CERTIFIED_HEADER,
    DEFAULT_BUILD_DIR,
    DEFAULT_CERTIFIED,
    DEFAULT_HOST_KNOWN,
    DEFAULT_KNOWN_DIR,
    DEFAULT_SCENARIOS,
    FLAKY_TESTS,
    HOST_KNOWN_HEADER,
    LOG_DIR,
    MIN_PYTHON,
    PYTHON,
    REPO,
)
from .util import _display_path, _find_executable, _run_capture, _run_logged, _write_log

RUST_CORE_GATE = "scripts/rust_core_gate.py"


@dataclass(frozen=True)
class HostKnownEntry:
    step: str
    test_id: str
    reason: str
    issue: str
    line: int = 0

@dataclass(frozen=True)
class Step:
    """One named host step; the table lives in ``STEPS`` below."""

    name: str
    levels: tuple[int, ...]
    kind: str
    command: tuple[str, ...] = ()
    description: str = ""
    flaky: tuple[str, ...] = ()

@dataclass
class StepOutcome:
    failures: list[str] = field(default_factory=list)
    flaky: list[str] = field(default_factory=list)
    flaky_failed: list[str] = field(default_factory=list)
    note: str = ""
    log: Path | None = None
    exit_code: int = 0

@dataclass(frozen=True)
class HostVerdict:
    verdict: str
    name: str
    reason: str
    log: Path | None = None
    fixed: tuple[str, ...] = ()
    flaky: tuple[str, ...] = ()
    flaky_failed: tuple[str, ...] = ()


def load_host_known(path: Path = DEFAULT_HOST_KNOWN) -> dict[tuple[str, str], HostKnownEntry]:
    """Parse ``tests/testlab/host-known.tsv`` (4 tab-separated columns)."""
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except OSError as exc:
        raise InputError(f"cannot read host known failures {path}: {exc}") from exc
    entries: dict[tuple[str, str], HostKnownEntry] = {}
    for lineno, line in enumerate(lines, 1):
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        cols = line.split("\t")
        if tuple(c.strip() for c in cols) == HOST_KNOWN_HEADER:
            continue
        if len(cols) != 4:
            raise InputError(
                f"{path}:{lineno}: expected 4 tab-separated columns, got {len(cols)}"
            )
        step = cols[0].strip()
        test_id = cols[1].strip()
        if not step:
            raise InputError(f"{path}:{lineno}: empty step")
        if not test_id:
            raise InputError(f"{path}:{lineno}: empty test_id")
        entries[(step, test_id)] = HostKnownEntry(
            step=step,
            test_id=test_id,
            reason=cols[2].strip(),
            issue=cols[3].strip(),
            line=lineno,
        )
    return entries

def load_host_known_with_local(
    repo: Path = REPO, local_path: Path | None = None
) -> dict[tuple[str, str], HostKnownEntry]:
    """Load committed known failures and an optional untracked local list."""
    committed = repo / "tests" / "testlab" / "host-known.tsv"
    local = (
        repo / "build" / "testlab" / "host-known.local.tsv"
        if local_path is None
        else local_path
    )
    entries = load_host_known(committed)
    if local.is_file():
        entries.update(load_host_known(local))
    return entries


def load_certified(path: Path = DEFAULT_CERTIFIED) -> list[dict[str, str]]:
    """Parse ``tests/testlab/certified.tsv`` (8 tab-separated columns)."""
    try:
        lines = path.read_text(encoding="utf-8").splitlines()
    except OSError as exc:
        raise InputError(f"cannot read certified devices {path}: {exc}") from exc
    entries: list[dict[str, str]] = []
    seen: set[str] = set()
    for lineno, line in enumerate(lines, 1):
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        cols = line.split("\t")
        if tuple(c.strip() for c in cols) == CERTIFIED_HEADER:
            continue
        if len(cols) != len(CERTIFIED_HEADER):
            raise InputError(
                f"{path}:{lineno}: expected {len(CERTIFIED_HEADER)} tab-separated columns, "
                f"got {len(cols)}"
            )
        row = {
            key: value.strip()
            for key, value in zip(CERTIFIED_HEADER, (col.strip() for col in cols))
        }
        for key in CERTIFIED_HEADER:
            if not row[key]:
                raise InputError(f"{path}:{lineno}: empty {key}")
        if any(ch.isspace() for ch in row["device_key"]):
            raise InputError(f"{path}:{lineno}: device_key must not contain whitespace")
        software_key = row["device_key"].lower()
        if software_key.endswith("-sim"):
            software_key = software_key[: -len("-sim")]
        if software_key in {"llvmpipe", "lavapipe", "softpipe", "swiftshader"}:
            raise InputError(
                f"{path}:{lineno}: device_key {row['device_key']!r} is a desktop/software "
                "driver, not a certified device"
            )
        try:
            ram_gb = float(row["ram_gb"])
        except ValueError as exc:
            raise InputError(f"{path}:{lineno}: ram_gb is not a number") from exc
        if ram_gb <= 0:
            raise InputError(f"{path}:{lineno}: ram_gb must be positive")
        if row["device_key"] in seen:
            raise InputError(f"{path}:{lineno}: duplicate device_key {row['device_key']!r}")
        seen.add(row["device_key"])
        entries.append(row)
    if not entries:
        raise InputError(f"{path}: no certified device rows")
    return entries


def _check_host_known_steps(
    entries: dict[tuple[str, str], HostKnownEntry], path: Path
) -> None:
    step_names = {step.name for step in STEPS}
    for (step_name, _test_id), entry in entries.items():
        if step_name not in step_names:
            raise InputError(
                f"{path}:{entry.line}: host-known step {step_name!r} "
                "is not in the STEPS table"
            )


def validate_conformance_inputs(
    scenarios_path: Path = DEFAULT_SCENARIOS,
    known_dir: Path = DEFAULT_KNOWN_DIR,
    host_known_path: Path = DEFAULT_HOST_KNOWN,
    host_known_local: Path | None = None,
    certified_path: Path = DEFAULT_CERTIFIED,
) -> str:
    """Validate scenarios.toml, known/*.tsv, host-known files and certified.tsv."""
    summary = _judge_json(
        [
            "validate",
            "--scenarios",
            str(scenarios_path),
            "--known-dir",
            str(known_dir),
        ],
        forward_stderr=True,
    )
    if not isinstance(summary, dict):
        raise InputError("conformance-judge validate did not return an object")
    host_known = load_host_known(host_known_path)
    _check_host_known_steps(host_known, host_known_path)
    if host_known_local is not None and host_known_local.is_file():
        local_known = load_host_known(host_known_local)
        _check_host_known_steps(local_known, host_known_local)
        host_known.update(local_known)
    certified = load_certified(certified_path)
    return (
        f"{summary['scenarios']} scenarios, {summary['known_files']} known/*.tsv file(s) "
        f"({summary['known_rows']} row(s)), {len(host_known)} host-known row(s), "
        f"{len(certified)} certified device(s) valid"
    )

@dataclass
class RunContext:
    level: int
    repo: Path = REPO
    build_dir: Path = DEFAULT_BUILD_DIR
    log_dir: Path = LOG_DIR
    env: dict[str, str] = field(default_factory=dict)
    lz4_python: str | None = None
    python: str = PYTHON

def parse_unittest_failures(output: str) -> list[str]:
    ids: list[str] = []
    for line in output.splitlines():
        match = re.match(r"^(?:FAIL|ERROR):\s+(\S+)(?:\s+\(([^)]+)\))?", line)
        if not match:
            continue
        ident = match.group(2) or match.group(1)
        if ident not in ids:
            ids.append(ident)
    return ids

def parse_clippy_failures(output: str) -> list[str]:
    lines = output.splitlines()
    ids: list[str] = []
    for index, line in enumerate(lines):
        match = re.match(r"^error(?:\[[^\]]+\])?:\s*(.*)$", line)
        if not match:
            continue
        message = match.group(1).strip()
        if message.startswith(("could not compile ", "aborting due to ", "build failed")):
            continue
        ident: str | None = None
        for follow in lines[index + 1 : index + 12]:
            location = re.match(r"^\s*-->\s+([^\s:]+):(\d+):\d+", follow)
            if location:
                ident = f"{location.group(1)}:{location.group(2)}"
                break
            if re.match(r"^error(?:\[[^\]]+\])?:", follow):
                break
        if ident is None:
            ident = f"unattributed: {message or 'error'}"
        if ident not in ids:
            ids.append(ident)
    return ids

def parse_cargo_test_failures(output: str) -> list[str]:
    ids: list[str] = []
    for line in output.splitlines():
        match = re.match(r"^test\s+(\S+)\s+\.\.\.\s+FAILED\s*$", line.strip())
        if match and match.group(1) not in ids:
            ids.append(match.group(1))
    return ids

def parse_ctest_failures(output: str) -> list[str]:
    ids: list[str] = []
    after_header = False
    for line in output.splitlines():
        if "The following tests FAILED:" in line:
            after_header = True
            continue
        if after_header:
            match = re.match(r"^\s*\d+\s+-\s+(\S+)", line)
            if match:
                ident = match.group(1)
                if ident not in ids:
                    ids.append(ident)
            elif line.strip() and not line.startswith(" "):
                after_header = False
    return ids

def parse_crlf_failures(output: str) -> list[str]:
    ids: list[str] = []
    found = False
    for line in output.splitlines():
        if line.startswith("Found CR bytes"):
            found = True
            continue
        if found and line.startswith("  "):
            item = line.strip()
            if item and item not in ids:
                ids.append(item)
    return ids

def _flaky_match(name: str, flaky: tuple[str, ...]) -> str | None:
    for candidate in flaky:
        if name == candidate or name.endswith("::" + candidate):
            return candidate
    return None

def _simple_command_step(step: Step, log_path: Path, ctx: RunContext, parser=None) -> StepOutcome:
    proc = _run_logged(step.command, log_path, env=ctx.env, cwd=ctx.repo)
    output = (proc.stdout or "") + (proc.stderr or "")
    if proc.returncode == 0:
        return StepOutcome(exit_code=0, log=log_path, note="ok")
    failures = parser(output) if parser else []
    if not failures:
        failures = [step.name]
    return StepOutcome(failures=failures, log=log_path, exit_code=proc.returncode)

def _testlab_tests_step(step: Step, log_path: Path, ctx: RunContext) -> StepOutcome:
    tests = sorted((ctx.repo / "tests").glob("test_testlab_*.py"))
    if not tests:
        raise EnvironmentProblem("no testlab unit test files found under tests/")
    cmd = [ctx.python, "-m", "unittest", "-v", *[str(p.relative_to(ctx.repo)) for p in tests]]
    proc = _run_logged(cmd, log_path, env=ctx.env, cwd=ctx.repo, timeout=600)
    output = (proc.stdout or "") + (proc.stderr or "")
    if proc.returncode == 0:
        count = re.search(r"Ran (\d+) test", output)
        detail = f"{count.group(1)} tests passed" if count else "tests passed"
        return StepOutcome(exit_code=0, log=log_path, note=detail)
    failures = parse_unittest_failures(output)
    if not failures:
        failures = [step.name]
    return StepOutcome(failures=failures, log=log_path, exit_code=proc.returncode)

def _crlf_step(step: Step, log_path: Path, ctx: RunContext) -> StepOutcome:
    code = (
        "import sys; sys.path.insert(0, 'scripts'); "
        "import rust_core_gate; sys.exit(rust_core_gate.check_lf_only())"
    )
    proc = _run_logged([PYTHON, "-c", code], log_path, env=ctx.env, cwd=ctx.repo)
    if proc.returncode == 0:
        return StepOutcome(exit_code=0, log=log_path, note="0 files with CR")
    failures = parse_crlf_failures((proc.stdout or "") + (proc.stderr or ""))
    if not failures:
        failures = [step.name]
    return StepOutcome(failures=failures, log=log_path, exit_code=proc.returncode)

def _rust_core_gate_step(step: Step, log_path: Path, ctx: RunContext) -> StepOutcome:
    gate = ctx.repo / RUST_CORE_GATE
    if not gate.is_file():
        _write_log(
            log_path,
            f"OK: {RUST_CORE_GATE} is not present on this base; skipped\n",
            append=False,
        )
        return StepOutcome(
            exit_code=0,
            log=log_path,
            note=f"{RUST_CORE_GATE} not present; skipped",
        )
    return _simple_command_step(step, log_path, ctx)

def _inputs_step(step: Step, log_path: Path, ctx: RunContext) -> StepOutcome:
    try:
        message = validate_conformance_inputs(
            ctx.repo / "tests" / "conformance" / "scenarios.toml",
            ctx.repo / "tests" / "conformance" / "known",
            ctx.repo / "tests" / "testlab" / "host-known.tsv",
            ctx.repo / "build" / "testlab" / "host-known.local.tsv",
            ctx.repo / "tests" / "testlab" / "certified.tsv",
        )
    except InputError as exc:
        _write_log(log_path, f"FAIL: {exc}\n", append=False)
        raise
    _write_log(log_path, f"OK: {message}\n", append=False)
    return StepOutcome(exit_code=0, log=log_path, note=message)

def _rust_tests_step(step: Step, log_path: Path, ctx: RunContext) -> StepOutcome:
    env = dict(ctx.env)
    env["PYTHONUTF8"] = "1"
    if ctx.lz4_python:
        env["PYTHON"] = ctx.lz4_python
    cmd = [
        "cargo",
        "test",
        "--manifest-path",
        "crates/Cargo.toml",
        "--workspace",
        "--locked",
    ]
    proc = _run_logged(cmd, log_path, env=env, cwd=ctx.repo, timeout=1800)
    output = (proc.stdout or "") + (proc.stderr or "")
    failures = parse_cargo_test_failures(output)
    flaky_passed: list[str] = []
    flaky_failed: list[str] = []
    if failures and step.flaky:
        retry_for: list[tuple[str, str]] = []
        for failure in failures:
            match = _flaky_match(failure, step.flaky)
            if match:
                retry_for.append((failure, match))
        retried: set[str] = set()
        for failure, flaky_id in retry_for:
            if flaky_id in retried:
                continue
            retried.add(flaky_id)
            _write_log(log_path, f"\n=== retry FLAKY {flaky_id} ===\n")
            retry_cmd = [
                "cargo",
                "test",
                "--manifest-path",
                "crates/Cargo.toml",
                "--workspace",
                "--locked",
                flaky_id,
            ]
            retry = _run_logged(retry_cmd, log_path, env=env, cwd=ctx.repo, timeout=900)
            _write_log(
                log_path,
                (retry.stdout or "") + (retry.stderr or "") + f"\nretry exit={retry.returncode}\n",
            )
            failures = [f for f in failures if _flaky_match(f, step.flaky) != flaky_id]
            if retry.returncode == 0:
                flaky_passed.append(flaky_id)
            else:
                flaky_failed.append(flaky_id)
    if proc.returncode != 0 and not failures and not flaky_passed and not flaky_failed:
        failures = [step.name]
    if not failures:
        if flaky_passed and flaky_failed:
            note = "passed; flaky retry mixed"
        elif flaky_passed:
            note = "passed after flaky retry"
        elif flaky_failed:
            note = "known flaky failed both attempts"
        else:
            note = "passed"
        return StepOutcome(
            flaky=flaky_passed,
            flaky_failed=flaky_failed,
            log=log_path,
            exit_code=0,
            note=note,
        )
    return StepOutcome(
        failures=failures,
        flaky=flaky_passed,
        flaky_failed=flaky_failed,
        log=log_path,
        exit_code=1,
    )

def _clippy_step(step: Step, log_path: Path, ctx: RunContext) -> StepOutcome:
    cmd = [
        "cargo",
        "clippy",
        "--manifest-path",
        "crates/Cargo.toml",
        "--workspace",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ]
    proc = _run_logged(cmd, log_path, env=ctx.env, cwd=ctx.repo, timeout=900)
    if proc.returncode == 0:
        return StepOutcome(exit_code=0, log=log_path, note="no warnings")
    output = (proc.stdout or "") + (proc.stderr or "")
    failures = parse_clippy_failures(output)
    if not failures:
        failures = [step.name]
    return StepOutcome(failures=failures, log=log_path, exit_code=proc.returncode)

def _peanuts_tests_step(step: Step, log_path: Path, ctx: RunContext) -> StepOutcome:
    tests = sorted((ctx.repo / "tests").glob("test_*.py"))
    if not tests:
        raise EnvironmentProblem("no tests/test_*.py files found")
    per_test_dir = log_path.parent / "peanuts-tests"
    per_test_dir.mkdir(parents=True, exist_ok=True)
    lines = [f"peanuts tests loop: {len(tests)} file(s) at {datetime.now(timezone.utc).isoformat()}\n"]
    failures: list[str] = []
    started = time.monotonic()
    for test in tests:
        rel = test.relative_to(ctx.repo).as_posix()
        test_log = per_test_dir / f"{test.stem}.log"
        t0 = time.monotonic()
        try:
            proc = _run_capture(
                [ctx.python, rel],
                env=ctx.env,
                cwd=ctx.repo,
                timeout=900,
                text=True,
            )
            output = (proc.stdout or "") + (proc.stderr or "")
            rc = proc.returncode
        except subprocess.TimeoutExpired as exc:
            stdout: str = exc.stdout if isinstance(exc.stdout, str) else ""
            stderr: str = exc.stderr if isinstance(exc.stderr, str) else ""
            output = "".join((str(stdout), str(stderr), "\n[timeout after 900s]\n"))
            rc = 124
        except OSError as exc:
            raise EnvironmentProblem(f"cannot run {rel}: {exc}") from exc
        elapsed_ms = int((time.monotonic() - t0) * 1000)
        _write_log(test_log, f"$ {ctx.python} {rel}\n{output}\nexit={rc}\n", append=False)
        status = "PASS" if rc == 0 else "FAIL"
        if rc != 0:
            failures.append(rel)
        lines.append(f"{status} {rel} {elapsed_ms}ms exit={rc} log={test_log.relative_to(ctx.repo).as_posix()}\n")
    wall = time.monotonic() - started
    lines.append(
        f"peanuts tests loop: {len(tests) - len(failures)} passed, {len(failures)} failed "
        f"in {wall:.1f}s; failing: {', '.join(failures) or '(none)'}\n"
    )
    _write_log(log_path, "".join(lines), append=False)
    if failures:
        return StepOutcome(
            failures=failures,
            log=log_path,
            exit_code=1,
            note=f"{len(tests) - len(failures)}/{len(tests)} files passed",
        )
    return StepOutcome(exit_code=0, log=log_path, note=f"{len(tests)} files passed")

def _importer_step(step: Step, log_path: Path, ctx: RunContext) -> StepOutcome:
    build_dir = ctx.build_dir / "runner-temp" / "nximport"
    jobs = str(max(1, min(4, os.cpu_count() or 4)))
    commands = [
        (
            "cmake-configure",
            [
                "cmake",
                "-S",
                "engine/peanuts/import",
                "-B",
                str(build_dir),
                "-DCMAKE_BUILD_TYPE=Release",
            ],
        ),
        (
            "cmake-build",
            ["cmake", "--build", str(build_dir), "-j", jobs],
        ),
        (
            "ctest",
            ["ctest", "--test-dir", str(build_dir), "--output-on-failure"],
        ),
    ]
    failures: list[str] = []
    ctest_output = ""
    for label, cmd in commands:
        _write_log(log_path, f"\n=== {label} ===\n")
        proc = _run_logged(cmd, log_path, env=ctx.env, cwd=ctx.repo, timeout=1200)
        if proc.returncode != 0:
            if label == "ctest":
                ctest_output = (proc.stdout or "") + (proc.stderr or "")
                parsed = parse_ctest_failures(ctest_output)
                failures.extend(parsed or [label])
            else:
                failures.append(label)
            break
    if failures:
        return StepOutcome(failures=failures, log=log_path, exit_code=1)
    return StepOutcome(exit_code=0, log=log_path, note="importer configure, build and ctest passed")

def _profiles_step(step: Step, log_path: Path, ctx: RunContext) -> StepOutcome:
    commands = [
        ("check-profiles.sh", True, ["sh", "scripts/check-profiles.sh"]),
        ("check-runtime-profile.sh", True, ["sh", "scripts/check-runtime-profile.sh"]),
        ("check-runtime-version.sh", True, ["sh", "scripts/check-runtime-version.sh"]),
        ("game_levels.py", False, [PYTHON, "scripts/game_levels.py"]),
        ("check_game_ids.py", False, [PYTHON, "scripts/check_game_ids.py", "--warn"]),
    ]
    failures: list[str] = []
    notes: list[str] = []
    for label, blocking, cmd in commands:
        _write_log(log_path, f"\n=== {label} ===\n")
        proc = _run_logged(cmd, log_path, env=ctx.env, cwd=ctx.repo, timeout=600)
        if proc.returncode != 0:
            if blocking:
                failures.append(label)
            else:
                notes.append(f"non-blocking {label} exited {proc.returncode}")
    if failures:
        return StepOutcome(
            failures=failures,
            log=log_path,
            exit_code=1,
            note="; ".join(notes),
        )
    return StepOutcome(
        exit_code=0,
        log=log_path,
        note="; ".join(notes) if notes else "profiles, runtime profile and runtime version checks passed",
    )

# The host pairs crates/desktop-host/build.rs compiles the native-replay C replay on
# (CARGO_CFG_TARGET_OS / CARGO_CFG_TARGET_ARCH there; keep both lists in step). On any
# other pair `cargo build --features native-replay` builds no C replay.
DESKTOP_NATIVE_REPLAY_HOSTS = (
    ("linux", "x86_64"),
    ("linux", "aarch64"),
    ("macos", "aarch64"),
)
DESKTOP_NATIVE_REPLAY_SKIP_REASON = (
    "skipped: native-replay builds only on x86_64/aarch64 Linux or arm64 macOS"
)

DESKTOP_VULKAN_HEADERS = (
    "third_party/vulkan-headers/include/vulkan/vulkan_core.h",
    "third_party/vulkan-headers/include/vulkan/vk_platform.h",
    "third_party/vulkan-headers/include/vulkan/vulkan_vi.h",
)

def _desktop_native_replay_host() -> tuple[str, str]:
    """This host's OS and CPU in build.rs's CARGO_CFG_TARGET_* spelling."""
    if sys.platform.startswith("linux"):
        target_os = "linux"
    elif sys.platform == "darwin":
        target_os = "macos"
    else:
        target_os = sys.platform
    machine = platform.machine().lower()
    target_arch = {"amd64": "x86_64", "arm64": "aarch64"}.get(machine, machine)
    return target_os, target_arch

def _desktop_build_step(step: Step, log_path: Path, ctx: RunContext) -> StepOutcome:
    missing_headers = [
        name for name in DESKTOP_VULKAN_HEADERS if not (ctx.repo / name).is_file()
    ]
    if missing_headers:
        reason = "missing vendored Vulkan headers: " + ", ".join(missing_headers)
        _write_log(log_path, f"FAIL: {step.name}: {reason}\n", append=False)
        return StepOutcome(failures=[step.name], log=log_path, exit_code=1)
    if _desktop_native_replay_host() not in DESKTOP_NATIVE_REPLAY_HOSTS:
        _write_log(
            log_path,
            f"SKIP: {step.name}: {DESKTOP_NATIVE_REPLAY_SKIP_REASON}\n",
            append=False,
        )
        return StepOutcome(
            exit_code=0, log=log_path, note=DESKTOP_NATIVE_REPLAY_SKIP_REASON
        )
    if not any(
        _find_executable(name, ctx.env) for name in ("cc", "clang", "gcc")
    ):
        reason = "skipped: no C compiler (cc, clang or gcc on PATH or CC set)"
        _write_log(log_path, f"SKIP: {step.name}: {reason}\n", append=False)
        return StepOutcome(exit_code=0, log=log_path, note=reason)
    cmd = [
        "cargo",
        "build",
        "--locked",
        "--manifest-path",
        "crates/Cargo.toml",
        "-p",
        "desktop-host",
        "--features",
        "native-replay",
    ]
    proc = _run_logged(cmd, log_path, env=ctx.env, cwd=ctx.repo, timeout=1800)
    if proc.returncode == 0:
        return StepOutcome(
            exit_code=0,
            log=log_path,
            note="desktop-host built with native-replay",
        )
    return StepOutcome(
        failures=[step.name],
        log=log_path,
        exit_code=proc.returncode,
    )

def execute_step(step: Step, log_path: Path, ctx: RunContext) -> StepOutcome:
    _write_log(
        log_path,
        f"# testlab step {step.name} (level {ctx.level}) {datetime.now(timezone.utc).isoformat()}\n",
        append=False,
    )
    if step.kind == "testlab_tests":
        return _testlab_tests_step(step, log_path, ctx)
    if step.kind == "command":
        return _simple_command_step(step, log_path, ctx)
    if step.kind == "crlf":
        return _crlf_step(step, log_path, ctx)
    if step.kind == "rust_core_gate":
        return _rust_core_gate_step(step, log_path, ctx)
    if step.kind == "inputs":
        return _inputs_step(step, log_path, ctx)
    if step.kind == "rust_tests":
        return _rust_tests_step(step, log_path, ctx)
    if step.kind == "clippy":
        return _clippy_step(step, log_path, ctx)
    if step.kind == "peanuts_tests":
        return _peanuts_tests_step(step, log_path, ctx)
    if step.kind == "importer":
        return _importer_step(step, log_path, ctx)
    if step.kind == "profiles":
        return _profiles_step(step, log_path, ctx)
    if step.kind == "desktop_build":
        return _desktop_build_step(step, log_path, ctx)
    raise InputError(f"unknown step kind {step.kind!r} for {step.name!r}")

STEPS: tuple[Step, ...] = (
    Step("testlab_tests", (0, 1), "testlab_tests", description="testlab unit tests"),
    Step(
        "no_new_c_subsystems",
        (0, 1),
        "command",
        (PYTHON, "scripts/check_no_new_c_subsystems.py"),
        "no-new-C guardrail",
    ),
    Step(
        "copyright_headers",
        (0, 1),
        "command",
        (PYTHON, "scripts/check_copyright_headers.py"),
        "maintainer-only copyright headers guard",
    ),
    Step(
        "game_ids",
        (0, 1),
        "command",
        (PYTHON, "scripts/check_game_ids.py", "--new"),
        "shared-code game ID guard",
    ),
    Step(
        "core_purity",
        (0, 1),
        "command",
        (PYTHON, "scripts/check_core_purity.py", "--check-tree"),
        "core purity guard",
    ),
    Step(
        "hotpath_env",
        (0, 1),
        "command",
        (PYTHON, "scripts/check_no_hotpath_env.py"),
        "hot-path getenv/VKA_ENV guard",
    ),
    Step(
        "internal_reflection",
        (0, 1),
        "command",
        (PYTHON, "scripts/check_no_internal_reflection.py"),
        "no internal reflection guard",
    ),
    Step("crlf_guard", (0, 1), "crlf", description="LF-only rust core guard"),
    Step("conformance_inputs", (0, 1), "inputs", description="scenarios.toml + known/*.tsv validation"),
    Step(
        "rust_core_gate",
        (0, 1),
        "rust_core_gate",
        (PYTHON, RUST_CORE_GATE),
        "rust core gate when present",
    ),
    Step(
        "rust_fmt",
        (1,),
        "command",
        ("cargo", "fmt", "--manifest-path", "crates/Cargo.toml", "-p", "spv-passes", "--", "--check"),
        "rustfmt check",
    ),
    Step(
        "desktop_build",
        (1,),
        "desktop_build",
        description="cargo build desktop-host --features native-replay",
    ),
    Step(
        "rust_tests",
        (1,),
        "rust_tests",
        description="cargo test --workspace --locked",
        flaky=tuple(sorted(FLAKY_TESTS)),
    ),
    Step("rust_clippy", (1,), "clippy", description="cargo clippy -D warnings"),
    Step("peanuts_tests", (1,), "peanuts_tests", description="tests/test_*.py loop"),
    Step("peanuts_importer", (1,), "importer", description="importer CMake build + ctest"),
    Step("peanuts_profiles", (1,), "profiles", description="profile/runtime checks"),
)

def _format_ids(ids: list[str], limit: int = 4) -> str:
    shown = ", ".join(ids[:limit])
    if len(ids) > limit:
        shown += f", +{len(ids) - limit} more"
    return shown

def judge_host_step(
    step: Step,
    outcome: StepOutcome,
    known_for_step: dict[str, HostKnownEntry],
    log_display: str = "",
) -> HostVerdict:
    failures: list[str] = []
    for item in outcome.failures:
        if item not in failures:
            failures.append(item)
    if outcome.exit_code != 0 and not failures:
        failures = [step.name]
    flaky = list(dict.fromkeys(outcome.flaky))
    flaky_failed = list(dict.fromkeys(outcome.flaky_failed))
    known_ids = [item for item in failures if item in known_for_step]
    new_ids = [item for item in failures if item not in known_for_step]
    fixed = sorted(test_id for test_id in known_for_step if test_id not in set(failures))
    log_suffix = f"; log: {log_display}" if log_display else ""
    fixed_suffix = f"; fixed: {_format_ids(fixed)}" if fixed else ""
    flaky_parts: list[str] = []
    if flaky:
        flaky_parts.append(f"FLAKY {', '.join(flaky)} (failed then passed on retry)")
    if flaky_failed:
        flaky_parts.append(
            f"FLAKY {', '.join(flaky_failed)} (failed twice: retry also failed)"
        )
    flaky_suffix = "; " + "; ".join(flaky_parts) if flaky_parts else ""
    if new_ids:
        verdict = "NEW-FAIL"
        reason = f"new failure(s): {_format_ids(new_ids)}"
        if known_ids:
            reason += f" ({len(known_ids)} known also failing)"
        reason += fixed_suffix + flaky_suffix + log_suffix
    elif known_ids:
        verdict = "KNOWN"
        reason = f"{len(known_ids)} known failure(s): {_format_ids(known_ids)}"
        reason += fixed_suffix + flaky_suffix + log_suffix
    elif fixed:
        verdict = "FIXED"
        reason = f"known failure(s) now pass: {_format_ids(fixed)}"
        reason += flaky_suffix + log_suffix
    else:
        verdict = "PASS"
        reason = outcome.note or "ok"
        reason += flaky_suffix
    return HostVerdict(
        verdict=verdict,
        name=step.name,
        reason=reason,
        log=outcome.log,
        fixed=tuple(fixed),
        flaky=tuple(flaky),
        flaky_failed=tuple(flaky_failed),
    )

def host_exit_code(verdicts: list[HostVerdict]) -> int:
    return 1 if any(row.verdict == "NEW-FAIL" for row in verdicts) else 0

def format_host_run(
    verdicts: list[HostVerdict],
    logs: list[Path],
    *,
    root: Path = REPO,
    report_path: Path | None = None,
) -> str:
    host = {
        "rows": [(row.verdict, row.name, row.reason) for row in verdicts],
        "flaky": sum(len(row.flaky) + len(row.flaky_failed) for row in verdicts),
    }
    try:
        rendered = _judge_json(["host-run"], payload={"host": host})
    except (InputError, OSError) as exc:
        # A broken toolchain may also prevent building the formatter.
        if not host_exit_code(verdicts):
            raise
        rendered = {"lines": ["  ".join(row) for row in host["rows"]], "counts": f"judge unavailable: {exc}"}
    return host_output(rendered, logs, root, report_path)


def host_output(rendered: dict, logs: list[Path], root: Path, report_path: Path | None) -> str:
    lines = list(rendered["lines"])
    if logs:
        lines.append("logs: " + " ".join(_display_path(path, root) for path in logs))
    if report_path is not None:
        lines.append("report: " + _display_path(report_path, root))
    lines.append(rendered["counts"])
    return "\n".join(lines) + "\n"


def preflight_level(
    level: int,
    repo: Path = REPO,
    env: dict[str, str] | None = None,
    run=None,
) -> RunContext:
    env = dict(os.environ if env is None else env)
    run = run or _run_capture
    if sys.version_info < MIN_PYTHON:
        raise EnvironmentProblem(
            f"Python {MIN_PYTHON[0]}.{MIN_PYTHON[1]}+ is required; run `testlab.py doctor`"
        )
    ctx = RunContext(
        level=level,
        repo=repo,
        build_dir=repo / "build" / "testlab",
        log_dir=repo / "build" / "testlab" / "logs",
        env=env,
        lz4_python=None,
    )
    if level >= 1:
        tools = {name: _find_executable(name, env) for name in ("cargo", "rustc", "cmake")}
        missing = [name for name, path in tools.items() if not path]
        if missing:
            raise EnvironmentProblem(
                f"level {level} needs {', '.join(missing)} on PATH; run `testlab.py doctor`"
            )
        missing_components = rust_missing_components(tools["cargo"] or "cargo", env, run)
        if missing_components:
            names = _rust_component_names(missing_components)
            raise EnvironmentProblem(
                f"level {level} needs Rust component(s): {names}; "
                "run: rustup component add clippy rustfmt"
            )
        lz4_python = find_lz4_python(repo, env, has_packages=lambda py: python_has_packages(py, run))
        if not lz4_python:
            raise EnvironmentProblem(
                "level 1 needs a Python with the capstone and lz4 modules for the Rust golden "
                "parity tests; set TESTLAB_PYTHON=/path/to/python3 to an interpreter that has "
                "both, or create .venv with `python3 -m venv .venv && .venv/bin/pip install "
                "capstone lz4`; run `testlab.py doctor`"
            )
        ctx.lz4_python = lz4_python
        ctx.python = lz4_python
        venv_bin = str(Path(lz4_python).parent)
        env["PATH"] = venv_bin + os.pathsep + env.get("PATH", "")
        env["PYTHON"] = lz4_python
    return ctx

def run_level(
    level: int,
    *,
    repo: Path | None = None,
    env: dict[str, str] | None = None,
    run=None,
    steps: tuple[Step, ...] | None = None,
) -> tuple[list[HostVerdict], list[Path]]:
    repo = REPO if repo is None else repo
    steps = STEPS if steps is None else steps
    ctx = preflight_level(level, repo=repo, env=env, run=run)
    ctx.log_dir.mkdir(parents=True, exist_ok=True)
    known_all = load_host_known_with_local(repo)
    verdicts: list[HostVerdict] = []
    logs: list[Path] = []
    for step in steps:
        if level not in step.levels:
            continue
        log_path = ctx.log_dir / f"level{level}-{step.name}.log"
        outcome = execute_step(step, log_path, ctx)
        known_for_step = {
            test_id: entry
            for (step_name, test_id), entry in known_all.items()
            if step_name == step.name
        }
        verdict = judge_host_step(
            step,
            outcome,
            known_for_step,
            _display_path(outcome.log or log_path, repo),
        )
        verdicts.append(verdict)
        logs.append(log_path)
    return verdicts, logs

def cmd_run_level(args: argparse.Namespace) -> int:
    verdicts, logs = run_level(args.level)
    sys.stdout.write(format_host_run(verdicts, logs))
    return host_exit_code(verdicts)
