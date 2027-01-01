from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
from pathlib import Path
from typing import Any

from .baselines import (
    baseline_path_for,
    device_baseline,
    device_report_name,
    find_preflight_baseline,
    short_commit,
    timestamp_now,
)
from .doctor import _ndk_host_tag, find_android_sdk, parse_adb_devices
from .errors import EnvironmentProblem, InputError
from .judge_client import _judge_error, _judge_json, _judge_proc, report_info
from .paths import (
    DEFAULT_BASELINES_DIR,
    DEFAULT_KNOWN_DIR,
    DEFAULT_SCENARIOS,
    DEVICE_STAGE,
    INJECTIONS,
    LOG_DIR,
    REPO,
    REPORT_DIR,
)
from .state import (
    capture_device_state,
    format_device_state,
    set_device_performance_mode,
    write_state_sidecar,
)
from .util import (
    _display_path,
    _find_executable,
    _fmt_state_value,
    _run_capture,
    _run_logged,
    _write_log,
)


def select_single_device(devices: list[dict[str, str]]) -> str:
    usable = [d for d in devices if d.get("state") == "device"]
    if len(usable) == 1:
        return usable[0]["serial"]
    if not usable:
        raise EnvironmentProblem("no adb device in state 'device' (check `adb devices`)")
    serials = ", ".join(d["serial"] for d in usable)
    raise InputError(f"multiple adb devices connected ({serials}); pass --device <serial>")

def _adb_path(env: dict[str, str]) -> str:
    adb = _find_executable("adb", env)
    if not adb:
        raise EnvironmentProblem("adb not found on PATH; run `testlab.py doctor`")
    return adb

def resolve_device_serial(
    requested: str | None,
    env: dict[str, str] | None = None,
    run=None,
) -> str:
    env = dict(os.environ if env is None else env)
    run = run or _run_capture
    adb = _adb_path(env)
    selected = requested or env.get("ANDROID_SERIAL")
    if selected:
        return selected
    try:
        proc = run([adb, "devices", "-l"], env=env, timeout=20)
    except subprocess.TimeoutExpired as exc:
        raise EnvironmentProblem(
            "adb devices timed out after 20s; check adb and the device connection"
        ) from exc
    except OSError as exc:
        raise EnvironmentProblem(f"cannot run adb: {exc}") from exc
    if proc.returncode != 0:
        raise EnvironmentProblem(
            f"adb devices failed: {(proc.stderr or proc.stdout or '').strip()}"
        )
    return select_single_device(parse_adb_devices(proc.stdout or ""))

def device_run_shell_command(
    filter_text: str = "",
    *,
    sim_mali: bool = False,
    app_version: str = "",
    commit: str = "",
    extra_env: dict[str, str] | None = None,
) -> str:
    assignments: list[str] = ["LD_LIBRARY_PATH=."]
    if app_version:
        assignments.append(f"NX_APP_VERSION={shlex.quote(app_version)}")
    if commit:
        assignments.append(f"NX_COMMIT={shlex.quote(commit)}")
    if sim_mali:
        assignments.extend(
            [
                "DM_VK_FORCE_SHADOW=1",
                "DM_VK_FORCE_BCN_FALLBACK=1",
                "DM_VK_FORCE_NO_NULL_DESC=1",
            ]
        )
    for key, value in sorted((extra_env or {}).items()):
        if not re.fullmatch(r"DM_[A-Z0-9_]+", key):
            raise InputError(f"invalid scenario env key {key!r}")
        if not re.fullmatch(r"[\x21-\x7e]{1,128}", value):
            raise InputError(f"invalid scenario env value for {key}")
        assignments.append(f"{key}={shlex.quote(value)}")
    filter_arg = f"--filter {shlex.quote(filter_text)} " if filter_text else "--filter '' "
    return (
        f"cd {DEVICE_STAGE} && rm -f report.json && {' '.join(assignments)} "
        f"./nxconformance {filter_arg}--out {DEVICE_STAGE}/report.json; "
        "rc=$?; echo __TESTLAB_RC__=$rc"
    )


