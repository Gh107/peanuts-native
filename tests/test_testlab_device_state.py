"""Tests for device state capture, sidecars and state-gated regressions."""

from __future__ import annotations

import contextlib
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SCRIPTS = REPO / "scripts"
CONFORMANCE = REPO / "tests" / "conformance"
BASELINES = CONFORMANCE / "baselines"
FIXTURES = REPO / "tests" / "testlab" / "fixtures"
RP6_FIXTURE = FIXTURES / "rp6-legacy-baseline-0.2.1.json"
RP6_SIM_FIXTURE = FIXTURES / "rp6-legacy-baseline-0.2.1-sim.json"
sys.path.insert(0, str(SCRIPTS))
import testlab  # noqa: E402

SCENARIOS = testlab.scenario_ids(CONFORMANCE / "scenarios.toml")


def completed(cmd, rc=0, out="", err=""):
    return subprocess.CompletedProcess(cmd, rc, out, err)


def rp6() -> dict:
    return json.loads(RP6_FIXTURE.read_text(encoding="utf-8"))


def rp6_sim() -> dict:
    return json.loads(RP6_SIM_FIXTURE.read_text(encoding="utf-8"))


def row(report: dict, sid: str) -> dict:
    return next(r for r in report["results"] if r["id"] == sid)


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


