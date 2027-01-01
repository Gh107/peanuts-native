"""Tests for testlab device runs, baselines, repeat/spread, matrix and certified devices."""

from __future__ import annotations

import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[1]
SCRIPTS = REPO / "scripts"
CONFORMANCE = REPO / "tests" / "conformance"
BASELINES = CONFORMANCE / "baselines"
FIXTURES = REPO / "tests" / "testlab" / "fixtures"
RP6_FIXTURE = FIXTURES / "rp6-legacy-baseline-0.2.1.json"
RP6_SIM_FIXTURE = FIXTURES / "rp6-legacy-baseline-0.2.1-sim.json"
sys.path.insert(0, str(SCRIPTS))
import testlab  # noqa: E402
sys.path.insert(0, str(Path(__file__).resolve().parent))
from lab_helpers import (  # noqa: E402
    FAKE_ADB,
    FAKE_PATH,
    SCENARIO_TABLE,
    completed,
    shell_runs_per_repeat,
)

SCENARIOS = testlab.scenario_ids(CONFORMANCE / "scenarios.toml")
# The scenarios every checked-in report has: a `new = true` entry is judged only where a report or its baseline has it
ESTABLISHED = [sid for sid, e in SCENARIO_TABLE.items() if not e.get("new")]
SYNTHETIC_ENV = {"DM_VK_PSO_ASYNC": "2"}
SYNTHETIC_ENV_SCENARIO = (
    '[scenario."test.env"]\n'
    'version = 1\n'
    'source = "crates/rt-vk-backend/src/diag/host/conformance/memory.rs:alias"\n'
    'env = { DM_VK_PSO_ASYNC = "2" }\n'
    'budgets = [ { metric = "pass1_ok", eq = 1 } ]\n'
)


def rp6() -> dict:
    return json.loads(RP6_FIXTURE.read_text(encoding="utf-8"))


def rp6_sim() -> dict:
    return json.loads(RP6_SIM_FIXTURE.read_text(encoding="utf-8"))


def row(report: dict, sid: str) -> dict:
    return next(r for r in report["results"] if r["id"] == sid)

def desktop_report() -> dict:
    report = rp6()
    report["platform"] = "desktop"
    report["vulkan_impl"] = "software:llvmpipe"
    report["device"]["gpu_renderer"] = "llvmpipe (LLVM 20.1.2, 256 bits)"
    report["device"]["driver_name"] = "llvmpipe"
    report["device"]["selected_backend"] = "GenericFallback"
    return report


def write_json(path: Path, data: dict) -> Path:
    path.write_text(json.dumps(data), encoding="utf-8")
    return path


def write_state(report_path: Path, state: dict) -> Path:
    return testlab.write_state_sidecar(report_path, state)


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


