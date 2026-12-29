"""Tests for compile-time regression injections, --inject and the guarded engine hooks."""

from __future__ import annotations

import contextlib
import io
import json
import os
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[1]
SCRIPTS = REPO / "scripts"
CONFORMANCE = REPO / "tests" / "conformance"
BASELINES = CONFORMANCE / "baselines"
FIXTURES = REPO / "tests" / "testlab" / "fixtures"
RP6_FIXTURE = FIXTURES / "rp6-legacy-baseline-0.2.1.json"
sys.path.insert(0, str(SCRIPTS))
import testlab  # noqa: E402
sys.path.insert(0, str(Path(__file__).resolve().parent))
from lab_helpers import (  # noqa: E402
    FAKE_ADB,
    FAKE_PATH,
    completed,
    shell_runs_per_repeat,
)


def rp6() -> dict:
    return json.loads(RP6_FIXTURE.read_text(encoding="utf-8"))


def row(report: dict, sid: str) -> dict:
    return next(r for r in report["results"] if r["id"] == sid)


BATTERY_TEXT = (
    "Current Battery Service state:\n"
    "  AC powered: false\n"
    "  USB powered: true\n"
    "  Wireless powered: false\n"
    "  status: 3\n"
    "  level: 80\n"
    "  scale: 100\n"
    "  temperature: 250\n"
)


class InjectionValidationTests(unittest.TestCase):
    def test_normalize_and_names(self):
        self.assertEqual(testlab.INJECTIONS, ("leak", "slow", "bcn", "clear", "devlost"))
        self.assertEqual(testlab.normalize_injection(""), "")
        self.assertEqual(testlab.normalize_injection(None), "")
        self.assertEqual(testlab.normalize_injection("LEAK"), "leak")
        self.assertEqual(testlab.normalize_injection(" slow "), "slow")
        self.assertEqual(testlab.injection_define("bcn"), "TESTLAB_INJECT_BCN=1")
        self.assertEqual(
            testlab.injection_build_dir(Path("/repo"), "leak"),
            Path("/repo/build/testlab/android-inject-leak"),
        )
        self.assertEqual(
            testlab.injection_build_dir(Path("/repo"), ""),
            Path("/repo/build/testlab/android"),
        )
        with self.assertRaises(testlab.InputError):
            testlab.normalize_injection("bogus")

    def _stderr_for(self, argv):
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            rc = testlab.main(argv)
        return rc, stderr.getvalue()

    def test_save_baseline_with_inject_exits_2_before_adb(self):
        rc, err = self._stderr_for(
            ["run", "--device", "SER1", "--inject", "leak", "--save-baseline"]
        )
        self.assertEqual(rc, 2)
        self.assertIn("--save-baseline cannot be used with --inject", err)

    def test_unknown_inject_exits_2_before_adb(self):
        rc, err = self._stderr_for(["run", "--device", "SER1", "--inject", "nope"])
        self.assertEqual(rc, 2)
        self.assertIn("unknown injection", err)
        self.assertIn("leak", err)

    def test_inject_requires_device(self):
        rc, err = self._stderr_for(["run", "--level", "0", "--inject", "leak"])
        self.assertEqual(rc, 2)
        self.assertIn("--inject requires --device", err)

    def test_parser_accepts_inject(self):
        args = testlab.build_parser().parse_args(
            ["run", "--device", "SER1", "--inject", "leak", "--sim-mali", "--repeat", "3"]
        )
        self.assertEqual(args.inject, "leak")
        self.assertTrue(args.sim_mali)
        self.assertEqual(args.repeat, 3)