class DeviceStateParsingTests(unittest.TestCase):
    def test_parse_performance_mode(self):
        self.assertEqual(testlab.parse_performance_mode("2\n"), 2)
        self.assertEqual(testlab.parse_performance_mode(" 0 "), 0)
        self.assertIsNone(testlab.parse_performance_mode("null\n"))
        self.assertIsNone(testlab.parse_performance_mode(""))

    def test_dock_power(self):
        from testlab.state import parse_battery_state
        state = parse_battery_state("USB powered: false\nDock powered: true\nstatus: 3")
        self.assertIs(state["powered"], True)
        self.assertIs(state["charging"], False)

    def test_parse_battery_state(self):
        parsed = testlab.parse_battery_state(BATTERY_TEXT)
        self.assertEqual(parsed["battery_level"], 80)
        self.assertEqual(parsed["battery_temp_c"], 25.0)
        self.assertFalse(parsed["charging"])  # status=3 is DISCHARGING
        self.assertTrue(parsed["powered"])  # USB powered is recorded separately
        unplugged = testlab.parse_battery_state(
            "  AC powered: false\n  USB powered: false\n  Wireless powered: false\n"
            "  status: 3\n  level: 55\n  temperature: 310\n"
        )
        self.assertEqual(unplugged["battery_level"], 55)
        self.assertFalse(unplugged["charging"])
        self.assertFalse(unplugged["powered"])
        charging_status = testlab.parse_battery_state("  status: 2\n  level: 50\n")
        self.assertTrue(charging_status["charging"])
        self.assertIsNone(charging_status["powered"])
        full_status = testlab.parse_battery_state("  status: 5\n  AC powered: true\n")
        self.assertTrue(full_status["charging"])
        self.assertTrue(full_status["powered"])
        empty = testlab.parse_battery_state("")
        self.assertIsNone(empty["battery_level"])
        self.assertIsNone(empty["charging"])
        self.assertIsNone(empty["powered"])
        self.assertIsNone(empty["battery_temp_c"])

    def test_battery_scale(self):
        from testlab.state import parse_battery_state
        self.assertEqual(parse_battery_state("level: 150\nscale: 200")["battery_level"], 75)
        self.assertIsNone(parse_battery_state("scale: 0\nlevel: 5")["battery_level"])

    def test_parse_thermal_status_and_screen(self):
        self.assertEqual(testlab.parse_thermal_status("Thermal Status: 0\n"), 0)
        self.assertEqual(testlab.parse_thermal_status("Thermal Status: 3\n"), 3)
        self.assertIsNone(testlab.parse_thermal_status("no thermals\n"))
        self.assertTrue(testlab.parse_screen_on("mWakefulness=Awake\n"))
        self.assertFalse(testlab.parse_screen_on("mWakefulness=Asleep\n"))
        self.assertTrue(testlab.parse_screen_on("mInteractive=true\n"))
        self.assertFalse(testlab.parse_screen_on("mInteractive=false\n"))
        self.assertIsNone(testlab.parse_screen_on(""))

    def test_capture_device_state_mocked_adb(self):
        calls = []

        def fake_run(cmd, **kwargs):
            calls.append(list(cmd))
            tail = cmd[-2:] if len(cmd) >= 2 else []
            if "performance_mode" in cmd:
                return completed(cmd, 0, "2\n")
            if "battery" in cmd:
                return completed(cmd, 0, BATTERY_TEXT)
            if "thermalservice" in cmd:
                return completed(cmd, 0, "Thermal Status: 1\n")
            if "power" in cmd:
                return completed(cmd, 0, "mWakefulness=Awake\n")
            self.fail(f"unexpected adb command {cmd!r} {tail}")

        adb = str(Path("fake-bin") / ("adb.cmd" if os.name == "nt" else "adb"))
        state = testlab.capture_device_state(
            adb, "SER1", {"PATH": str(Path("fake-bin"))}, fake_run
        )
        self.assertEqual(state["format"], testlab.STATE_SCHEMA)
        self.assertEqual(state["performance_mode"], 2)
        self.assertEqual(state["battery_level"], 80)
        self.assertFalse(state["charging"])
        self.assertTrue(state["powered"])
        self.assertEqual(state["battery_temp_c"], 25.0)
        self.assertEqual(state["thermal_status"], 1)
        self.assertTrue(state["screen_on"])
        self.assertEqual(len(calls), 4)
        for cmd in calls:
            self.assertEqual(cmd[:5], [adb, "-s", "SER1", "shell", cmd[4]])
        self.assertNotIn("serial", state)

    def test_capture_device_state_tolerates_adb_errors(self):
        state = testlab.capture_device_state(
            str(Path("fake-bin") / "adb"),
            "SER1",
            {},
            lambda cmd, **kw: completed(cmd, 1, "", "error"),
        )
        self.assertIsNone(state["performance_mode"])
        self.assertIsNone(state["charging"])
        self.assertIsNone(state["powered"])
        self.assertIsNone(state["thermal_status"])
        self.assertIsNone(state["screen_on"])

    def test_state_sidecar_path_write_and_load(self):
        with tempfile.TemporaryDirectory() as td:
            report_path = Path(td) / "qualcommstock-abc-1.json"
            state = {
                "format": testlab.STATE_SCHEMA,
                "performance_mode": 2,
                "charging": True,
                "battery_level": 80,
            }
            write_json(report_path, rp6())
            sidecar = write_state(report_path, state)
            self.assertEqual(sidecar, Path(str(report_path) + ".state.json"))
            self.assertEqual(testlab.report_info(report_path)["state"], state)
            self.assertIsNone(testlab.report_info(write_json(Path(td) / "missing.json", rp6()))["state"])
            bad = write_json(Path(td) / "bad.json", rp6())
            (Path(str(bad) + ".state.json")).write_text("{broken", encoding="utf-8")
            with self.assertRaises(testlab.InputError):
                testlab.report_info(bad)


    def test_doctor_shows_device_state(self):
        with tempfile.TemporaryDirectory() as td:
            bindir = Path(td) / "bin"
            bindir.mkdir()
            adb = bindir / ("adb.cmd" if os.name == "nt" else "adb")
            adb.write_text("stub\n", encoding="utf-8")
            adb.chmod(0o755)

            def fake_run(cmd, **kwargs):
                if len(cmd) >= 2 and cmd[1] == "version":
                    return completed(cmd, 0, "Android Debug Bridge version 1.0.41\n")
                if len(cmd) >= 3 and cmd[1] == "devices":
                    return completed(
                        cmd,
                        0,
                        "List of devices attached\n"
                        "SER1 device model:Retroid_Pocket_6 transport_id:10\n",
                    )
                if "getprop" in cmd:
                    return completed(cmd, 0, "Retroid Pocket 6\n")
                if "performance_mode" in cmd:
                    return completed(cmd, 0, "2\n")
                if "battery" in cmd:
                    return completed(cmd, 0, BATTERY_TEXT)
                if "thermalservice" in cmd:
                    return completed(cmd, 0, "Thermal Status: 0\n")
                if "power" in cmd:
                    return completed(cmd, 0, "mWakefulness=Asleep\n")
                return completed(cmd, 1)

            cap = testlab.adb_capability({"PATH": str(bindir)}, fake_run)
            self.assertEqual(cap.status, "OK")
            self.assertIn("state:", cap.detail)
            self.assertIn("perf_mode=2", cap.detail)
            self.assertIn("battery=80%", cap.detail)
            self.assertIn("charging=no", cap.detail)
            self.assertIn("powered=yes", cap.detail)
            self.assertIn("temp=25.0C", cap.detail)
            self.assertIn("thermal=0", cap.detail)
            self.assertIn("screen=off", cap.detail)