def scenario_envs() -> tuple[list[str], dict[str, dict[str, str]]]:
    """Scenario ids in registry order and the per-scenario DM_* environment from scenarios.toml."""
    data = _judge_json(["scenario-list", "--scenarios", str(DEFAULT_SCENARIOS)])
    if not isinstance(data, dict):
        raise InputError("conformance-judge scenario-list did not return an object")
    ids = data.get("ids")
    if not isinstance(ids, list):
        raise InputError("conformance-judge scenario-list did not return ids")
    raw_env = data.get("env") or {}
    if not isinstance(raw_env, dict):
        raise InputError("conformance-judge scenario-list env is not an object")
    envs: dict[str, dict[str, str]] = {}
    for sid, mapping in raw_env.items():
        if not isinstance(mapping, dict):
            raise InputError(f"scenario {sid!r} env is not an object")
        clean: dict[str, str] = {}
        for key, value in mapping.items():
            if not isinstance(key, str) or not isinstance(value, str):
                raise InputError(f"scenario {sid!r} env entries must be strings")
            if not re.fullmatch(r"DM_[A-Z0-9_]+", key) or not re.fullmatch(
                r"[\x21-\x7e]{1,128}", value
            ):
                raise InputError(f"scenario {sid!r} env {key!r} is not a valid DM_* assignment")
            clean[key] = value
        envs[str(sid)] = clean
    return [str(sid) for sid in ids], envs


def env_scenarios_for_filter(filter_text: str = "") -> list[tuple[str, dict[str, str]]]:
    ids, envs = scenario_envs()
    return [
        (sid, envs[sid])
        for sid in ids
        if sid in envs and (not filter_text or sid == filter_text or sid.startswith(filter_text))
    ]


def merge_scenario_env_report(
    base: dict[str, Any], scenario_id: str, env_report: dict[str, Any], env: dict[str, str]
) -> bool:
    """Put the env scenario's row from its own process into the suite report, with its env shown."""
    rows = base.get("results")
    env_rows = env_report.get("results")
    if not isinstance(rows, list) or not isinstance(env_rows, list):
        return False
    row = next(
        (item for item in env_rows if isinstance(item, dict) and item.get("id") == scenario_id),
        None,
    )
    if row is None:
        return False
    replacement = dict(row)
    replacement["env"] = dict(env)
    for index, item in enumerate(rows):
        if isinstance(item, dict) and item.get("id") == scenario_id:
            rows[index] = replacement
            break
    else:
        rows.append(replacement)
    summary = base.setdefault("summary", {})
    summary["passed"] = sum(
        1 for item in rows if item.get("status") in ("PASS", "PASS-FALLBACK")
    )
    summary["passed_fallback"] = sum(
        1 for item in rows if item.get("status") == "PASS-FALLBACK"
    )
    summary["failed"] = sum(
        1 for item in rows if item.get("status") not in ("PASS", "PASS-FALLBACK", "SKIP")
    )
    summary["skipped"] = sum(1 for item in rows if item.get("status") == "SKIP")
    base_sec = summary.get("duration_sec")
    env_sec = (env_report.get("summary") or {}).get("duration_sec")
    if isinstance(base_sec, (int, float)) and isinstance(env_sec, (int, float)):
        summary["duration_sec"] = round(float(base_sec) + float(env_sec), 3)
    return True


def normalize_injection(value: str | None) -> str:
    """Return a validated injection name, or "" when no injection was requested."""
    name = (value or "").strip().lower()
    if not name:
        return ""
    if name not in INJECTIONS:
        raise InputError(
            f"unknown injection {name!r}; expected one of: {', '.join(INJECTIONS)}"
        )
    return name


def injection_define(name: str) -> str:
    return f"TESTLAB_INJECT_{name.upper()}=1"


def injection_build_dir(repo: Path, name: str) -> Path:
    if name:
        return repo / "build" / "testlab" / f"android-inject-{name}"
    return repo / "build" / "testlab" / "android"


def _app_version(repo: Path = REPO) -> str:
    version_file = repo / "VERSION"
    try:
        return version_file.read_text(encoding="utf-8").strip()
    except OSError:
        return ""

def _ndk_tool(llvm_bin: Path, name: str, win_ext: str) -> Path:
    if os.name == "nt":
        candidate = llvm_bin / f"{name}{win_ext}"
        if candidate.is_file():
            return candidate
    return llvm_bin / name