class BuildInjectionTests(unittest.TestCase):
    def _fake_build_env(self, base: Path):
        repo = base / "repo"
        repo.mkdir(parents=True)
        (repo / "VERSION").write_text("0.2.1\n", encoding="utf-8")
        ndk = base / "ndk"
        llvm = ndk / "toolchains" / "llvm" / "prebuilt" / testlab._ndk_host_tag() / "bin"
        llvm.mkdir(parents=True)
        (llvm / "aarch64-linux-android33-clang").write_text("stub\n", encoding="utf-8")
        (llvm / "llvm-ar").write_text("stub\n", encoding="utf-8")
        release = repo / "crates" / "target" / "aarch64-linux-android" / "release-host"
        release.mkdir(parents=True)
        (release / "librt_host.a").write_bytes(b"")
        return repo, ndk

    def test_build_device_cli_uses_separate_dir_and_define(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            repo, ndk = self._fake_build_env(base)
            calls: list[list[str]] = []

            def fake_logged(cmd, log_path, **kwargs):
                calls.append([str(part) for part in cmd])
                if "--build" in cmd:
                    build = Path(cmd[cmd.index("--build") + 1])
                    build.mkdir(parents=True, exist_ok=True)
                    (build / "nxconformance").write_bytes(b"")
                    (build / "libnxhost.so").write_bytes(b"")
                return completed(cmd, 0, "ok\n", "")

            def fake_which(name):
                return str(Path("fake-bin") / name) if name in ("cargo", "cmake", "ninja") else None

            with (
                mock.patch.object(testlab, "find_android_sdk", return_value=(base / "sdk", ndk)),
                mock.patch.object(testlab, "_find_executable", side_effect=lambda name, env: fake_which(name)),
                mock.patch.object(testlab, "_run_logged", side_effect=fake_logged),
            ):
                ok, exe, lib, note = testlab.build_device_cli(
                    repo, base / "build-inject.log", {}, inject="leak"
                )
                self.assertTrue(ok, note)
                assert exe is not None and lib is not None
                self.assertEqual(exe.parent, repo / "build" / "testlab" / "android-inject-leak")
                self.assertFalse((repo / "build" / "testlab" / "android").exists())
                configure = next(cmd for cmd in calls if "cmake" in Path(cmd[0]).name and "-B" in cmd)
                self.assertIn("-DTESTLAB_INJECT=leak", configure)

                calls.clear()
                ok, exe, lib, note = testlab.build_device_cli(repo, base / "build-clean.log", {})
                self.assertTrue(ok, note)
                assert exe is not None
                self.assertEqual(exe.parent, repo / "build" / "testlab" / "android")
                configure = next(cmd for cmd in calls if "cmake" in Path(cmd[0]).name and "-B" in cmd)
                self.assertNotIn("-DTESTLAB_INJECT=leak", configure)
                self.assertIn("-DTESTLAB_INJECT=", configure)

    def test_build_device_cli_rejects_unknown_injection(self):
        with tempfile.TemporaryDirectory() as td:
            repo, ndk = self._fake_build_env(Path(td))
            with mock.patch.object(testlab, "find_android_sdk", return_value=(Path(td) / "sdk", ndk)):
                with self.assertRaises(testlab.InputError):
                    testlab.build_device_cli(repo, Path(td) / "log", {}, inject="bogus")


class DeviceRunInjectionTests(unittest.TestCase):
    def _run_device(
        self,
        extra_args=("--inject", "leak"),
        *,
        report: dict | None = None,
        baseline: dict | None = None,
        baseline_state: dict | None = None,
    ):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            log_dir = base / "logs"
            report_dir = base / "reports"
            baselines = base / "baselines"
            if baseline is not None:
                baselines.mkdir(parents=True)
                base_report = baselines / "qualcommstock.json"
                base_report.write_text(json.dumps(baseline), encoding="utf-8")
                if baseline_state is not None:
                    testlab.write_state_sidecar(base_report, baseline_state)
            events: list[list[str]] = []
            build_kwargs: list[dict] = []
            pull_index = {"value": 0}
            report_data = report if report is not None else rp6()
            state_mode = {"value": 0}

            def fake_run_logged(cmd, log_path, **kwargs):
                rendered = [str(part) for part in cmd]
                events.append(rendered)
                if "pull" in rendered:
                    destination = Path(rendered[-1])
                    destination.write_text(json.dumps(report_data), encoding="utf-8")
                    pull_index["value"] += 1
                    return completed(cmd, 0, "1 file pulled\n")
                if any("--out" in part for part in rendered):
                    return completed(cmd, 0, "__TESTLAB_RC__=0\n")
                if "performance_mode" in rendered:
                    if "put" in rendered:
                        state_mode["value"] = int(rendered[-1])
                        return completed(cmd, 0, "")
                    if "delete" in rendered:
                        state_mode["value"] = None
                        return completed(cmd, 0, "")
                    value = state_mode["value"]
                    return completed(cmd, 0, "null\n" if value is None else f"{value}\n")
                if "dumpsys" in rendered and "battery" in rendered:
                    return completed(cmd, 0, BATTERY_TEXT)
                if "thermalservice" in rendered:
                    return completed(cmd, 0, "Thermal Status: 0\n")
                if "dumpsys" in rendered and "power" in rendered:
                    return completed(cmd, 0, "mWakefulness=Awake\n")
                return completed(cmd, 0, "ok\n")

            def fake_build(*_args, **kwargs):
                build_kwargs.append(kwargs)
                return (True, base / "nxconformance", base / "libnxhost.so", "built")

            stdout = io.StringIO()
            stderr = io.StringIO()
            with (
                mock.patch.object(testlab, "LOG_DIR", log_dir),
                mock.patch.object(testlab, "REPORT_DIR", report_dir),
                mock.patch.object(testlab, "DEFAULT_BASELINES_DIR", baselines),
                mock.patch.object(testlab, "timestamp_now", return_value="20261214-000000"),
                mock.patch.object(testlab, "short_commit", return_value="abc1234"),
                mock.patch.object(testlab.shutil, "which", return_value=FAKE_ADB),
                mock.patch.object(testlab, "resolve_device_serial", return_value="SER1"),
                mock.patch.object(testlab, "build_device_cli", side_effect=fake_build),
                mock.patch.object(testlab, "_run_logged", side_effect=fake_run_logged),
                contextlib.redirect_stdout(stdout),
                contextlib.redirect_stderr(stderr),
            ):
                rc = testlab.main(["run", "--device", "SER1", *extra_args])
            report_files = [
                p
                for p in sorted(report_dir.glob("*.json"))
                if not p.name.endswith(".state.json")
            ]
            sidecar = None
            if report_files:
                sidecar = testlab.report_info(report_files[0])["state"]
            return rc, stdout.getvalue(), stderr.getvalue(), build_kwargs, sidecar, events

    def test_inject_labels_sidecar_and_passes_build_kwarg(self):
        rc, out, err, build_kwargs, sidecar, _events = self._run_device(("--inject", "slow"))
        self.assertEqual(rc, 0, err)
        self.assertEqual(build_kwargs, [{"inject": "slow"}])
        self.assertIsNotNone(sidecar)
        assert sidecar is not None
        self.assertEqual(sidecar["injected"], "slow")
        self.assertIn("injected=slow", out)
        self.assertTrue(
            all("[injected=slow]" in line for line in out.splitlines() if line.startswith("PASS"))
        )
        self.assertIn("[injected=slow]", out.splitlines()[-1])
        self.assertEqual(len(sidecar["runs"]), 3)
        # The baseline is unchanged by an injected run.
        self.assertNotIn("injected", rp6())

    def test_clean_run_does_not_label_sidecar(self):
        rc, out, err, build_kwargs, sidecar, events = self._run_device(())
        self.assertEqual(rc, 0, err)
        self.assertEqual(build_kwargs, [{"inject": ""}])
        self.assertIsNotNone(sidecar)
        assert sidecar is not None
        self.assertNotIn("injected", sidecar)
        self.assertEqual(
            len([c for c in events if any("--out" in p for p in c)]),
            3 * shell_runs_per_repeat(()),
        )
        self.assertNotIn("[injected=", out)

    def test_repeat_one_tracked_regression_is_regression_q_exit_2(self):
        baseline = rp6()
        report = rp6()
        row(report, "perf.soak")["metrics"]["fps_avg"] = 100.176
        rc, out, err, _build_kwargs, sidecar, events = self._run_device(
            ("--repeat", "1"),
            report=report,
            baseline=baseline,
            baseline_state={"performance_mode": 0, "charging": False},
        )
        self.assertEqual(rc, 2, err)
        self.assertEqual(
            len([c for c in events if any("--out" in p for p in c)]),
            shell_runs_per_repeat(("--repeat", "1")),
        )
        self.assertIn("REGRESSION?  perf.soak", out)
        self.assertIn("single run: rerun with --repeat 3 to confirm", out)
        self.assertIn("REGRESSION?=1", out.splitlines()[-1])
        self.assertIsNotNone(sidecar)
        assert sidecar is not None
        self.assertNotIn("runs", sidecar)

    def test_repeat_one_budget_failure_stays_new_fail_exit_1(self):
        baseline = rp6()
        report = rp6()
        row(report, "perf.soak")["metrics"]["fps_avg"] = 100.176
        row(report, "perf.soak")["metrics"]["slope_rss_mb"] = 3.0
        rc, out, err, _build_kwargs, _sidecar, events = self._run_device(
            ("--repeat", "1"),
            report=report,
            baseline=baseline,
            baseline_state={"performance_mode": 0, "charging": False},
        )
        self.assertEqual(rc, 1, err)
        self.assertEqual(
            len([c for c in events if any("--out" in p for p in c)]),
            shell_runs_per_repeat(("--repeat", "1")),
        )
        self.assertIn("NEW-FAIL  perf.soak", out)
        self.assertIn("slope_rss_mb=3.00 > max 2.0", out)
        self.assertNotIn("REGRESSION?  perf.soak", out)
        self.assertNotIn("single run:", out)


class InjectionReportingTests(unittest.TestCase):
    def _write(self, path: Path, report: dict, state: dict | None = None) -> Path:
        path.write_text(json.dumps(report), encoding="utf-8")
        if state is not None:
            testlab.write_state_sidecar(path, state)
        return path

    def _run(self, argv: list[str]):
        stdout = io.StringIO()
        stderr = io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            rc = testlab.main(argv)
        return rc, stdout.getvalue(), stderr.getvalue()

    def test_injected_label_printed_in_compare_rejudge_and_json(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            baseline = self._write(
                base / "base.json",
                rp6(),
                {"performance_mode": 2, "charging": False},
            )
            changed = rp6()
            row(changed, "perf.soak")["metrics"]["fps_avg"] = 100.176
            injected = self._write(
                base / "injected.json",
                changed,
                {"performance_mode": 2, "charging": False, "injected": "slow"},
            )
            rc, out, err = self._run(
                ["compare", str(injected), "--baseline", str(baseline)]
            )
            self.assertEqual(rc, 1, err)
            verdict_lines = [line for line in out.splitlines() if line[:1].isupper()]
            self.assertEqual(len(verdict_lines), len(changed["results"]))
            for line in verdict_lines:
                self.assertIn("[injected=slow]", line)
            self.assertIn("[injected=slow]", out.splitlines()[-1])
            self.assertIn("REGRESSION  perf.soak  aliased [injected=slow]", out)

            rc, out, err = self._run(
                ["compare", str(injected), "--baseline", str(baseline), "--json"]
            )
            self.assertEqual(rc, 1, err)
            data = json.loads(out)
            self.assertTrue(all(item["injected"] == "slow" for item in data))

            budget_broken = rp6()
            row(budget_broken, "mem.leak_10k")["metrics"]["rss_delta_mb"] = 5.1
            rejudged = self._write(
                base / "rejudged.json",
                budget_broken,
                {"performance_mode": 2, "charging": False, "injected": "slow"},
            )
            rc, out, err = self._run(["rejudge", str(rejudged)])
            self.assertEqual(rc, 1, err)
            for line in out.splitlines()[:-1]:
                self.assertIn("[injected=slow]", line)
            self.assertIn("NEW-FAIL  mem.leak_10k", out)
            self.assertIn("[injected=slow]", out.splitlines()[-1])
            rc, out, err = self._run(["rejudge", str(rejudged), "--json"])
            self.assertEqual(rc, 1, err)
            self.assertTrue(all(item["injected"] == "slow" for item in json.loads(out)))

    def test_matrix_keeps_clean_and_injected_rows_with_injected_column(self):
        with tempfile.TemporaryDirectory() as td:
            directory = Path(td) / "reports"
            directory.mkdir()
            clean = self._write(
                directory / "qualcommstock-clean.json",
                rp6(),
                {"performance_mode": 2, "charging": False},
            )
            injected_report = rp6()
            row(injected_report, "perf.soak")["metrics"]["fps_avg"] = 100.176
            injected = self._write(
                directory / "qualcommstock-leak.json",
                injected_report,
                {"performance_mode": 2, "charging": False, "injected": "leak"},
            )
            os.utime(clean, (1000, 1000))
            os.utime(injected, (2000, 2000))
            rc, out, err = self._run(["matrix", str(directory)])
            self.assertEqual(rc, 0, err)
            self.assertIn("| device_key | ram_gb | build | kind | injected |", out)
            rows = [line for line in out.splitlines() if line.startswith("| qualcommstock |")]
            self.assertEqual(len(rows), 2, out)
            self.assertTrue(any("| - |" in line for line in rows), out)
            self.assertTrue(any("| [injected=leak] |" in line for line in rows), out)

    def test_injected_report_refused_as_baseline_everywhere(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            injected = self._write(
                base / "injected.json",
                rp6(),
                {"performance_mode": 2, "charging": False, "injected": "bcn"},
            )
            clean = self._write(
                base / "clean.json",
                rp6(),
                {"performance_mode": 2, "charging": False},
            )
            rc, out, err = self._run(
                ["compare", str(clean), "--baseline", str(injected)]
            )
            self.assertEqual(rc, 2)
            self.assertIn("injected", err)
            self.assertIn("cannot be used as baselines", err)
            self.assertEqual(out, "")

            baselines = base / "baselines"
            baselines.mkdir()
            (baselines / "qualcommstock.json").write_text(
                json.dumps(rp6()), encoding="utf-8"
            )
            testlab.write_state_sidecar(
                baselines / "qualcommstock.json",
                {"performance_mode": 2, "charging": False, "injected": "bcn"},
            )
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.find_preflight_baseline(
                    FAKE_ADB,
                    "SER1",
                    False,
                    {"PATH": FAKE_PATH},
                    lambda cmd, **kw: completed(cmd, 0, ""),
                    baselines_dir=baselines,
                )
            self.assertIn("cannot be used as baselines", str(ctx.exception))

    def test_slow_detected_with_unchanged_gpu_time_and_fps(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            report = json.loads((BASELINES / "malistock.json").read_text(encoding="utf-8"))
            baseline = self._write(base / "baseline.json", report)
            # Even if recording gets faster, the injected wait alone takes 16 ms.
            row(report, "perf.soak")["metrics"]["cpu_frame_ms"] = 16.0
            injected = self._write(base / "slow.json", report, {"injected": "slow"})
            rc, out, err = self._run(["compare", str(injected), "--baseline", str(baseline)])
            self.assertEqual(rc, 1, err)
            self.assertIn("REGRESSION  perf.soak", out)
            self.assertIn("cpu_frame_ms", out)

    def test_slow_regression_while_charging_stays_regression_exit_1(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            baseline = self._write(
                base / "base.json",
                rp6(),
                {"performance_mode": 2, "charging": False},
            )
            changed = rp6()
            row(changed, "perf.soak")["metrics"]["fps_avg"] = 100.0
            injected = self._write(
                base / "injected.json",
                changed,
                {"performance_mode": 2, "charging": True, "injected": "slow"},
            )
            rc, out, err = self._run(
                ["compare", str(injected), "--baseline", str(baseline)]
            )
            self.assertEqual(rc, 1, err)
            warn_lines = [line for line in out.splitlines() if line.startswith("WARN")]
            self.assertEqual(len(warn_lines), 1, out)
            self.assertIn("charging baseline=false current=true", warn_lines[0])
            self.assertIn("REGRESSION  perf.soak  aliased [injected=slow]", out)
            self.assertNotIn("REGRESSION?  perf.soak", out)
            self.assertIn("REGRESSION=1", out.splitlines()[-1])
            self.assertIn("[injected=slow]", out.splitlines()[-1])

            rc, out, err = self._run(
                ["compare", str(injected), "--baseline", str(baseline), "--json"]
            )
            self.assertEqual(rc, 1, err)
            verdicts = {item["id"]: item["verdict"] for item in json.loads(out)}
            self.assertEqual(verdicts["perf.soak"], "REGRESSION")
            self.assertIn("charging baseline=false current=true", err)

    def test_single_run_judge_marks_tracked_regression_only(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            baseline_path = self._write(base / "baseline.json", rp6())
            changed = rp6()
            row(changed, "perf.soak")["metrics"]["fps_avg"] = 100.176
            changed_path = self._write(base / "changed.json", changed)
            rc, out, err = self._run(
                [
                    "compare",
                    str(changed_path),
                    "--baseline",
                    str(baseline_path),
                    "--single-run",
                ]
            )
            self.assertEqual(rc, 2, err)
            self.assertIn("REGRESSION?  perf.soak", out)
            self.assertIn("single run: rerun with --repeat 3 to confirm", out)
            row(changed, "perf.soak")["metrics"]["slope_rss_mb"] = 3.0
            self._write(changed_path, changed)
            rc, out, err = self._run(
                [
                    "compare",
                    str(changed_path),
                    "--baseline",
                    str(baseline_path),
                    "--single-run",
                ]
            )
            self.assertEqual(rc, 1, err)
            self.assertIn("NEW-FAIL  perf.soak", out)
            self.assertNotIn("single run:", out)


class InjectionSourceTests(unittest.TestCase):
    def test_injections_are_guarded_in_existing_engine_files(self):
        tex = (REPO / "engine/gfx/vk_android/vka_tex.c").read_text(encoding="utf-8")
        exe = (REPO / "engine/gfx/vk_android/vka_exec.c").read_text(encoding="utf-8")
        bcn = (REPO / "engine/gfx/vk_android/vka_bcn_fallback.c").read_text(encoding="utf-8")
        self.assertIn("#ifdef TESTLAB_INJECT_LEAK", tex)
        slow = exe.index("#ifdef TESTLAB_INJECT_SLOW")
        self.assertLess(exe.index("g_sub_t0 = now_ns()"), slow)
        end = exe.index("#endif", slow)
        self.assertIn("usleep(16000);", exe[slow:end])
        self.assertLess(end, exe.index("g_rec_ns += now_ns() - g_sub_t0"))
        self.assertIn("#ifdef TESTLAB_INJECT_BCN", bcn)
        self.assertIn("#ifdef TESTLAB_INJECT_CLEAR", exe)
        for path in (
            REPO / "engine/gfx/vk_android/vka_tex.c",
            REPO / "engine/gfx/vk_android/vka_exec.c",
            REPO / "engine/gfx/vk_android/vka_bcn_fallback.c",
        ):
            self.assertTrue(path.is_file())

    def test_cmake_option_defaults_empty(self):
        cmake = (REPO / "app/host/CMakeLists.txt").read_text(encoding="utf-8")
        self.assertIn('set(TESTLAB_INJECT "" CACHE STRING', cmake)
        self.assertIn("TESTLAB_INJECT_${TESTLAB_INJECT_UPPER}=1", cmake)
        self.assertIn("target_compile_definitions(nxconformance PRIVATE ${TESTLAB_INJECT_DEFINE})", cmake)


def _ndk_and_cmake():
    cmake = shutil.which("cmake")
    if not cmake:
        return None, None
    _sdk, ndk = testlab.find_android_sdk()
    if ndk is None:
        return None, None
    if shutil.which("ninja"):
        generator = "Ninja"
    else:
        generator = "Unix Makefiles"
    return cmake, (ndk, generator)


class CMakeInjectionTests(unittest.TestCase):
    def _configure(self, build_dir: Path, inject: str = "") -> list[dict]:
        cmake, found = _ndk_and_cmake()
        if cmake is None or found is None:
            self.skipTest("Android NDK and cmake are required for the CMake build test")
        ndk, generator = found
        cmd = [
            cmake,
            "-S",
            str(REPO / "app/host"),
            "-B",
            str(build_dir),
            "-G",
            generator,
            f"-DCMAKE_TOOLCHAIN_FILE={ndk / 'build' / 'cmake' / 'android.toolchain.cmake'}",
            "-DANDROID_ABI=arm64-v8a",
            "-DANDROID_PLATFORM=33",
            "-DNX_GENERIC_HOST=ON",
            "-DNX_LSFG=ON",
            "-DANDROID_SUPPORT_FLEXIBLE_PAGE_SIZES=ON",
            "-DCMAKE_EXPORT_COMPILE_COMMANDS=ON",
        ]
        # configure only checks that the Rust core's static library exists (nothing is linked here)
        rt_dir = build_dir / "rt-libs"
        rt_dir.mkdir(parents=True, exist_ok=True)
        lib = rt_dir / "librt_host.a"
        lib.touch()
        cmd.append(f"-DPN_RT_HOST_LIB={lib.as_posix()}")
        if inject:
            cmd.append(f"-DTESTLAB_INJECT={inject}")
        res = subprocess.run(cmd, capture_output=True, text=True, check=False)
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        return json.loads((build_dir / "compile_commands.json").read_text(encoding="utf-8"))

    @staticmethod
    def _entry_for(entries: list[dict], suffix: str) -> dict:
        for entry in entries:
            if str(entry.get("file", "")).endswith(suffix):
                return entry
        raise AssertionError(f"no compile_commands entry for {suffix}")

    @staticmethod
    def _command(entry: dict) -> str:
        if "command" in entry:
            return str(entry["command"])
        return " ".join(shlex.quote(str(part)) for part in entry.get("arguments", []))

    def _macros_for(self, entry: dict) -> str:
        args = shlex.split(self._command(entry))
        source = entry["file"]
        filtered: list[str] = []
        i = 0
        while i < len(args):
            arg = args[i]
            if arg in ("-o", "-MT", "-MF"):
                i += 2
                continue
            if arg in ("-MD", "-MMD", "-c") or arg == source:
                i += 1
                continue
            filtered.append(arg)
            i += 1
        filtered.extend(["-dM", "-E", source])
        res = subprocess.run(filtered, capture_output=True, text=True, check=False)
        self.assertEqual(res.returncode, 0, res.stderr)
        return res.stdout

    def test_default_build_defines_no_testlab_inject_macro(self):
        with tempfile.TemporaryDirectory() as td:
            entries = self._configure(Path(td) / "build")
            self.assertTrue(entries)
            for entry in entries:
                self.assertNotIn("TESTLAB_INJECT_", self._command(entry))
            for suffix in ("app/host/nxconformance.c", "engine/gfx/vk_android/vka_tex.c"):
                macros = self._macros_for(self._entry_for(entries, suffix))
                self.assertNotIn("TESTLAB_INJECT_", macros)

    def test_injected_build_defines_macro_for_nxhost_and_nxconformance(self):
        with tempfile.TemporaryDirectory() as td:
            entries = self._configure(Path(td) / "build", inject="leak")
            expect = "-DTESTLAB_INJECT_LEAK=1"
            for suffix in ("app/host/nxconformance.c", "engine/gfx/vk_android/vka_tex.c"):
                entry = self._entry_for(entries, suffix)
                self.assertIn(expect, self._command(entry))
                self.assertIn("#define TESTLAB_INJECT_LEAK 1", self._macros_for(entry))


if __name__ == "__main__":
    unittest.main()