class DeviceRunRepeatTests(unittest.TestCase):
    def _run_device(
        self,
        reports: list[dict],
        *,
        extra_args=(),
        baseline: dict | None = None,
        baseline_state: dict | None = None,
        state_mode: int | None = 2,
        thermal_status: int = 0,
        build_ok: bool = True,
        build_error: Exception | None = None,
        shell_rc: int = 0,
        pull_ok: bool = True,
        device_model: str = "Retroid Pocket 6",
        extra_scenarios: str = "",
    ):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            scenario_path = base / "scenarios.toml"
            scenario_path.write_text(
                (CONFORMANCE / "scenarios.toml").read_text(encoding="utf-8")
                + (f"\n{extra_scenarios}\n" if extra_scenarios else ""),
                encoding="utf-8",
            )
            scenario_table = tomllib.loads(
                scenario_path.read_text(encoding="utf-8")
            )["scenario"]
            log_dir = base / "logs"
            report_dir = base / "reports"
            baselines = base / "baselines"
            if baseline is not None:
                baselines.mkdir(parents=True)
                base_path = write_json(baselines / "qualcommstock.json", baseline)
                if baseline_state is not None:
                    write_state(base_path, baseline_state)
            events: list[list[str]] = []
            pull_index = {"value": 0}
            state_mode_now = {"value": state_mode}
            runs_per_repeat = shell_runs_per_repeat(extra_args, scenario_table)

            def fake_run_logged(cmd, log_path, **kwargs):
                rendered = [str(part) for part in cmd]
                events.append(rendered)
                if "pull" in rendered:
                    if not pull_ok:
                        return completed(cmd, 1, "", "adb: error: failed to pull\n")
                    index = pull_index["value"]
                    pull_index["value"] += 1
                    destination = Path(rendered[-1])
                    repeat_index = index // runs_per_repeat
                    destination.write_text(
                        json.dumps(reports[min(repeat_index, len(reports) - 1)]),
                        encoding="utf-8",
                    )
                    return completed(cmd, 0, "1 file pulled\n")
                if any("--out" in part for part in rendered):
                    return completed(cmd, 0, f"__TESTLAB_RC__={shell_rc}\n")
                if "getprop" in rendered and "ro.product.model" in rendered:
                    return completed(cmd, 0, f"{device_model}\n")
                if "performance_mode" in rendered:
                    if "put" in rendered:
                        state_mode_now["value"] = int(rendered[-1])
                        return completed(cmd, 0, "")
                    if "delete" in rendered:
                        state_mode_now["value"] = None
                        return completed(cmd, 0, "")
                    value = state_mode_now["value"]
                    return completed(cmd, 0, "null\n" if value is None else f"{value}\n")
                if "dumpsys" in rendered and "battery" in rendered:
                    return completed(cmd, 0, BATTERY_TEXT)
                if "thermalservice" in rendered:
                    return completed(cmd, 0, f"Thermal Status: {thermal_status}\n")
                if "dumpsys" in rendered and "power" in rendered:
                    return completed(cmd, 0, "mWakefulness=Awake\n")
                return completed(cmd, 0, "ok\n")

            def fake_build(*_args, **_kwargs):
                events.append(["__BUILD__"])
                if build_error is not None:
                    raise build_error
                if not build_ok:
                    return False, None, None, "synthetic build failure"
                return (
                    True,
                    base / "nxconformance",
                    base / "libnxhost.so",
                    "built",
                )

            stdout = io.StringIO()
            stderr = io.StringIO()
            with (
                mock.patch.object(testlab, "DEFAULT_SCENARIOS", scenario_path),
                mock.patch.object(testlab, "LOG_DIR", log_dir),
                mock.patch.object(testlab, "REPORT_DIR", report_dir),
                mock.patch.object(testlab, "DEFAULT_BASELINES_DIR", baselines),
                mock.patch.object(testlab, "timestamp_now", return_value="20261214-000000"),
                mock.patch.object(testlab, "short_commit", return_value="abc1234"),
                mock.patch.object(testlab.shutil, "which", return_value=FAKE_ADB),
                mock.patch.object(testlab, "resolve_device_serial", return_value="SER1"),
                mock.patch.object(
                    testlab,
                    "build_device_cli",
                    side_effect=fake_build,
                ),
                mock.patch.object(testlab, "_run_logged", side_effect=fake_run_logged),
                contextlib.redirect_stdout(stdout),
                contextlib.redirect_stderr(stderr),
            ):
                rc = testlab.main(["run", "--device", "SER1", *extra_args])
            saved_report = None
            saved_state = None
            report_files = sorted(report_dir.glob("*.json")) if report_dir.is_dir() else []
            report_sidecar = None
            if report_files:
                report_json = next(
                    (p for p in report_files if not p.name.endswith(".state.json")), None
                )
                if report_json is not None:
                    saved_report = json.loads(report_json.read_text(encoding="utf-8"))
                    sidecar = Path(f"{report_json}.state.json")
                    if sidecar.is_file():
                        report_sidecar = json.loads(sidecar.read_text(encoding="utf-8"))
            if baseline is not None or any("--save-baseline" in a for a in extra_args if isinstance(a, str)):
                path = baselines / "qualcommstock.json"
                if path.is_file():
                    saved_report = json.loads(path.read_text(encoding="utf-8"))
                    sidecar = Path(f"{path}.state.json")
                    if sidecar.is_file():
                        saved_state = json.loads(sidecar.read_text(encoding="utf-8"))
            return (
                rc,
                stdout.getvalue(),
                stderr.getvalue(),
                events,
                saved_report,
                saved_state,
                report_sidecar,
            )

    def test_repeat_three_saves_median_report_spread_and_state(self):
        reports = []
        for fps in (200.0, 190.0, 210.0):
            report = rp6()
            row(report, "perf.soak")["metrics"]["fps_avg"] = fps
            reports.append(report)
        rc, out, err, events, saved, state, report_state = self._run_device(
            reports, extra_args=("--repeat", "3", "--save-baseline")
        )
        self.assertEqual(rc, 0, err)
        shell_runs = [
            cmd for cmd in events if any("--out" in part for part in cmd)
        ]
        self.assertEqual(len(shell_runs), 3 * shell_runs_per_repeat(()))
        self.assertIn("3/3 PASS", out)
        self.assertIn("spread  perf.soak  fps_avg", out)
        self.assertIn("median 200.00", out)
        self.assertIn("min 190.00", out)
        self.assertIn("max 210.00", out)
        self.assertIn("spread 10.00%", out)
        self.assertIsNotNone(saved)
        assert saved is not None
        self.assertEqual(saved["repeat"], 3)
        self.assertEqual(row(saved, "perf.soak")["metrics"]["fps_avg"], 200.0)
        self.assertEqual(row(saved, "perf.soak")["spread"]["fps_avg"]["spread_pct"], 10.0)
        self.assertIsNotNone(state)
        assert state is not None
        self.assertEqual(state["performance_mode"], 2)
        self.assertFalse(state["charging"])
        self.assertTrue(state["powered"])
        self.assertEqual(len(state["runs"]), 3)
        self.assertNotIn("SER1", json.dumps(state))
        self.assertIsNotNone(report_state)

    def test_env_scenario_runs_in_its_own_process_and_the_row_shows_it(self):
        report = rp6()
        report["results"].append(
            {
                "id": "test.env",
                "version": 1,
                "status": "PASS",
                "path": "shadow",
                "simulated": False,
                "detail": "synthetic fixture",
                "metrics": {"pass1_ok": 1},
            }
        )
        rc, _out, err, events, saved, _state, _sidecar = self._run_device(
            [report],
            extra_args=("--repeat", "1"),
            extra_scenarios=SYNTHETIC_ENV_SCENARIO,
        )
        self.assertEqual(rc, 0, err)
        shell_runs = [
            cmd for cmd in events if any("--out" in part for part in cmd)
        ]
        self.assertEqual(
            len(shell_runs),
            shell_runs_per_repeat(("--repeat", "1")) + 1,
        )
        env = SYNTHETIC_ENV
        self.assertTrue(env)
        assignments = [f"{key}={value}" for key, value in env.items()]
        env_runs = [
            cmd
            for cmd in shell_runs
            if any(
                assignment in part for part in cmd for assignment in assignments
            )
        ]
        self.assertEqual(len(env_runs), 1)
        self.assertTrue(
            any("test.env" in part for part in env_runs[0]), env_runs[0]
        )
        self.assertFalse(
            any(
                assignment in part
                for part in shell_runs[0]
                for assignment in assignments
            ),
            shell_runs[0],
        )
        self.assertIsNotNone(saved)
        assert saved is not None
        final = row(saved, "test.env")
        self.assertEqual(final["env"], env)

    def test_save_baseline_warns_when_spread_would_be_capped(self):
        reports = []
        for fps in (100.0, 150.0, 300.0):
            report = rp6()
            row(report, "perf.soak")["metrics"]["fps_avg"] = fps
            reports.append(report)
        rc, out, err, _events, saved, _state, _report_state = self._run_device(
            reports, extra_args=("--repeat", "3", "--save-baseline")
        )
        self.assertEqual(rc, 0, err)
        self.assertIn(
            "testlab: warning: baseline spread perf.soak fps_avg", err
        )
        self.assertIn("tolerance will be capped at 30%", err)
        self.assertIn("warning: baseline spread perf.soak fps_avg", out)
        self.assertIsNotNone(saved)

    def test_repeat_one_still_writes_state_sidecar_without_spread(self):
        rc, out, err, _events, _saved, _state, report_state = self._run_device(
            [rp6()], extra_args=("--repeat", "1")
        )
        self.assertEqual(rc, 0, err)
        self.assertIn("device state: perf_mode=2", out)
        self.assertNotIn("spread  ", out)
        self.assertIsNotNone(report_state)
        assert report_state is not None
        self.assertEqual(report_state["performance_mode"], 2)

    def test_repeat_failure_in_any_run_fails_and_counts(self):
        reports = [rp6(), rp6(), rp6()]
        row(reports[1], "tex.rgba_bcn")["status"] = "FAIL"
        rc, out, err, _events, _saved, _state, _sidecar = self._run_device(
            reports, extra_args=("--repeat", "3")
        )
        self.assertEqual(rc, 1, err)
        self.assertIn("NEW-FAIL  tex.rgba_bcn", out)
        self.assertIn("2/3 PASS", out)
        self.assertIn("run 2/3", out)

    def test_repeat_uses_median_against_baseline_and_tolerance(self):
        baseline = rp6()
        row(baseline, "perf.soak")["spread"] = {
            "fps_avg": {"median": 216.0, "min": 210.0, "max": 222.0, "spread_pct": 5.56}
        }
        baseline_state = {"performance_mode": 2, "charging": True}
        base_fps = row(baseline, "perf.soak")["metrics"]["fps_avg"]
        reports = []
        for fps in (base_fps, base_fps, base_fps):
            report = rp6()
            row(report, "perf.soak")["metrics"]["fps_avg"] = fps
            reports.append(report)
        rc, out, err, _events, _saved, _state, _sidecar = self._run_device(
            reports,
            extra_args=("--repeat", "3"),
            baseline=baseline,
            baseline_state=baseline_state,
        )
        self.assertEqual(rc, 0, err)
        self.assertIn("3/3 PASS", out)
        self.assertIn("tracked fps_avg tolerance", out)
        self.assertIn("baseline spread", out)

    def test_preflight_performance_mode_mismatch_exits_2_before_build(self):
        baseline = rp6()
        baseline_state = {"performance_mode": 2, "charging": False, "powered": True}
        rc, out, err, events, _saved, _state, _sidecar = self._run_device(
            [rp6()],
            baseline=baseline,
            baseline_state=baseline_state,
            state_mode=0,
        )
        self.assertEqual(rc, 2)
        self.assertIn(
            "adb -s SER1 shell settings put system performance_mode 2", err
        )
        self.assertIn("--match-baseline-state", err)
        self.assertIn("device state: perf_mode=0", out)
        self.assertNotIn(["__BUILD__"], events)
        self.assertFalse(any("--out" in part for cmd in events for part in cmd))
        self.assertFalse(
            any(
                "put" in cmd and "performance_mode" in cmd
                for cmd in events
            )
        )

    def test_baseline_model(self):
        from testlab import baselines
        from unittest.mock import Mock, patch
        import tempfile
        info = dict(is_desktop=False, device_key="other", model="Other", state={"performance_mode": 2})
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "other.json").touch()
            with patch.object(baselines, "_judge_json", return_value=[info]):
                result = baselines.find_preflight_baseline("adb", "test", False, run=Mock(side_effect=OSError),
                                                           baselines_dir=Path(tmp))
            self.assertEqual(result, (None, None, None))

    def test_preflight_ignores_baseline_for_different_device_model(self):
        baseline = rp6()
        baseline_state = {"performance_mode": 2, "charging": False, "powered": True}
        rc, _out, err, events, _saved, _state, _sidecar = self._run_device(
            [rp6(), rp6(), rp6()],
            baseline=baseline,
            baseline_state=baseline_state,
            state_mode=None,
            device_model="Pixel 10",
        )
        self.assertEqual(rc, 0, err)
        self.assertIn(["__BUILD__"], events)

    def test_match_baseline_state_sets_and_restores_performance_mode(self):
        baseline = rp6()
        baseline_state = {"performance_mode": 2, "charging": False, "powered": True}
        rc, out, err, events, _saved, _state, sidecar = self._run_device(
            [rp6(), rp6()],
            baseline=baseline,
            baseline_state=baseline_state,
            state_mode=0,
            extra_args=("--match-baseline-state", "--repeat", "1"),
        )
        self.assertEqual(rc, 0, err)
        self.assertIn(
            "device state: performance_mode 0 -> 2 (matched baseline)", out
        )
        self.assertIn("device state: performance_mode restored 2 -> 0", out)
        puts = [
            cmd[-1]
            for cmd in events
            if "put" in cmd and "performance_mode" in cmd
        ]
        self.assertEqual(puts, ["2", "0"])
        self.assertIsNotNone(sidecar)
        assert sidecar is not None
        self.assertEqual(sidecar["performance_mode"], 2)
        self.assertEqual(sidecar["end_state"]["performance_mode"], 2)

    def test_match_baseline_state_restores_on_failure(self):
        baseline = rp6()
        baseline_state = {"performance_mode": 2, "charging": False, "powered": True}
        rc, out, err, events, _saved, _state, _sidecar = self._run_device(
            [rp6()],
            baseline=baseline,
            baseline_state=baseline_state,
            state_mode=0,
            extra_args=("--match-baseline-state",),
            build_ok=False,
        )
        self.assertEqual(rc, 1, err)
        puts = [
            cmd[-1]
            for cmd in events
            if "put" in cmd and "performance_mode" in cmd
        ]
        self.assertEqual(puts, ["2", "0"])
        self.assertIn("device state: performance_mode restored 2 -> 0", out)
        self.assertIn("NEW-FAIL  device_build", out)

    def test_baseline_without_state_sidecar_prints_state_and_runs(self):
        rc, out, err, _events, _saved, _state, _sidecar = self._run_device(
            [rp6()], baseline=rp6(), baseline_state=None, state_mode=0
        )
        self.assertEqual(rc, 0, err)
        self.assertIn("device state: perf_mode=0", out)
        self.assertNotIn("--match-baseline-state", err)

    def test_thermal_throttled_repeat_run_turns_regression_into_regression_q(self):
        baseline = rp6()
        baseline_state = {"performance_mode": 2, "charging": False, "powered": True}
        reports = []
        for _ in range(3):
            report = rp6()
            row(report, "perf.soak")["metrics"]["fps_avg"] = 100.176
            reports.append(report)
        rc, out, err, _events, _saved, _state, _sidecar = self._run_device(
            reports,
            baseline=baseline,
            baseline_state=baseline_state,
            state_mode=2,
            thermal_status=1,
            extra_args=("--repeat", "3"),
        )
        self.assertEqual(rc, 2, err)
        self.assertIn("REGRESSION?  perf.soak", out)
        self.assertIn("device was thermally throttled", out)
        self.assertNotIn("NEW-FAIL  perf.soak", out)

    def test_save_baseline_refuses_unclean_run(self):
        baseline = rp6()
        broken = rp6()
        row(broken, "mem.leak_10k")["metrics"]["rss_delta_mb"] = 5.1
        rc, out, err, _events, saved, _state, _sidecar = self._run_device(
            [broken],
            extra_args=("--repeat", "1", "--save-baseline"),
            baseline=baseline,
        )
        self.assertEqual(rc, 1, err)
        self.assertIn("refusing to save baseline: run was not clean", err)
        self.assertIn("baseline not saved", out)
        self.assertEqual(saved, baseline)

    def test_nxconformance_crash_without_report_is_new_fail(self):
        rc, out, err, _events, _saved, _state, _sidecar = self._run_device(
            [],
            extra_args=("--repeat", "1"),
            shell_rc=139,
            pull_ok=False,
        )
        self.assertEqual(rc, 1, err)
        self.assertIn("NEW-FAIL  nxconformance  device", out)
        self.assertIn("crashed with exit status 139", out)
        self.assertIn("signal 11", out)
        self.assertIn("wrote no report", out)
        self.assertIn("source: app/host/nxconformance.c", out)
        self.assertIn("NEW-FAIL=1", out.splitlines()[-1])

    def test_desktop_report_never_becomes_a_device_baseline(self):
        report = desktop_report()
        rc, _out, err, _events, saved, _state, _sidecar = self._run_device(
            [report],
            extra_args=("--repeat", "1", "--save-baseline"),
        )
        self.assertEqual(rc, 2, err)
        self.assertIn("desktop/software reports are correctness-only", err)
        self.assertIsNone(saved)

    def test_repeat_rejects_bad_count_and_level(self):
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            rc = testlab.main(["run", "--device", "SER1", "--repeat", "0"])
        self.assertEqual(rc, 2)
        self.assertIn("--repeat", stderr.getvalue())
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            rc = testlab.main(["run", "--level", "0", "--repeat", "2"])
        self.assertEqual(rc, 2)
        self.assertIn("--repeat requires --device", stderr.getvalue())