def build_device_cli(
    repo: Path,
    log_path: Path,
    env: dict[str, str],
    *,
    build_dir: Path | None = None,
    inject: str = "",
) -> tuple[bool, Path | None, Path | None, str]:
    inject = normalize_injection(inject)
    sdk, ndk = find_android_sdk(env)
    if sdk is None or ndk is None:
        raise EnvironmentProblem("Android SDK/NDK not found; run `testlab.py doctor`")
    cargo = _find_executable("cargo", env)
    cmake = _find_executable("cmake", env)
    if not cargo or not cmake:
        raise EnvironmentProblem("cargo and cmake are required; run `testlab.py doctor`")
    llvm_bin = ndk / "toolchains" / "llvm" / "prebuilt" / _ndk_host_tag() / "bin"
    cc = _ndk_tool(llvm_bin, "aarch64-linux-android33-clang", ".cmd")
    ar = _ndk_tool(llvm_bin, "llvm-ar", ".exe")
    if not cc.is_file() or not ar.is_file():
        raise EnvironmentProblem(f"NDK LLVM tools missing under {llvm_bin}")

    cargo_env = dict(env)
    cargo_env.update(
        {
            "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER": str(cc),
            "CARGO_TARGET_AARCH64_LINUX_ANDROID_AR": str(ar),
            "CC_aarch64_linux_android": str(cc),
            "AR_aarch64_linux_android": str(ar),
            "CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS": (
                "-C link-arg=-Wl,-z,max-page-size=16384 "
                "-C link-arg=-Wl,-z,common-page-size=16384 "
                "-C target-feature=+outline-atomics"
            ),   # the flags app/build.gradle builds with (nxRustAndroid): other flags make cargo build the shared target folder again
        }
    )
    _write_log(log_path, "\n=== cargo rust static lib (aarch64-linux-android) ===\n")
    proc = _run_logged(
        [
            cargo,
            "build",
            "--manifest-path",
            "crates/Cargo.toml",
            "--profile",
            "release-host",
            "--target",
            "aarch64-linux-android",
            "-p",
            "rt-host",
            "--locked",
        ],
        log_path,
        env=cargo_env,
        cwd=repo,
        timeout=1800,
    )
    if proc.returncode != 0:
        return False, None, None, "rust static lib build failed"
    from .desktop import target_dir

    release = target_dir(repo, cargo_env) / "aarch64-linux-android" / "release-host"
    libs = {"rt_host": release / "librt_host.a"}   # the Rust core in one static library (app/host/CMakeLists.txt PN_RT_HOST_LIB)
    missing = [name for name, path in libs.items() if not path.is_file()]
    if missing:
        return False, None, None, f"rust static lib missing: {missing[0]}"

    build_dir = build_dir or injection_build_dir(repo, inject)
    build_dir.parent.mkdir(parents=True, exist_ok=True)
    generator = "Ninja" if _find_executable("ninja", env) else "Unix Makefiles"
    configure = [
        cmake,
        "-S",
        "app/host",
        "-B",
        str(build_dir),
        "-G",
        generator,
        f"-DCMAKE_TOOLCHAIN_FILE={(ndk / 'build' / 'cmake' / 'android.toolchain.cmake').as_posix()}",
        "-DANDROID_ABI=arm64-v8a",
        "-DANDROID_PLATFORM=33",
        "-DNX_GENERIC_HOST=ON",
        "-DNX_LSFG=ON",
        "-DANDROID_SUPPORT_FLEXIBLE_PAGE_SIZES=ON",
        f"-DPN_RT_HOST_LIB={libs['rt_host'].as_posix()}",
        f"-DTESTLAB_INJECT={inject}",
    ]
    _write_log(log_path, "\n=== cmake configure ===\n")
    proc = _run_logged(configure, log_path, env=env, cwd=repo, timeout=600)
    if proc.returncode != 0:
        return False, None, None, "cmake configure failed"
    jobs = str(max(1, min(16, os.cpu_count() or 4)))
    _write_log(log_path, "\n=== cmake build nxconformance ===\n")
    proc = _run_logged(
        [
            cmake,
            "--build",
            str(build_dir),
            "--target",
            "nxconformance",
            "--parallel",
            jobs,
        ],
        log_path,
        env=env,
        cwd=repo,
        timeout=1800,
    )
    if proc.returncode != 0:
        return False, None, None, "cmake build failed"
    nxconformance = build_dir / "nxconformance"
    libnxhost = build_dir / "libnxhost.so"
    if not nxconformance.is_file() or not libnxhost.is_file():
        return False, None, None, "build finished without nxconformance or libnxhost.so"
    return True, nxconformance, libnxhost, "built nxconformance and libnxhost.so"

