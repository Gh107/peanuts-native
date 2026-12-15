from __future__ import annotations

import argparse
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
from collections import Counter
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
    ACTIONABLE,
    DEFAULT_BASELINES_DIR,
    DEFAULT_KNOWN_DIR,
    DEFAULT_SCENARIOS,
    DEVICE_STAGE,
    INJECTIONS,
    LOG_DIR,
    REPO,
    REPORT_DIR,
    VERDICTS,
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


def _injected_tag(name: str) -> str:
    return f" [injected={name}]" if name else ""

def _injected_tags(
    rows: list[dict[str, Any]] | tuple[dict[str, Any], ...],
) -> str:
    names: list[str] = []
    for row in rows:
        name = row.get("injected") or ""
        if name and name not in names:
            names.append(name)
    return "".join(_injected_tag(name) for name in names)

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
    if requested:
        return requested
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
    filter_arg = f"--filter {shlex.quote(filter_text)} " if filter_text else "--filter '' "
    return (
        f"cd {DEVICE_STAGE} && rm -f report.json && {' '.join(assignments)} "
        f"./nxconformance {filter_arg}--out {DEVICE_STAGE}/report.json; "
        "rc=$?; echo __TESTLAB_RC__=$rc"
    )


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
                "-C link-arg=-Wl,-z,common-page-size=16384"
            ),
        }
    )
    _write_log(log_path, "\n=== cargo rust static libs (aarch64-linux-android) ===\n")
    proc = _run_logged(
        [
            cargo,
            "build",
            "--manifest-path",
            "crates/Cargo.toml",
            "--release",
            "--target",
            "aarch64-linux-android",
            "-p",
            "rt-config",
            "-p",
            "rt-gpu-hal",
            "-p",
            "rt-framegen",
            "-p",
            "rt-companion",
            "--locked",
        ],
        log_path,
        env=cargo_env,
        cwd=repo,
        timeout=1800,
    )
    if proc.returncode != 0:
        return False, None, None, "rust static libs build failed"
    release = repo / "crates" / "target" / "aarch64-linux-android" / "release"
    libs = {
        "rt_config": release / "librt_config.a",
        "rt_gpu_hal": release / "librt_gpu_hal.a",
        "rt_framegen": release / "librt_framegen.a",
        "rt_companion": release / "librt_companion.a",
    }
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
        f"-DPN_RT_CONFIG_LIB={libs['rt_config'].as_posix()}",
        f"-DPN_RT_GPU_HAL_LIB={libs['rt_gpu_hal'].as_posix()}",
        f"-DPN_RT_FRAMEGEN_LIB={libs['rt_framegen'].as_posix()}",
        f"-DPN_RT_COMPANION_LIB={libs['rt_companion'].as_posix()}",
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

def _device_counts_line(verdicts: list[dict[str, Any]], injected: str = "") -> str:
    counts = Counter(str(row.get("verdict", "")) for row in verdicts)
    tags = _injected_tags(verdicts) or _injected_tag(injected)
    return "counts: " + " ".join(
        f"{name}={counts.get(name, 0)}" for name in VERDICTS
    ) + tags


def _crash_verdict(index: int, repeat: int, remote_rc: int) -> list[dict[str, Any]]:
    if 128 < remote_rc < 160:
        detail = f"signal {remote_rc - 128}"
    else:
        detail = "no signal"
    return [
        {
            "verdict": "NEW-FAIL",
            "id": "nxconformance",
            "path": "device",
            "simulated": False,
            "reason": (
                f"run {index}/{repeat}: nxconformance crashed with exit status "
                f"{remote_rc} ({detail}) and wrote no report"
            ),
            "injected": "",
        }
    ]