class CompareStateTests(unittest.TestCase):
    def _run_compare(self, report_path: Path, baseline_path: Path | None, *extra):
        stdout = io.StringIO()
        stderr = io.StringIO()
        args = ["compare", str(report_path)]
        if baseline_path is not None:
            args += ["--baseline", str(baseline_path)]
        args += list(extra)
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            rc = testlab.main(args)
        return rc, stdout.getvalue(), stderr.getvalue()

    def test_state_mismatch_turns_regression_into_regression_q_exit_2(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td) / "base.json"
            current = Path(td) / "current.json"
            baseline = rp6()
            write_json(base, baseline)
            write_state(base, {"performance_mode": 2, "charging": True})
            changed = rp6()
            row(changed, "perf.soak")["metrics"]["fps_avg"] = 100.176
            write_json(current, changed)
            write_state(current, {"performance_mode": 0, "charging": True})
            rc, out, err = self._run_compare(current, base)
            self.assertEqual(rc, 2, err)
            warn_lines = [line for line in out.splitlines() if line.startswith("WARN")]
            self.assertEqual(len(warn_lines), 1)
            self.assertIn("performance_mode baseline=2 current=0", warn_lines[0])
            self.assertIn("REGRESSION?  perf.soak", out)
            self.assertIn("device state differs from baseline", out)
            self.assertIn("rerun in the same state or re-baseline", out)
            self.assertIn("REGRESSION?=1", out.splitlines()[-1])
            self.assertEqual(err, "")

    def test_state_mismatch_charging_warns_but_keeps_regression_exit_1(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td) / "base.json"
            current = Path(td) / "current.json"
            write_json(base, rp6())
            write_state(base, {"performance_mode": 2, "charging": True})
            changed = rp6()
            row(changed, "perf.soak")["metrics"]["fps_avg"] = 100.176
            write_json(current, changed)
            write_state(current, {"performance_mode": 2, "charging": False})
            rc, out, err = self._run_compare(current, base, "--json")
            self.assertEqual(rc, 1, err)
            data = json.loads(out)
            verdicts = {item["id"]: item["verdict"] for item in data}
            self.assertEqual(verdicts["perf.soak"], "REGRESSION")
            self.assertIn("WARN", err)
            self.assertIn("charging baseline=true current=false", err)

    def test_state_mismatch_without_regression_warns_but_exits_0(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td) / "base.json"
            current = Path(td) / "current.json"
            write_json(base, rp6())
            write_state(base, {"performance_mode": 2, "charging": True})
            write_json(current, rp6())
            write_state(current, {"performance_mode": 0, "charging": True})
            rc, out, err = self._run_compare(current, base)
            self.assertEqual(rc, 0, err)
            self.assertIn("WARN  device state differs from baseline", out)
            self.assertIn("performance_mode baseline=2 current=0", out)
            self.assertNotIn("REGRESSION?  perf.soak", out)

    def test_same_state_regression_stays_exit_1(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td) / "base.json"
            current = Path(td) / "current.json"
            write_json(base, rp6())
            write_state(base, {"performance_mode": 2, "charging": True})
            changed = rp6()
            row(changed, "perf.soak")["metrics"]["fps_avg"] = 100.176
            write_json(current, changed)
            write_state(current, {"performance_mode": 2, "charging": True})
            rc, out, err = self._run_compare(current, base)
            self.assertEqual(rc, 1, err)
            self.assertNotIn("WARN", out)
            self.assertIn("REGRESSION  perf.soak", out)
            self.assertNotIn("REGRESSION?  perf.soak", out)

    def test_no_sidecars_keeps_old_behavior(self):
        with tempfile.TemporaryDirectory() as td:
            base = write_json(Path(td) / "base.json", rp6())
            changed = rp6()
            base_fps = row(changed, "perf.soak")["metrics"]["fps_avg"]
            row(changed, "perf.soak")["metrics"]["fps_avg"] = base_fps * 0.8
            current = write_json(Path(td) / "current.json", changed)
            rc, out, err = self._run_compare(current, base)
        self.assertEqual(rc, 1, err)
        self.assertNotIn("WARN", out)
        self.assertIn("REGRESSION  perf.soak", out)

    def test_budget_failure_with_state_mismatch_stays_new_fail_exit_1(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td) / "base.json"
            current = Path(td) / "current.json"
            write_json(base, rp6())
            write_state(base, {"performance_mode": 2, "charging": True})
            changed = rp6()
            row(changed, "perf.soak")["metrics"]["fps_avg"] = 100.176
            row(changed, "perf.soak")["metrics"]["slope_rss_mb"] = 3.0
            write_json(current, changed)
            write_state(current, {"performance_mode": 0, "charging": True})
            rc, out, err = self._run_compare(current, base)
            self.assertEqual(rc, 1, err)
            self.assertIn("NEW-FAIL  perf.soak", out)
            self.assertIn("slope_rss_mb=3.00 > max 2.0", out)
            self.assertNotIn("REGRESSION?  perf.soak", out)

    def test_thermal_throttled_compare_turns_regression_into_regression_q(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td) / "base.json"
            current = Path(td) / "current.json"
            write_json(base, rp6())
            write_state(base, {"performance_mode": 2, "charging": True, "thermal_status": 0})
            changed = rp6()
            row(changed, "perf.soak")["metrics"]["fps_avg"] = 100.176
            write_json(current, changed)
            write_state(
                current,
                {
                    "performance_mode": 2,
                    "charging": True,
                    "thermal_status": 1,
                },
            )
            rc, out, err = self._run_compare(current, base)
            self.assertEqual(rc, 2, err)
            self.assertIn("REGRESSION?  perf.soak", out)
            self.assertIn("device was thermally throttled", out)
            self.assertNotIn("WARN  device state", out)

    def test_end_state_thermal_throttle_is_detected(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td) / "base.json"
            current = Path(td) / "current.json"
            write_json(base, rp6())
            write_state(base, {"performance_mode": 2, "charging": True, "thermal_status": 0})
            changed = rp6()
            row(changed, "perf.soak")["metrics"]["fps_avg"] = 100.176
            write_json(current, changed)
            write_state(
                current,
                {
                    "performance_mode": 2,
                    "charging": True,
                    "thermal_status": 0,
                    "end_state": {"thermal_status": 2},
                },
            )
            rc, out, _err = self._run_compare(current, base)
            self.assertEqual(rc, 2)
            self.assertIn("device was thermally throttled", out)


if __name__ == "__main__":
    unittest.main()