def _crash_verdict(index: int, repeat: int, remote_rc: int) -> dict[str, Any]:
    detail = f"signal {remote_rc - 128}" if 128 < remote_rc < 160 else "no signal"
    reason = (f"run {index}/{repeat}: nxconformance crashed with exit status "
              f"{remote_rc} ({detail}) and wrote no report")
    return _judge_json(["device-crash", reason])


def format_device_run(
    judged: dict[str, Any],
    logs: list[Path],
    report_path: Path | None,
    baseline_note: str,
    *,
    root: Path = REPO,
) -> str:
    lines: list[str] = []
    run_tag = judged.get("run_tag", "")
    if judged.get("state_warn"):
        lines.append(judged["state_warn"] + run_tag)
    lines.extend(warning + run_tag for warning in judged.get("warnings", []))
    lines.extend(judged["lines"])
    lines.extend(judged.get("spread_lines", []))
    if logs:
        lines.append("logs: " + " ".join(_display_path(path, root) for path in logs))
    if report_path is not None:
        lines.append("report: " + _display_path(report_path, root))
    if baseline_note:
        lines.append("baseline: " + baseline_note)
    lines.append(judged["counts"])
    return "\n".join(lines) + "\n"

def cmd_run_device(args: argparse.Namespace) -> int:
    raw_repeat = getattr(args, "repeat", None)
    repeat = 3 if raw_repeat is None else int(raw_repeat)
    if repeat < 1:
        raise InputError("--repeat must be at least 1")
    filter_text = getattr(args, "filter", None) or ""
    match_baseline_state = bool(getattr(args, "match_baseline_state", False))
    inject = normalize_injection(getattr(args, "inject", ""))
    if inject and args.save_baseline:
        raise InputError("--save-baseline cannot be used with --inject")
    if filter_text and args.save_baseline:
        raise InputError("--filter and --save-baseline cannot be used together")
    env = dict(os.environ)
    adb = _adb_path(env)
    serial = resolve_device_serial(args.device, env)
    timestamp = timestamp_now()
    log_dir = LOG_DIR
    report_dir = REPORT_DIR
    log_dir.mkdir(parents=True, exist_ok=True)
    report_dir.mkdir(parents=True, exist_ok=True)
    build_log = log_dir / f"device-{timestamp}-build.log"
    run_log = log_dir / f"device-{timestamp}-run.log"
    _write_log(build_log, "# device build\n", append=False)
    _write_log(
        run_log,
        f"# device {serial} sim_mali={args.sim_mali} filter={filter_text!r} "
        f"repeat={repeat} inject={inject or 'none'}\n",
        append=False,
    )

    def run_logged_cmd(cmd, **kwargs):
        return _run_logged(cmd, run_log, **kwargs)

    changed_mode = False
    original_mode: int | None = None
    baseline_mode: int | None = None
    try:
        pre_path, _pre_report, pre_baseline_state = find_preflight_baseline(
            adb,
            serial,
            args.sim_mali,
            env,
            run_logged_cmd,
            baselines_dir=DEFAULT_BASELINES_DIR,
        )
        pre_state = capture_device_state(adb, serial, env, run=run_logged_cmd)
        state_line = "device state: " + format_device_state(pre_state)
        print(state_line)
        _write_log(
            run_log,
            f"\n=== pre-flight device state ===\n{state_line}\n"
            f"{json.dumps(pre_state, sort_keys=True)}\n",
        )
        if pre_baseline_state is not None:
            baseline_mode_raw = pre_baseline_state.get("performance_mode")
            baseline_mode = (
                int(baseline_mode_raw)
                if isinstance(baseline_mode_raw, (int, float))
                and not isinstance(baseline_mode_raw, bool)
                else None
            )
            current_mode = pre_state.get("performance_mode")
            if baseline_mode is not None and current_mode != baseline_mode:
                if match_baseline_state:
                    set_proc = set_device_performance_mode(
                        adb,
                        serial,
                        baseline_mode,
                        env,
                        run_logged_cmd,
                    )
                    if set_proc.returncode != 0:
                        raise EnvironmentProblem(
                            f"failed to set performance_mode to {baseline_mode}; "
                            f"see {_display_path(run_log)}"
                        )
                    original_mode = current_mode
                    changed_mode = True
                    pre_state["performance_mode"] = baseline_mode
                    print(
                        f"device state: performance_mode {_fmt_state_value(current_mode)} -> "
                        f"{_fmt_state_value(baseline_mode)} (matched baseline)"
                    )
                    _write_log(
                        run_log,
                        f"matched baseline performance_mode "
                        f"{_fmt_state_value(current_mode)} -> {baseline_mode}\n",
                    )
                else:
                    fix = (
                        f"adb -s {serial} shell settings put system performance_mode "
                        f"{baseline_mode}"
                    )
                    raise InputError(
                        f"device state performance_mode is {_fmt_state_value(current_mode)}, "
                        f"baseline {pre_path} is {baseline_mode}; run: {fix} "
                        "or pass --match-baseline-state"
                    )

        ok, nxconformance, libnxhost, note = build_device_cli(
            REPO, build_log, env, inject=inject
        )
        if not ok:
            from .host import HostVerdict, format_host_run

            verdict = HostVerdict(
                "NEW-FAIL",
                "device_build",
                f"{note}; log: {_display_path(build_log)}",
                log=build_log,
            )
            sys.stdout.write(format_host_run([verdict], [build_log, run_log]))
            return 1
        assert nxconformance is not None and libnxhost is not None

        for label, cmd in (
            ("mkdir", [adb, "-s", serial, "shell", "mkdir", "-p", DEVICE_STAGE]),
            (
                "push nxconformance",
                [adb, "-s", serial, "push", str(nxconformance), f"{DEVICE_STAGE}/nxconformance"],
            ),
            (
                "push libnxhost.so",
                [adb, "-s", serial, "push", str(libnxhost), f"{DEVICE_STAGE}/libnxhost.so"],
            ),
            (
                "chmod",
                [adb, "-s", serial, "shell", "chmod", "755", f"{DEVICE_STAGE}/nxconformance"],
            ),
        ):
            _write_log(run_log, f"\n=== adb {label} ===\n")
            proc = _run_logged(cmd, run_log, env=env, cwd=REPO, timeout=300)
            if proc.returncode != 0:
                raise EnvironmentProblem(
                    f"adb {label} failed; see {_display_path(run_log)}"
                )
        app_version = _app_version(REPO)
        commit = short_commit(REPO)
        command = device_run_shell_command(
            filter_text,
            sim_mali=args.sim_mali,
            app_version=app_version,
            commit=commit,
        )
        # Each env scenario's own adb shell command carries its VAR=value prefix, so the report row shows what ran.
        env_commands = [
            (
                sid,
                scenario_env,
                device_run_shell_command(
                    sid,
                    sim_mali=args.sim_mali,
                    app_version=app_version,
                    commit=commit,
                    extra_env=scenario_env,
                ),
            )
            for sid, scenario_env in env_scenarios_for_filter(filter_text)
        ]

        states: list[dict[str, Any]] = []
        raw_reports: list[Path] = []
        for index in range(1, repeat + 1):
            _write_log(run_log, f"\n=== run {index}/{repeat} ===\n")
            state = capture_device_state(adb, serial, env, run=run_logged_cmd)
            states.append(state)
            _write_log(run_log, f"device state: {json.dumps(state, sort_keys=True)}\n")
            _write_log(run_log, "\n=== adb shell nxconformance ===\n")
            proc = _run_logged(
                [adb, "-s", serial, "shell", command],
                run_log,
                env=env,
                cwd=REPO,
                timeout=600,
            )
            output = (proc.stdout or "") + (proc.stderr or "")
            match = re.search(r"__TESTLAB_RC__=(-?\d+)", output)
            remote_rc = int(match.group(1)) if match else None
            if remote_rc is None:
                raise EnvironmentProblem(
                    f"adb shell nxconformance did not report an exit status; "
                    f"see {_display_path(run_log)}"
                )
            tmp_report = report_dir / f".pull-{timestamp}-{index}.json"
            if tmp_report.exists():
                tmp_report.unlink()
            _write_log(run_log, "\n=== adb pull report.json ===\n")
            pull = _run_logged(
                [adb, "-s", serial, "pull", f"{DEVICE_STAGE}/report.json", str(tmp_report)],
                run_log,
                env=env,
                cwd=REPO,
                timeout=120,
            )
            if pull.returncode != 0 or not tmp_report.is_file():
                tmp_report.unlink(missing_ok=True)
                if remote_rc != 0:
                    sys.stdout.write(
                        format_device_run(
                            _crash_verdict(index, repeat, remote_rc),
                            [build_log, run_log],
                            None,
                            "device run failed; no report to compare",
                        )
                    )
                    return 1
                raise EnvironmentProblem(
                    f"adb pull of the conformance report failed (exit {pull.returncode}); "
                    f"see {_display_path(run_log)}"
                )
            try:
                info = report_info(tmp_report)
                if info["is_desktop"]:
                    tmp_report.unlink(missing_ok=True)
                    raise InputError(
                        "desktop/software reports are correctness-only and cannot be "
                        "used in a device run or saved as a device baseline"
                    )
                if (
                    args.sim_mali
                    and not info["simulated"]
                    and not info["force_flags"]
                ):
                    raise InputError(
                        "simulation flags did not reach the suite: --sim-mali report has no "
                        "simulated=true result"
                    )
            except InputError:
                tmp_report.unlink(missing_ok=True)
                raise
            if env_commands:
                with open(tmp_report, "r", encoding="utf-8") as fh:
                    base_data = json.load(fh)
                merged_env = False
                for env_index, (sid, scenario_env, env_command) in enumerate(env_commands):
                    assignments = " ".join(
                        f"{key}={value}" for key, value in sorted(scenario_env.items())
                    )
                    _write_log(
                        run_log,
                        f"\n=== env run {sid}: {assignments} ===\n",
                    )
                    _write_log(run_log, "\n=== adb shell nxconformance ===\n")
                    proc = _run_logged(
                        [adb, "-s", serial, "shell", env_command],
                        run_log,
                        env=env,
                        cwd=REPO,
                        timeout=600,
                    )
                    output = (proc.stdout or "") + (proc.stderr or "")
                    match = re.search(r"__TESTLAB_RC__=(-?\d+)", output)
                    env_rc = int(match.group(1)) if match else None
                    if env_rc is None:
                        raise EnvironmentProblem(
                            f"adb shell nxconformance did not report an exit status; "
                            f"see {_display_path(run_log)}"
                        )
                    env_report = report_dir / f".pull-{timestamp}-{index}-env-{env_index}.json"
                    if env_report.exists():
                        env_report.unlink()
                    _write_log(run_log, "\n=== adb pull report.json ===\n")
                    pull = _run_logged(
                        [
                            adb,
                            "-s",
                            serial,
                            "pull",
                            f"{DEVICE_STAGE}/report.json",
                            str(env_report),
                        ],
                        run_log,
                        env=env,
                        cwd=REPO,
                        timeout=120,
                    )
                    if pull.returncode != 0 or not env_report.is_file():
                        env_report.unlink(missing_ok=True)
                        if env_rc != 0:
                            sys.stdout.write(
                                format_device_run(
                                    _crash_verdict(index, repeat, env_rc),
                                    [build_log, run_log],
                                    None,
                                    "device run failed; no report to compare",
                                )
                            )
                            return 1
                        raise EnvironmentProblem(
                            f"adb pull of the conformance report failed "
                            f"(exit {pull.returncode}); see {_display_path(run_log)}"
                        )
                    try:
                        with open(env_report, "r", encoding="utf-8") as fh:
                            env_data = json.load(fh)
                    except (OSError, ValueError) as exc:
                        env_report.unlink(missing_ok=True)
                        raise InputError(
                            f"cannot read env report for {sid}: {exc}"
                        ) from exc
                    if merge_scenario_env_report(base_data, sid, env_data, scenario_env):
                        merged_env = True
                    env_report.unlink(missing_ok=True)
                if merged_env:
                    tmp_report.write_text(json.dumps(base_data), encoding="utf-8")
            raw_reports.append(tmp_report)

        end_state = capture_device_state(adb, serial, env, run=run_logged_cmd)

        # combine verifies that every repeat has the same device key.
        key = info["device_key"]
        shortsha = short_commit(REPO)
        report_path = report_dir / device_report_name(key, shortsha, timestamp)
        if repeat == 1:
            raw_reports[0].replace(report_path)
            raw_reports[0] = report_path
        else:
            proc = _judge_proc(
                [
                    "combine",
                    *[str(raw) for raw in raw_reports],
                    "--scenarios",
                    str(DEFAULT_SCENARIOS),
                    "--output",
                    str(report_path),
                ]
            )
            if proc.returncode != 0:
                raise InputError(_judge_error(proc))
        state_doc = dict(states[0])
        if repeat > 1:
            state_doc["runs"] = states
        state_doc["end_state"] = end_state
        if inject:
            state_doc["injected"] = inject
        write_state_sidecar(report_path, state_doc)

        _key, baseline_path = device_baseline(info, DEFAULT_BASELINES_DIR)
        if baseline_path is not None:
            baseline_note = f"compared against {_display_path(baseline_path)}"
        else:
            baseline_note = f"no baseline for {key}; rejudged only"
        judge_argv = [
            "judge-run",
            *[str(raw) for raw in raw_reports],
            "--combined",
            str(report_path),
            "--scenarios",
            str(DEFAULT_SCENARIOS),
            "--known-dir",
            str(DEFAULT_KNOWN_DIR),
            "--pre-state",
            json.dumps(pre_state),
        ]
        if baseline_path is not None:
            judge_argv += ["--baseline", str(baseline_path)]
        judged = _judge_json(judge_argv, forward_stderr=True)
        if not isinstance(judged, dict):
            raise InputError("conformance-judge judge-run did not return an object")
        exit_code_value = int(judged.get("exit_code", 0))
        if repeat > 1:
            for raw in raw_reports:
                raw.unlink(missing_ok=True)

        if args.save_baseline:
            if exit_code_value != 0:
                baseline_note += "; baseline not saved (run was not clean)"
                print(
                    "testlab: refusing to save baseline: run was not clean "
                    f"(exit {exit_code_value})",
                    file=sys.stderr,
                )
            else:
                saved_info = report_info(report_path)
                if saved_info["is_desktop"]:
                    raise InputError(
                        "refusing to save a desktop/software report as a device baseline; "
                        "desktop reports are correctness-only and never device baselines"
                    )
                saved_path = baseline_path_for(key, DEFAULT_BASELINES_DIR)
                saved_path.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(report_path, saved_path)
                write_state_sidecar(saved_path, state_doc)
                baseline_note += f"; saved baseline {_display_path(saved_path)}"
                for warning in judged.get("baseline_warnings") or []:
                    text = f"warning: {warning}"
                    print(f"testlab: {text}", file=sys.stderr)
                    baseline_note += f"; {text}"
        sys.stdout.write(
            format_device_run(
                judged,
                [build_log, run_log],
                report_path,
                baseline_note,
            )
        )
        return exit_code_value
    finally:
        if changed_mode:
            try:
                if original_mode is None:
                    restore = set_device_performance_mode(
                        adb, serial, None, env, run_logged_cmd, delete=True
                    )
                else:
                    restore = set_device_performance_mode(
                        adb, serial, original_mode, env, run_logged_cmd
                    )
                if restore.returncode == 0:
                    print(
                        f"device state: performance_mode restored "
                        f"{_fmt_state_value(baseline_mode)} -> "
                        f"{_fmt_state_value(original_mode)}"
                    )
                    _write_log(
                        run_log,
                        f"restored performance_mode -> {_fmt_state_value(original_mode)}\n",
                    )
                else:
                    print(
                        f"testlab: warning: failed to restore performance_mode to "
                        f"{_fmt_state_value(original_mode)}",
                        file=sys.stderr,
                    )
                    _write_log(
                        run_log,
                        f"failed to restore performance_mode to "
                        f"{_fmt_state_value(original_mode)}\n",
                    )
            except EnvironmentProblem as exc:
                print(
                    f"testlab: warning: failed to restore performance_mode: {exc}",
                    file=sys.stderr,
                )