def format_device_run(
    verdicts: list[dict[str, Any]],
    sources: dict[str, str],
    logs: list[Path],
    report_path: Path | None,
    baseline_note: str,
    *,
    root: Path = REPO,
    state_warn: str = "",
    spread_lines: list[str] | tuple[str, ...] = (),
    warnings: list[str] | tuple[str, ...] = (),
    injected: str = "",
) -> str:
    lines: list[str] = []
    run_tag = _injected_tag(injected)
    if state_warn:
        lines.append(state_warn + run_tag)
    lines.extend(warning + run_tag for warning in warnings)
    for row in verdicts:
        verdict = str(row.get("verdict", ""))
        sid = str(row.get("id", ""))
        row_path = str(row.get("path", "?"))
        sim = " [sim]" if row.get("simulated") else ""
        inject = _injected_tag(str(row.get("injected") or injected))
        reason = str(row.get("reason", ""))
        if verdict in ACTIONABLE or verdict in ("KNOWN", "REGRESSION?"):
            source = sources.get(sid, "tests/conformance/scenarios.toml")
            reason = f"{reason}; source: {source}"
        lines.append(f"{verdict}  {sid}  {row_path}{sim}{inject}  {reason}")
    lines.extend(spread_lines)
    if logs:
        lines.append("logs: " + " ".join(_display_path(path, root) for path in logs))
    if report_path is not None:
        lines.append("report: " + _display_path(report_path, root))
    if baseline_note:
        lines.append("baseline: " + baseline_note)
    lines.append(_device_counts_line(verdicts, injected))
    return "\n".join(lines) + "\n"

def cmd_run_device(args: argparse.Namespace) -> int:
    raw_repeat = getattr(args, "repeat", None)
    repeat = 3 if raw_repeat is None else int(raw_repeat)
    if repeat < 1:
        raise InputError("--repeat must be at least 1")
    match_baseline_state = bool(getattr(args, "match_baseline_state", False))
    inject = normalize_injection(getattr(args, "inject", ""))
    if inject and args.save_baseline:
        raise InputError("--save-baseline cannot be used with --inject")
    if args.filter and args.save_baseline:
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
        f"# device {serial} sim_mali={args.sim_mali} filter={args.filter!r} "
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
        command = device_run_shell_command(
            args.filter,
            sim_mali=args.sim_mali,
            app_version=_app_version(REPO),
            commit=short_commit(REPO),
        )

        report_infos: list[dict[str, Any]] = []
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
                            {"nxconformance": "app/host/nxconformance.c"},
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
            report_infos.append(info)
            raw_reports.append(tmp_report)

        end_state = capture_device_state(adb, serial, env, run=run_logged_cmd)

        report_keys = {str(info["device_key"]) for info in report_infos}
        if len(report_keys) != 1:
            raise InputError(
                f"runs disagreed on device_key: {', '.join(sorted(report_keys))}"
            )
        key = report_keys.pop()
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

        _key, baseline_path = device_baseline(report_infos[0], DEFAULT_BASELINES_DIR)
        if baseline_path is not None:
            baseline_info = report_info(baseline_path)
            baseline_injected = str(baseline_info.get("injected") or "")
            if baseline_injected:
                raise InputError(
                    f"baseline {baseline_path} is an injected report "
                    f"(injected={baseline_injected}); injected reports cannot be used as baselines"
                )
            baseline_key = str(baseline_info["device_key"])
            if baseline_key != key:
                raise InputError(
                    f"baseline device_key mismatch: report is {key!r}, "
                    f"baseline {baseline_path} is {baseline_key!r}; "
                    "a simulated report never compares against a real one"
                )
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
        verdicts = judged.get("verdicts") or []
        warnings = judged.get("warnings") or []
        state_warn = str(judged.get("state_warn") or "")
        spread_lines = judged.get("spread_lines") or []
        sources = judged.get("sources") or {}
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
                verdicts,
                sources,
                [build_log, run_log],
                report_path,
                baseline_note,
                state_warn=state_warn,
                spread_lines=spread_lines,
                warnings=warnings,
                injected=inject,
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