def matrix_text(*paths):
    stdout = io.StringIO()
    with contextlib.redirect_stdout(stdout):
        rc = testlab.main(["matrix", *map(str, paths)])
    if rc:
        raise AssertionError(f"matrix exited with {rc}")
    return stdout.getvalue()


class MatrixTests(unittest.TestCase):
    def test_matrix_real_and_simulated_are_separate(self):
        with tempfile.TemporaryDirectory() as td:
            real = write_json(Path(td) / "qualcommstock-abc-1.json", rp6())
            sim = write_json(Path(td) / "qualcommstock-sim-abc-1.json", rp6_sim())
            text = matrix_text(real, sim)
            self.assertIn("| device_key | ram_gb | build | kind |", text)
            self.assertIn("| qualcommstock | 12 | unknown | real |", text)
            self.assertIn("### Simulated (separate from real)", text)
            self.assertIn(
                "| qualcommstock-sim | 12 | unknown | simulated |", text
            )
            self.assertIn("PASS-FALLBACK [sim]", text)
            self.assertLess(text.index("qualcommstock |"), text.index("### Simulated"))
            # Real and simulated never share a table.
            real_table, _sep, sim_table = text.partition("### Simulated")
            self.assertNotIn("qualcommstock-sim", real_table)
            self.assertNotIn("| real |", sim_table)

    def test_matrix_statuses_and_missing_scenario(self):
        with tempfile.TemporaryDirectory() as td:
            report = rp6()
            row(report, "hal.probe")["status"] = "SKIP"
            row(report, "mem.alias")["status"] = "FAIL"
            report["results"] = [r for r in report["results"] if r["id"] != "fg.chain_smoke"]
            path = write_json(Path(td) / "qualcommstock-abc-2.json", report)
            text = matrix_text(path)
            self.assertIn("| SKIP | PASS | FAIL |", text)
            self.assertIn("| - |", text)
            self.assertNotIn("### Simulated", text)

    def test_matrix_directory_skips_sidecars_and_merges_one_row_per_key(self):
        with tempfile.TemporaryDirectory() as td:
            directory = Path(td) / "reports"
            directory.mkdir()
            older = rp6()
            older["commit"] = "old1111"
            newer = rp6()
            newer["commit"] = "new2222"
            old_path = write_json(directory / "qualcommstock-old1111-1.json", older)
            new_path = write_json(directory / "qualcommstock-new2222-2.json", newer)
            # Ensure the newer report is unambiguously the latest by mtime.
            os.utime(old_path, (1000, 1000))
            os.utime(new_path, (2000, 2000))
            write_state(new_path, {"performance_mode": 2})
            # Hidden pull scratch and a non-report sidecar must not become rows.
            (directory / ".pull-1.json").write_text("{}", encoding="utf-8")
            stdout = io.StringIO()
            with contextlib.redirect_stdout(stdout):
                rc = testlab.main(["matrix", str(directory)])
            self.assertEqual(rc, 0)
            text = stdout.getvalue()
            self.assertEqual(text.count("| qualcommstock |"), 1)
            self.assertIn("new2222", text)
            self.assertNotIn("old1111", text)

    def test_matrix_cli_explicit_report_and_missing_path(self):
        stdout = io.StringIO()
        with contextlib.redirect_stdout(stdout):
            rc = testlab.main(
                ["matrix", str(RP6_FIXTURE)]
            )
        self.assertEqual(rc, 0)
        self.assertIn("| qualcommstock | 12 |", stdout.getvalue())
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            rc = testlab.main(["matrix", "/nonexistent/report.json"])
        self.assertEqual(rc, 2)
        self.assertIn("matrix input not found", stderr.getvalue())


def legacy_report() -> dict:
    report = rp6()
    for entry in report["results"]:
        entry.pop("metrics", None)
    return report


class LegacyReportTests(unittest.TestCase):
    def _run_main(self, argv: list[str]):
        stdout = io.StringIO()
        stderr = io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            rc = testlab.main(argv)
        return rc, stdout.getvalue(), stderr.getvalue()

    def test_rejudge_metrics_stripped_rp6_is_all_pass_with_one_warn(self):
        with tempfile.TemporaryDirectory() as td:
            report = legacy_report()
            total = len(report["results"])
            path = write_json(Path(td) / "release-report.json", report)
            rc, out, err = self._run_main(["rejudge", str(path)])
            self.assertEqual(rc, 0, err)
            lines = out.splitlines()
            warns = [line for line in lines if "legacy report" in line]
            expected = (
                f"WARN legacy report: {total}/{total} results have no metrics; "
                "budgets and tracked metrics not checked for them"
            )
            self.assertEqual(warns, [expected])
            self.assertEqual(out.count("WARN legacy report:"), 1)
            self.assertEqual(
                len([line for line in lines if line.startswith("PASS  ")]), total
            )
            self.assertNotIn("NEW-FAIL  ", out)
            self.assertIn(f"PASS={total}", lines[-1])
            self.assertEqual(err, "")

    def test_compare_metrics_stripped_rp6_against_baseline(self):
        with tempfile.TemporaryDirectory() as td:
            report = legacy_report()
            total = len(report["results"])
            path = write_json(Path(td) / "release-report.json", report)
            rc, out, err = self._run_main(
                [
                    "compare",
                    str(path),
                    "--baseline",
                    str(RP6_FIXTURE),
                ]
            )
            self.assertEqual(rc, 0, err)
            expected = (
                f"WARN legacy report: {total}/{total} results have no metrics; "
                "budgets and tracked metrics not checked for them"
            )
            self.assertEqual(out.count(expected), 1)
            self.assertEqual(out.count("PASS  "), total)
            self.assertNotIn("NEW-FAIL  ", out)

    def test_legacy_json_output_keeps_warn_on_stderr(self):
        with tempfile.TemporaryDirectory() as td:
            report = legacy_report()
            total = len(report["results"])
            path = write_json(Path(td) / "release-report.json", report)
            rc, out, err = self._run_main(["rejudge", str(path), "--json"])
            self.assertEqual(rc, 0)
            data = json.loads(out)
            self.assertEqual(len(data), total)
            self.assertTrue(all(item["verdict"] == "PASS" for item in data))
            expected = (
                f"WARN legacy report: {total}/{total} results have no metrics; "
                "budgets and tracked metrics not checked for them"
            )
            self.assertEqual(err.count(expected), 1)

    def test_one_legacy_result_skips_its_budgets_only(self):
        report = rp6()
        total = len(report["results"])
        row(report, "mem.leak_10k").pop("metrics", None)
        with tempfile.TemporaryDirectory() as td:
            path = write_json(Path(td) / "partial-legacy.json", report)
            rc, out, err = self._run_main(["rejudge", str(path)])
            self.assertEqual(rc, 0, err)
            expected = (
                f"WARN legacy report: 1/{total} results have no metrics; "
                "budgets and tracked metrics not checked for them"
            )
            self.assertEqual(out.count(expected), 1)
            self.assertIn("PASS  mem.leak_10k", out)
            self.assertEqual(out.count("PASS  "), total)

    def test_metrics_object_missing_budget_key_stays_new_fail(self):
        report = rp6()
        row(report, "mem.leak_10k")["metrics"] = {}
        with tempfile.TemporaryDirectory() as td:
            path = write_json(Path(td) / "missing-metric.json", report)
            rc, out, err = self._run_main(["rejudge", str(path)])
            self.assertEqual(rc, 1, err)
            self.assertIn("NEW-FAIL  mem.leak_10k", out)
            self.assertIn("rss_delta_mb missing", out)
            self.assertNotIn("WARN legacy report:", out)


    def test_matrix_marks_legacy_report(self):
        with tempfile.TemporaryDirectory() as td:
            path = write_json(Path(td) / "qualcommstock-abc-9.json", legacy_report())
            text = matrix_text(path)
            row_line = next(
                line for line in text.splitlines() if line.startswith("| qualcommstock |")
            )
            self.assertIn("real [legacy]", row_line)
            self.assertIn("PASS", row_line)


class CertifiedTests(unittest.TestCase):
    def test_default_certified_has_rp6_real_and_simulated(self):
        entries = testlab.load_certified()
        by_key = {entry["device_key"]: entry for entry in entries}
        self.assertIn("qualcommstock", by_key)
        self.assertIn("qualcommstock-sim", by_key)
        for key in ("qualcommstock", "qualcommstock-sim"):
            entry = by_key[key]
            self.assertEqual(entry["model"], "Retroid Pocket 6")
            self.assertEqual(entry["gpu"], "Adreno (TM) 740")
            self.assertEqual(
                entry["driver"], "Qualcomm Technologies Inc. Adreno Vulkan Driver"
            )
            self.assertEqual(entry["ram_gb"], "12")
            self.assertEqual(entry["owner"], "virizar")
            self.assertEqual(entry["perf_mode"], "high")
        self.assertIn("powervr", by_key)
        self.assertIn("powervr-sim", by_key)
        summary = testlab.validate_conformance_inputs()
        self.assertIn(f"{len(SCENARIOS)} scenarios", summary)
        self.assertIn(
            f"{len(testlab.load_host_known_with_local())} host-known", summary
        )
        self.assertIn(f"{len(entries)} certified device(s) valid", summary)

    def test_certified_validation_rejects_bad_rows(self):
        header = "\t".join(testlab.CERTIFIED_HEADER) + "\n"
        good = (
            "qualcommstock\tRetroid Pocket 6\tAdreno (TM) 740\tQualcomm driver\t12\t"
            "virizar\thigh\tnote\n"
        )
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "certified.tsv"
            path.write_text(header + good, encoding="utf-8")
            self.assertEqual(len(testlab.load_certified(path)), 1)
            contents = {
                "too few columns": header + "qualcommstock\tmodel\tgpu\n",
                "bad ram_gb": header + good.replace("\t12\t", "\ttwelve\t"),
                "zero ram_gb": header + good.replace("\t12\t", "\t0\t"),
                "empty owner": header + good.replace("\tvirizar\t", "\t\t"),
                "duplicate key": header + good + good,
                "whitespace key": header + good.replace("qualcommstock\t", "qual comm\t", 1),
                "software key llvmpipe": header + good.replace("qualcommstock\t", "llvmpipe\t", 1),
                "software key sim": header + good.replace("qualcommstock\t", "lavapipe-sim\t", 1),
            }
            for label, content in contents.items():
                with self.subTest(case=label):
                    path.write_text(content, encoding="utf-8")
                    with self.assertRaises(testlab.InputError):
                        testlab.load_certified(path)
            path.write_text(header, encoding="utf-8")
            with self.assertRaises(testlab.InputError):
                testlab.load_certified(path)
            missing = Path(td) / "missing.tsv"
            with self.assertRaises(testlab.InputError):
                testlab.load_certified(missing)

    def test_level0_inputs_step_validates_repo_certified_tsv(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td) / "repo"
            (repo / "tests" / "conformance" / "known").mkdir(parents=True)
            (repo / "tests" / "testlab").mkdir(parents=True)
            (repo / "tests" / "conformance" / "scenarios.toml").write_text(
                (CONFORMANCE / "scenarios.toml").read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            (repo / "tests" / "conformance" / "known" / "any.tsv").write_text(
                (CONFORMANCE / "known" / "any.tsv").read_text(encoding="utf-8"),
                encoding="utf-8",
            )
            (repo / "tests" / "testlab" / "host-known.tsv").write_text(
                "step\ttest_id\treason\tissue\n", encoding="utf-8"
            )
            certified = repo / "tests" / "testlab" / "certified.tsv"
            certified.write_text(
                "\t".join(testlab.CERTIFIED_HEADER) + "\n"
                "qualcommstock\tRP6\tAdreno\tDriver\tnotanumber\tvirizar\thigh\tnote\n",
                encoding="utf-8",
            )
            ctx = testlab.RunContext(level=0, repo=repo, log_dir=Path(td) / "logs")
            step = testlab.Step("conformance_inputs", (0, 1), "inputs")
            with self.assertRaises(testlab.InputError) as exc:
                testlab._inputs_step(step, Path(td) / "inputs.log", ctx)
            self.assertIn("ram_gb", str(exc.exception))


class DeviceHelpersTests(unittest.TestCase):
    def test_report_naming_and_baseline_lookup(self):
        self.assertEqual(
            testlab.device_report_name("qualcommstock", "c6b0c6f", "20261214-131500"),
            "qualcommstock-c6b0c6f-20261214-131500.json",
        )
        self.assertEqual(
            testlab.device_report_name("qualcommstock-sim", "abc1234", "20261214-131501"),
            "qualcommstock-sim-abc1234-20261214-131501.json",
        )
        report = rp6()
        with tempfile.TemporaryDirectory() as td:
            baselines = Path(td)
            report_path = baselines / "rp6-report.json"
            report_path.write_text(json.dumps(report), encoding="utf-8")
            info = testlab.report_info(report_path)
            self.assertEqual(
                testlab.baseline_path_for("qualcommstock", baselines),
                baselines / "qualcommstock.json",
            )
            key, path = testlab.device_baseline(info, baselines)
            self.assertEqual(key, "qualcommstock")
            self.assertIsNone(path)
            (baselines / "qualcommstock.json").write_text("{}", encoding="utf-8")
            key, path = testlab.device_baseline(info, baselines)
            self.assertEqual(path, baselines / "qualcommstock.json")
            simulated = rp6_sim()
            sim_path = baselines / "sim-report.json"
            sim_path.write_text(json.dumps(simulated), encoding="utf-8")
            sim_info = testlab.report_info(sim_path)
            self.assertEqual(sim_info["device_key"], "qualcommstock-sim")
            key, path = testlab.device_baseline(sim_info, baselines)
            self.assertEqual(key, "qualcommstock-sim")
            self.assertIsNone(path)
            (baselines / "qualcommstock-sim.json").write_text("{}", encoding="utf-8")
            key, path = testlab.device_baseline(sim_info, baselines)
            self.assertEqual(path, baselines / "qualcommstock-sim.json")
            desktop = desktop_report()
            desktop_path = baselines / "desktop-report.json"
            desktop_path.write_text(json.dumps(desktop), encoding="utf-8")
            desktop_info = testlab.report_info(desktop_path)
            self.assertTrue(desktop_info["is_desktop"])
            self.assertEqual(desktop_info["device_key"], "llvmpipe")
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.device_baseline(desktop_info, baselines)
            self.assertIn("cannot be used as device baselines", str(ctx.exception))
            with tempfile.TemporaryDirectory() as desktop_td:
                desktop_baselines = Path(desktop_td)
                (desktop_baselines / "llvmpipe.json").write_text(
                    json.dumps(desktop), encoding="utf-8"
                )
                self.assertEqual(
                    testlab.find_preflight_baseline(
                        str(desktop_baselines / "adb"),
                        "SER1",
                        False,
                        {"PATH": str(desktop_baselines)},
                        lambda cmd, **kw: completed(cmd, 0, "Retroid Pocket 6\n"),
                        baselines_dir=desktop_baselines,
                    ),
                    (None, None, None),
                )
            # A report without simulated=true never keys as -sim, even if it has shadow paths.
            shadow_only = rp6()
            shadow_only["results"][1]["path"] = "shadow"
            shadow_path = baselines / "shadow-report.json"
            shadow_path.write_text(json.dumps(shadow_only), encoding="utf-8")
            self.assertEqual(
                testlab.report_info(shadow_path)["device_key"], "qualcommstock"
            )

    def test_select_single_device(self):
        one = [{"serial": "SER1", "state": "device"}]
        self.assertEqual(testlab.select_single_device(one), "SER1")
        with self.assertRaises(testlab.EnvironmentProblem):
            testlab.select_single_device([{"serial": "SER1", "state": "offline"}])
        with self.assertRaises(testlab.InputError) as ctx:
            testlab.select_single_device(
                [{"serial": "A", "state": "device"}, {"serial": "B", "state": "device"}]
            )
        self.assertIn("multiple adb devices", str(ctx.exception))

    def test_adb_selection(self):
        from testlab import device
        from unittest.mock import Mock, patch
        run = Mock(return_value=Mock(returncode=0, stdout="List of devices attached\nother device\n"))
        with patch.object(device, "_adb_path", return_value="adb"):
            env = {"ANDROID_SERIAL": "selected"}
            self.assertEqual(device.resolve_device_serial("", env, run), "selected")
            self.assertEqual(device.resolve_device_serial("explicit", env, run), "explicit")
        run.assert_not_called()

    def test_resolve_device_serial_mock_adb(self):
        fake = completed(
            ["adb"],
            0,
            "List of devices attached\nSER1 device model:Retroid_Pocket_6\n",
        )
        with mock.patch.object(testlab.shutil, "which", return_value=FAKE_ADB):
            self.assertEqual(
                testlab.resolve_device_serial("SER9", {"PATH": FAKE_PATH}), "SER9"
            )
            self.assertEqual(
                testlab.resolve_device_serial(None, {"PATH": FAKE_PATH}, lambda cmd, **kw: fake),
                "SER1",
            )
        with mock.patch.object(testlab.shutil, "which", return_value=None):
            with self.assertRaises(testlab.EnvironmentProblem):
                testlab.resolve_device_serial("SER9", {"PATH": ""})
        with mock.patch.object(testlab.shutil, "which", return_value=FAKE_ADB):
            for exc in (
                subprocess.TimeoutExpired(["adb", "devices"], 20),
                OSError("adb exploded"),
            ):
                with self.subTest(exc=type(exc).__name__):
                    def boom(cmd, _exc=exc, **kwargs):
                        raise _exc
                    with self.assertRaises(testlab.EnvironmentProblem):
                        testlab.resolve_device_serial(None, {"PATH": FAKE_PATH}, boom)

    def test_device_shell_command_flags(self):
        standard = testlab.device_run_shell_command("", sim_mali=False, app_version="0.2.1", commit="abc1234")
        self.assertNotIn("DM_VK_FORCE_SHADOW", standard)
        self.assertIn("--out /data/local/tmp/testlab/report.json", standard)
        self.assertIn("LD_LIBRARY_PATH=.", standard)
        sim = testlab.device_run_shell_command("perf.", sim_mali=True, app_version="0.2.1", commit="abc1234")
        for flag in (
            "DM_VK_FORCE_SHADOW=1",
            "DM_VK_FORCE_BCN_FALLBACK=1",
            "DM_VK_FORCE_NO_NULL_DESC=1",
        ):
            self.assertIn(flag, sim)
        self.assertIn("--filter perf.", sim)
        self.assertIn("__TESTLAB_RC__=", sim)

    def test_format_device_run_points_to_source_and_logs(self):
        report = rp6()
        row(report, "mem.leak_10k")["metrics"]["rss_delta_mb"] = 5.1
        with tempfile.TemporaryDirectory() as td:
            path = write_json(Path(td) / "report.json", report)
            judged = testlab._judge_json(["judge-run", str(path)])
        text = testlab.format_device_run(
            judged,
            [Path("/repo/build/testlab/logs/device-1-run.log")],
            Path("/repo/build/testlab/reports/qualcommstock-abc-1.json"),
            "no baseline for qualcommstock; rejudged only",
            root=Path("/repo"),
        )
        lines = text.splitlines()
        failed = next(line for line in lines if line.startswith("NEW-FAIL  mem.leak_10k"))
        self.assertIn("source: crates/rt-vk-backend/src/diag/host/conformance/memory.rs:", failed)
        self.assertIn("logs: build/testlab/logs/device-1-run.log", lines)
        self.assertIn("report: build/testlab/reports/qualcommstock-abc-1.json", lines)
        self.assertIn("baseline: no baseline for qualcommstock; rejudged only", lines)
        self.assertTrue(lines[-1].startswith("counts: "))
        self.assertIn("NEW-FAIL=1", lines[-1])


class DeviceRunCliTests(unittest.TestCase):
    def _run_with_pull(self, *, pull_ok: bool, report: dict | None = None, extra_args=()):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            log_dir = base / "logs"
            report_dir = base / "reports"
            baselines = base / "baselines"
            calls: list[list[str]] = []

            def fake_run_logged(cmd, log_path, **kwargs):
                calls.append([str(x) for x in cmd])
                if "pull" in cmd:
                    if not pull_ok:
                        return completed(cmd, 1, "", "error: failed to pull\n")
                    destination = Path(cmd[-1])
                    destination.write_text(json.dumps(report or rp6()), encoding="utf-8")
                    return completed(cmd, 0, "1 file pulled\n")
                if any("--out" in str(part) for part in cmd):
                    return completed(cmd, 0, "__TESTLAB_RC__=0\n")
                return completed(cmd, 0, "ok\n")

            stderr = io.StringIO()
            with (
                mock.patch.object(testlab, "LOG_DIR", log_dir),
                mock.patch.object(testlab, "REPORT_DIR", report_dir),
                mock.patch.object(testlab, "DEFAULT_BASELINES_DIR", baselines),
                mock.patch.object(testlab, "timestamp_now", return_value="20261214-000000"),
                mock.patch.object(testlab, "short_commit", return_value="abc1234"),
                mock.patch.object(testlab.shutil, "which", return_value=FAKE_ADB),
                mock.patch.object(testlab, "resolve_device_serial", return_value="SER1"),
                mock.patch.object(
                    testlab,
                    "build_device_cli",
                    return_value=(True, base / "nxconformance", base / "libnxhost.so", "built"),
                ),
                mock.patch.object(testlab, "_run_logged", side_effect=fake_run_logged),
                contextlib.redirect_stderr(stderr),
            ):
                rc = testlab.main(["run", "--device", "SER1", *extra_args])
            return rc, stderr.getvalue(), calls

    def test_adb_pull_failure_exits_2(self):
        rc, stderr, _calls = self._run_with_pull(pull_ok=False)
        self.assertEqual(rc, 2, stderr)
        self.assertIn("adb pull", stderr)

    def test_sim_mali_report_without_simulated_result_exits_2(self):
        rc, stderr, _calls = self._run_with_pull(pull_ok=True, report=rp6(), extra_args=("--sim-mali",))
        self.assertEqual(rc, 2, stderr)
        self.assertIn("simulation flags did not reach the suite", stderr)

    def test_sim_mali_filter_without_simulated_result_checks_force_flags(self):
        filtered = rp6_sim()
        filtered["filter"] = "hal.probe"
        filtered["results"] = [
            row
            for row in filtered["results"]
            if row["id"] == "hal.probe"
        ]
        self.assertEqual([row["id"] for row in filtered["results"]], ["hal.probe"])
        rc, stderr, _calls = self._run_with_pull(
            pull_ok=True,
            report=filtered,
            extra_args=("--sim-mali", "--filter", "hal.probe"),
        )
        self.assertEqual(rc, 0, stderr)
        self.assertNotIn("simulation flags did not reach the suite", stderr)

    def test_sim_mali_filter_with_false_force_flags_exits_2(self):
        filtered = rp6()
        filtered["filter"] = "hal.probe"
        filtered["results"] = [
            row for row in filtered["results"] if row["id"] == "hal.probe"
        ]
        rc, stderr, _calls = self._run_with_pull(
            pull_ok=True,
            report=filtered,
            extra_args=("--sim-mali", "--filter", "hal.probe"),
        )
        self.assertEqual(rc, 2, stderr)
        self.assertIn("simulation flags did not reach the suite", stderr)

    def test_filter_with_save_baseline_exits_2_before_adb(self):
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            rc = testlab.main(
                ["run", "--device", "SER1", "--filter", "hal", "--save-baseline"]
            )
        self.assertEqual(rc, 2)
        self.assertIn("--filter and --save-baseline", stderr.getvalue())

    def test_cargo_output(self):
        from testlab import device
        from unittest.mock import patch, Mock
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            archive = repo / "cache/aarch64-linux-android/release-host/librt_host.a"
            archive.parent.mkdir(parents=True)
            archive.touch()
            with (patch.object(device, "find_android_sdk", return_value=(repo, repo)),
                  patch.object(device, "_find_executable", return_value="tool"),
                  patch.object(device, "_ndk_tool", return_value=archive),
                  patch.object(device, "_run_logged", side_effect=[Mock(returncode=0), Mock(returncode=1)]) as run):
                device.build_device_cli(repo, repo / "log", {"CARGO_TARGET_DIR": "cache"})
            self.assertIn(f"-DPN_RT_HOST_LIB={archive.as_posix()}", run.call_args.args[0])

    def test_missing_adb_exits_2_before_build(self):
        stderr = io.StringIO()
        with (
            mock.patch.object(testlab.shutil, "which", return_value=None),
            mock.patch.object(testlab, "_find_executable", return_value=None),
            mock.patch.object(testlab, "build_device_cli") as build_mock,
            contextlib.redirect_stderr(stderr),
        ):
            rc = testlab.main(["run", "--device", "SER1"])
        self.assertEqual(rc, 2)
        self.assertIn("adb not found", stderr.getvalue())
        build_mock.assert_not_called()


class BaselineVariantTests(unittest.TestCase):
    def _run(self, argv: list[str]):
        stdout = io.StringIO()
        stderr = io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            rc = testlab.main(argv)
        return rc, stdout.getvalue(), stderr.getvalue()

    def test_baseline_variants_are_built_in_code(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            baseline_path = base / "baseline.json"
            baseline_path.write_text(json.dumps(rp6()), encoding="utf-8")

            def write(name: str, report: dict) -> Path:
                path = base / name
                path.write_text(json.dumps(report), encoding="utf-8")
                return path

            budget = rp6()
            row(budget, "mem.leak_10k")["metrics"]["rss_delta_mb"] = 5.1
            rc, out, err = self._run(["rejudge", str(write("budget.json", budget))])
            self.assertEqual(rc, 1, err)
            self.assertIn("NEW-FAIL  mem.leak_10k", out)

            missing = rp6()
            del row(missing, "mem.leak_10k")["metrics"]["rss_delta_mb"]
            rc, out, err = self._run(["rejudge", str(write("missing.json", missing))])
            self.assertEqual(rc, 1, err)
            self.assertIn("rss_delta_mb missing", out)

            down = rp6()
            fps = row(down, "perf.soak")["metrics"]["fps_avg"]
            row(down, "perf.soak")["metrics"]["fps_avg"] = fps * 0.8
            rc, out, err = self._run(
                [
                    "compare",
                    str(write("fps-down.json", down)),
                    "--baseline",
                    str(baseline_path),
                ]
            )
            self.assertEqual(rc, 1, err)
            self.assertIn("REGRESSION  perf.soak", out)

            skipped = rp6()
            skipped_row = row(skipped, "tex.rgba_bcn")
            skipped_row["status"] = "SKIP"
            skipped_row["metrics"] = {}
            rc, out, err = self._run(
                [
                    "compare",
                    str(write("skip.json", skipped)),
                    "--baseline",
                    str(baseline_path),
                ]
            )
            self.assertEqual(rc, 1, err)
            self.assertIn("NEW-SKIP  tex.rgba_bcn", out)

            failed = rp6()
            row(failed, "rg.coalesce")["status"] = "FAIL"
            rc, out, err = self._run(["rejudge", str(write("device-fail.json", failed))])
            self.assertEqual(rc, 1, err)
            self.assertIn("NEW-FAIL  rg.coalesce", out)

            sim_path = write("sim.json", rp6_sim())
            rc, out, err = self._run(["rejudge", str(sim_path)])
            self.assertEqual(rc, 0, err)
            self.assertEqual(out.count("PASS  "), len(ESTABLISHED))
            self.assertEqual(testlab.report_info(sim_path)["device_key"], "qualcommstock-sim")

            legacy = rp6()
            for entry in legacy["results"]:
                entry.pop("metrics", None)
            rc, out, err = self._run(["rejudge", str(write("legacy.json", legacy))])
            self.assertEqual(rc, 0, err)
            self.assertIn("WARN legacy report", out)


class CommittedBaselineTests(unittest.TestCase):
    def test_committed_rp6_baselines_cover_registry_scenarios(self):
        registry = tomllib.loads((CONFORMANCE / "scenarios.toml").read_text(encoding="utf-8"))["scenario"]
        ids = testlab.scenario_ids(CONFORMANCE / "scenarios.toml")
        self.assertTrue(ids)
        # A scenario marked `new = true` may be absent from a baseline; the others must be there.
        required = [sid for sid in ids if not registry[sid].get("new", False)]
        for key in ("qualcommstock", "qualcommstock-sim"):
            report = json.loads((BASELINES / f"{key}.json").read_text(encoding="utf-8"))
            actual = [entry["id"] for entry in report["results"]]
            self.assertEqual(actual, [sid for sid in ids if sid in actual], key)
            self.assertLessEqual(set(required), set(actual), key)


if __name__ == "__main__":
    unittest.main()
