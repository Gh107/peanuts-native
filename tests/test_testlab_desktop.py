"""Tests for testlab level 2: the desktop-host correctness lane (lavapipe, MoltenVK)."""

from __future__ import annotations

import contextlib
import io
import json
import os
import platform
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[1]
SCRIPTS = REPO / "scripts"
sys.path.insert(0, str(SCRIPTS))
import testlab  # noqa: E402

FAKE_CARGO = str(Path("fake-bin") / "cargo")


def completed(cmd, rc=0, out="", err=""):
    return subprocess.CompletedProcess(cmd, rc, out, err)


def desktop_exe_name() -> str:
    return "desktop-host.exe" if os.name == "nt" else "desktop-host"


def ensure_desktop_binary() -> Path:
    env = dict(os.environ)
    cargo = testlab._find_executable("cargo", env)
    if not cargo:
        raise AssertionError("cargo not found on PATH")
    proc = subprocess.run(
        [
            cargo,
            "build",
            "--locked",
            "--manifest-path",
            "crates/Cargo.toml",
            "-p",
            "desktop-host",
        ],
        cwd=REPO,
        env=env,
        capture_output=True,
        text=True,
        timeout=1800,
    )
    if proc.returncode != 0:
        raise AssertionError(
            "cargo build desktop-host failed: "
            + ((proc.stderr or "") + (proc.stdout or "")).strip()[-800:]
        )
    binary = testlab.target_dir(REPO, env) / "debug" / desktop_exe_name()
    if not binary.is_file():
        raise AssertionError(f"desktop-host binary not found at {binary}")
    return binary


def desktop_report(status="PASS") -> dict:
    rows = [
        {"id": "hal.probe", "status": "PASS", "path": "native", "detail": "backend=GenericFallback"},
        {"id": "hal.adaptive", "status": "PASS", "path": "native", "detail": "tier=high"},
        {
            "id": "mem.alias",
            "status": "PASS-FALLBACK",
            "path": "shadow",
            "detail": "mode=shadow_pool",
        },
    ]
    if status == "FAIL":
        rows[2]["status"] = "FAIL"
        rows[2]["detail"] = "mode=shadow_pool pass1_ok=0 pass2_ok=1"
    return {
        "format": "peanuts-conformance/2",
        "platform": "desktop",
        "arch": "x86_64",
        "vulkan_impl": "software:llvmpipe",
        "device": {"gpu_renderer": "llvmpipe (LLVM 20.1.2, 256 bits)", "driver_name": "llvmpipe"},
        "results": rows,
    }


class DesktopLevelTests(unittest.TestCase):
    def _run_level2(
        self,
        *,
        report_data: dict | None = None,
        run_rc: int = 0,
        run_stderr: str = "",
        build_rc: int = 0,
        cargo_present: bool = True,
        icd_present: bool = True,
        relative_cwd: bool = False,
        run_timeout: bool = False,
        extra_args=(),
        env: dict[str, str] | None = None,
    ):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            repo = base / "repo"
            report_dir = repo / "build" / "testlab" / "reports"
            log_dir = repo / "build" / "testlab" / "logs"
            judge = testlab.ensure_judge_binary()
            binary = repo / "crates" / "target" / "debug" / desktop_exe_name()
            binary.parent.mkdir(parents=True)
            binary.write_text("stub\n", encoding="utf-8")
            icd = base / "lvp_icd.json"
            if icd_present:
                icd.write_text("{}\n", encoding="utf-8")
            recorded: dict[str, object] = {"build_cmds": [], "run_cmds": [], "envs": []}

            def fake_run_logged(cmd, log_path, **kwargs):
                recorded["build_cmds"].append([str(part) for part in cmd])
                recorded["envs"].append(dict(kwargs.get("env") or {}))
                return completed(cmd, build_rc, "", "build failed\n" if build_rc else "")

            def fake_run_capture(cmd, *, env=None, cwd=None, timeout=None, text=True):
                rendered = [str(part) for part in cmd]
                recorded["run_cmds"].append(rendered)
                recorded["envs"].append(dict(env or {}))
                if run_timeout:
                    raise subprocess.TimeoutExpired(rendered, timeout or 600)
                if report_data is not None and "--out" in rendered:
                    out = Path(rendered[rendered.index("--out") + 1])
                    out.parent.mkdir(parents=True, exist_ok=True)
                    out.write_text(json.dumps(report_data), encoding="utf-8")
                return completed(cmd, run_rc, "desktop-host log\n", run_stderr)

            argv = ["run", "--level", "2", *extra_args]
            if "--icd" not in extra_args:
                argv += ["--icd", str(icd)]
            stdout = io.StringIO()
            stderr = io.StringIO()
            env_patch = {"TESTLAB_ICD": ""}
            if env is not None:
                env_patch = env
            previous_cwd = os.getcwd()
            if relative_cwd:
                os.chdir(base)
            with (
                mock.patch.dict(os.environ, env_patch, clear=False),
                mock.patch.object(testlab, "REPO", repo),
                mock.patch.object(testlab, "ensure_judge_binary", return_value=judge),
                mock.patch.object(testlab, "REPORT_DIR", report_dir),
                mock.patch.object(testlab, "LOG_DIR", log_dir),
                mock.patch.object(
                    testlab, "timestamp_now", return_value="20261214-000000"
                ),
                mock.patch.object(testlab, "short_commit", return_value="abc1234"),
                mock.patch.object(
                    testlab,
                    "_find_executable",
                    side_effect=lambda name, _env: (
                        FAKE_CARGO if cargo_present and name == "cargo" else None
                    ),
                ),
                mock.patch.object(testlab, "_run_logged", side_effect=fake_run_logged),
                mock.patch.object(testlab, "_run_capture", side_effect=fake_run_capture),
                contextlib.redirect_stdout(stdout),
                contextlib.redirect_stderr(stderr),
            ):
                # The fake binary lives in repo/crates/target; the caller's
                # CARGO_TARGET_DIR must not move where the lane looks for it.
                os.environ.pop("CARGO_TARGET_DIR", None)
                rc = testlab.main(argv)
            os.chdir(previous_cwd)
            reports = sorted(report_dir.glob("*.json")) if report_dir.is_dir() else []
            return (
                rc,
                stdout.getvalue(),
                stderr.getvalue(),
                recorded,
                reports,
                icd,
            )

    def test_desktop_driver(self):
        from testlab import desktop
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            icd = root / "driver.json"
            icd.write_text("{}", encoding="utf-8")
            with (mock.patch.dict(os.environ, VK_DRIVER_FILES="other.json"),
                  mock.patch.multiple(desktop, LOG_DIR=root, REPORT_DIR=root),
                  mock.patch.object(desktop, "preflight_desktop", return_value=("cargo", icd)),
                  mock.patch.object(desktop, "_run_logged", side_effect=InterruptedError) as build,
                  self.assertRaises(InterruptedError)):
                desktop.cmd_run_desktop(mock.Mock())
            self.assertEqual(build.call_args.kwargs["env"]["VK_DRIVER_FILES"], str(icd))

    def test_level2_builds_and_runs_desktop_host_with_lavapipe_icd(self):
        report = desktop_report()
        rc, out, err, recorded, reports, icd = self._run_level2(
            report_data=report
        )
        self.assertEqual(rc, 0, err)
        self.assertEqual(
            recorded["build_cmds"][0],
            [
                FAKE_CARGO,
                "build",
                "--locked",
                "--manifest-path",
                "crates/Cargo.toml",
                "-p",
                "desktop-host",
                "--features",
                "native-replay",
            ],
        )
        run_cmd = recorded["run_cmds"][0]
        self.assertTrue(run_cmd[0].endswith(desktop_exe_name()))
        self.assertIn("--out", run_cmd)
        self.assertNotIn("--filter", run_cmd)
        self.assertEqual(len(reports), 1)
        self.assertEqual(reports[0].name, "desktop-abc1234-20261214-000000.json")
        for env in recorded["envs"]:
            self.assertEqual(Path(env["VK_ICD_FILENAMES"]), icd.resolve())
        self.assertIn("PASS  hal.probe", out)
        self.assertIn("PASS  mem.alias", out)
        self.assertIn("report: build/testlab/reports/desktop-abc1234-20261214-000000.json", out)
        passed = len(report["results"])
        self.assertEqual(
            out.splitlines()[-1],
            f"counts: NEW-FAIL=0 KNOWN=0 FIXED=0 PASS={passed}",
        )

    def test_level2_exits_with_desktop_host_failure_code(self):
        report = desktop_report("FAIL")
        rc, out, err, _recorded, _reports, _icd = self._run_level2(
            report_data=report, run_rc=1
        )
        self.assertEqual(rc, 1, err)
        self.assertIn("NEW-FAIL  mem.alias", out)
        passed = sum(
            row["status"] in ("PASS", "PASS-FALLBACK") for row in report["results"]
        )
        failed = len(report["results"]) - passed
        self.assertEqual(
            out.splitlines()[-1],
            f"counts: NEW-FAIL={failed} KNOWN=0 FIXED=0 PASS={passed}",
        )

    def test_level2_exits_1_when_rc_is_0_but_verdicts_have_new_fail(self):
        report = desktop_report("FAIL")
        rc, out, err, _recorded, _reports, _icd = self._run_level2(
            report_data=report, run_rc=0
        )
        self.assertEqual(rc, 1, err)
        self.assertIn("NEW-FAIL  mem.alias", out)
        self.assertIn("desktop-host exited 0 but reported NEW-FAIL", err)
        self.assertIn("mem.alias", err)
        passed = sum(
            row["status"] in ("PASS", "PASS-FALLBACK") for row in report["results"]
        )
        failed = len(report["results"]) - passed
        self.assertEqual(
            out.splitlines()[-1],
            f"counts: NEW-FAIL={failed} KNOWN=0 FIXED=0 PASS={passed}",
        )

    def test_manifest_errors(self):
        from testlab import desktop
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "broken.json"
            path.write_text("{", encoding="utf-8")
            with self.assertRaisesRegex(desktop.InputError, "broken.json"):
                desktop.non_portability_manifest(path, Path(tmp) / "out")

    def test_skip_fails_even_with_zero_exit(self):
        report = desktop_report()
        report["results"][0]["status"] = "SKIP"
        rc, out, err, *_ = self._run_level2(report_data=report)
        self.assertEqual(rc, 1)
        self.assertIn("NEW-FAIL  hal.probe  SKIP path=native", out)
        self.assertIn("NEW-FAIL (hal.probe)", err)

    def test_nonzero_exit_with_passing_rows_keeps_process_failure(self):
        rc, out, _, *_ = self._run_level2(report_data=desktop_report(), run_rc=2, run_stderr="first\nlast\n")
        self.assertEqual(rc, 2)
        self.assertIn("NEW-FAIL  desktop_run  desktop-host exited 2: last", out)

    def test_level2_exits_2_when_desktop_host_writes_no_report(self):
        rc, out, err, _recorded, _reports, _icd = self._run_level2(
            report_data=None,
            run_rc=2,
            run_stderr="desktop-host: filter 'nope' matched no scenario\n",
        )
        self.assertEqual(rc, 2)
        self.assertNotEqual(err, "")
        self.assertIn("NEW-FAIL  desktop_run", out)
        self.assertIn("desktop-host exited 2 without a report", out)
        self.assertIn("desktop-host: filter 'nope' matched no scenario", out)
        self.assertIn("desktop-host exited 2", err)

    def test_level2_maps_a_desktop_host_crash_to_shell_exit_code(self):
        rc, out, _err, _recorded, _reports, _icd = self._run_level2(
            report_data=None, run_rc=-11, run_stderr="Segmentation fault\n"
        )
        self.assertEqual(rc, 139)
        self.assertIn("desktop-host exited 139", out)

    def test_level2_missing_icd_exits_2_before_build(self):
        rc, out, err, recorded, _reports, _icd = self._run_level2(
            report_data=desktop_report(), icd_present=False
        )
        self.assertEqual(rc, 2)
        self.assertRegex(err, r"(lavapipe|MoltenVK) ICD not found")
        self.assertIn("--icd", err)
        self.assertEqual(recorded["build_cmds"], [])
        self.assertEqual(out, "")

    def test_level2_missing_cargo_exits_2_before_build(self):
        rc, out, err, recorded, _reports, _icd = self._run_level2(
            report_data=desktop_report(), cargo_present=False
        )
        self.assertEqual(rc, 2)
        self.assertIn("level 2 needs cargo", err)
        self.assertEqual(recorded["build_cmds"], [])
        self.assertEqual(out, "")

    def test_level2_refuses_save_baseline(self):
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            rc = testlab.main(["run", "--level", "2", "--save-baseline"])
        self.assertEqual(rc, 2)
        self.assertIn("--save-baseline requires --device", stderr.getvalue())
        self.assertIn("desktop runs are correctness-only", stderr.getvalue())

    def test_level2_build_failure_is_reported_as_new_fail(self):
        rc, out, _err, recorded, _reports, _icd = self._run_level2(
            report_data=desktop_report(), build_rc=101
        )
        self.assertEqual(rc, 1)
        self.assertIn("NEW-FAIL  desktop_build", out)
        self.assertEqual(recorded["run_cmds"], [])

    def test_level2_icd_path_from_environment(self):
        with tempfile.TemporaryDirectory() as td:
            icd = Path(td) / "custom_lvp.json"
            icd.write_text("{}\n", encoding="utf-8")
            rc, _out, err, recorded, _reports, _icd = self._run_level2(
                report_data=desktop_report(),
                env={"TESTLAB_ICD": str(icd)},
                extra_args=("--icd", ""),
            )
        self.assertEqual(rc, 0, err)
        self.assertEqual(Path(recorded["envs"][0]["VK_ICD_FILENAMES"]), icd.resolve())

    def test_level2_relative_icd_is_resolved_against_the_callers_cwd(self):
        rc, _out, err, recorded, _reports, icd = self._run_level2(
            report_data=desktop_report(),
            relative_cwd=True,
            extra_args=("--icd", "lvp_icd.json"),
        )
        self.assertEqual(rc, 0, err)
        for env in recorded["envs"]:
            self.assertEqual(env.get("VK_ICD_FILENAMES"), str(icd.resolve()))

    def test_level2_explicit_empty_filter_reaches_desktop_host(self):
        rc, out, err, recorded, _reports, _icd = self._run_level2(
            report_data=None,
            run_rc=2,
            run_stderr="desktop-host: --filter is empty; pass a scenario id or prefix\n",
            extra_args=("--filter", ""),
        )
        run_cmd = recorded["run_cmds"][0]
        self.assertIn("--filter", run_cmd)
        self.assertEqual(run_cmd[run_cmd.index("--filter") + 1], "")
        self.assertEqual(rc, 2)
        self.assertIn("desktop-host: --filter is empty", err)
        self.assertIn("desktop-host: --filter is empty", out)

    def test_level2_timeout_is_a_desktop_run_verdict_not_a_traceback(self):
        rc, out, err, recorded, _reports, _icd = self._run_level2(
            report_data=desktop_report(), run_timeout=True
        )
        self.assertEqual(rc, 1)
        self.assertEqual(len(recorded["run_cmds"]), 1)
        self.assertIn("NEW-FAIL  desktop_run", out)
        self.assertIn("desktop-host timed out", out)
        self.assertIn("testlab: desktop-host timed out", err)
        self.assertNotIn("Traceback", err)


class MoltenVKManifestTests(unittest.TestCase):
    def test_portability_manifest_is_copied_without_the_flag(self):
        from testlab import desktop

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            icd_dir = root / "etc" / "vulkan" / "icd.d"
            icd_dir.mkdir(parents=True)
            (root / "lib").mkdir()
            (root / "lib" / "libMoltenVK.dylib").write_bytes(b"")
            src = icd_dir / "MoltenVK_icd.json"
            src.write_text(
                json.dumps(
                    {
                        "file_format_version": "1.0.0",
                        "ICD": {
                            "library_path": "../../../lib/libMoltenVK.dylib",
                            "api_version": "1.4.0",
                            "is_portability_driver": True,
                        },
                    }
                ),
                encoding="utf-8",
            )
            out = desktop.non_portability_manifest(src, root / "out")
            self.assertEqual(out, root / "out" / "MoltenVK_icd.json")
            icd = json.loads(out.read_text(encoding="utf-8"))["ICD"]
            self.assertIs(icd["is_portability_driver"], False)
            self.assertEqual(
                Path(icd["library_path"]), (root / "lib" / "libMoltenVK.dylib").resolve()
            )
            self.assertEqual(icd["api_version"], "1.4.0")

    def test_other_manifests_pass_through(self):
        from testlab import desktop

        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "lvp_icd.json"
            src.write_text(
                json.dumps({"ICD": {"library_path": "/usr/lib/libvulkan_lvp.so"}}),
                encoding="utf-8",
            )
            self.assertEqual(desktop.non_portability_manifest(src, Path(tmp) / "out"), src)
            self.assertFalse((Path(tmp) / "out").exists())

    def test_default_icd_by_platform(self):
        from testlab import desktop

        self.assertEqual(desktop.default_icd("linux"), desktop.DEFAULT_ICD)
        self.assertIn(desktop.default_icd("darwin"), desktop.DEFAULT_ICD_MACOS)


class FormatHostRunTests(unittest.TestCase):
    def test_build_failure_survives_unavailable_judge(self):
        verdict = testlab.HostVerdict("NEW-FAIL", "desktop_build", "cargo build failed")
        with mock.patch.object(testlab, "ensure_judge_binary", side_effect=testlab.InputError("no cargo")):
            text = testlab.format_host_run([verdict], [Path("build.log")])
        self.assertIn("NEW-FAIL  desktop_build  cargo build failed", text)
        self.assertIn("build.log", text)
        self.assertIn("no cargo", text)


    def test_report_line_is_optional_and_displayed_relative_to_root(self):
        verdicts = [testlab.HostVerdict("PASS", "hal.probe", "ok")]
        root = Path(tempfile.gettempdir()) / "repo"
        without = testlab.format_host_run(verdicts, [], root=root)
        self.assertNotIn("report:", without)
        with_report = testlab.format_host_run(
            verdicts, [], root=root, report_path=root / "build/testlab/reports/x.json"
        )
        self.assertIn("report: build/testlab/reports/x.json", with_report)
        self.assertTrue(
            with_report.endswith(
                f"counts: NEW-FAIL=0 KNOWN=0 FIXED=0 PASS={len(verdicts)}\n"
            )
        )


class MatrixDesktopSeparationTests(unittest.TestCase):
    def test_matrix_keeps_desktop_reports_out_of_real_and_simulated_tables(self):
        device = json.loads(
            (
                REPO / "tests/testlab/fixtures/rp6-legacy-baseline-0.2.1.json"
            ).read_text(encoding="utf-8")
        )
        reports = {
            "qualcommstock.json": device,
            "desktop.json": desktop_report(),
        }
        with tempfile.TemporaryDirectory() as td:
            directory = Path(td)
            for name, report in reports.items():
                (directory / name).write_text(
                    json.dumps(report), encoding="utf-8"
                )
            stdout = io.StringIO()
            with contextlib.redirect_stdout(stdout):
                rc = testlab.main(["matrix", str(directory)])
        self.assertEqual(rc, 0)
        text = stdout.getvalue()
        self.assertIn("### Desktop/software (correctness-only, not device evidence)", text)
        real_part, _sep, rest = text.partition(
            "### Desktop/software (correctness-only, not device evidence)"
        )
        self.assertIn("| qualcommstock |", real_part)
        self.assertNotIn("llvmpipe", real_part)
        self.assertNotIn("### Simulated", real_part)
        self.assertIn("| llvmpipe |", rest)
        self.assertIn("| desktop/software", rest)
        self.assertNotIn("qualcommstock", rest)


@unittest.skipUnless(
    (
        sys.platform.startswith("linux")
        and platform.machine().lower() in ("x86_64", "amd64", "aarch64", "arm64")
    )
    or (sys.platform == "darwin" and platform.machine().lower() == "arm64"),
    "requires x86_64 or aarch64 Linux or arm64 macOS for desktop-host",
)
class ReportEntryPointSeparationTests(unittest.TestCase):
    def test_every_report_entry_point_keeps_desktop_and_device_apart(self):
        device_path = (REPO / "tests/conformance/baselines/qualcommstock.json").resolve()
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            desktop_path = base / "desktop.json"
            desktop_path.write_text(json.dumps(desktop_report()), encoding="utf-8")
            desktop = str(desktop_path)
            device = str(device_path)

            binary = testlab.ensure_judge_binary()
            desktop_binary = ensure_desktop_binary()
            help_proc = subprocess.run(
                [str(binary), "--help"], capture_output=True, text=True
            )
            usage = re.search(r"<([^>]+)>", help_proc.stdout)
            self.assertIsNotNone(usage, help_proc.stdout + help_proc.stderr)
            conformance_commands = [
                part.strip() for part in usage.group(1).split("|") if part.strip()
            ]
            parser = testlab.build_parser()
            subparsers = next(
                action for action in parser._actions if action.dest == "command"
            )
            testlab_commands = list(subparsers.choices)

            conformance_cases = {
                "compare": "mix",
                "rejudge": "mix",
                "combine": "mix",
                "judge-run": "mix",
                "report-info": "single",
                "host-run": "desktop",
                "write-state": None,
                "device-crash": None,
                "matrix": "separate",
                "corpus": None,
                "corpus-times": None,
                "scenario-list": None,
                "validate-report": "separate",
                "validate": None,
            }
            testlab_cases = {
                "compare": "mix",
                "rejudge": "mix",
                "matrix": "separate",
                "validate-report": "separate",
                "run": "run",
                "doctor": None,
                "coverage": None,
                "corpus": None,
            }
            self.assertEqual(set(conformance_commands), set(conformance_cases))
            self.assertEqual(set(testlab_commands), set(testlab_cases))

            # desktop-host is a report writer too: --out must refuse device
            # baseline paths before removing or writing anything.
            protected_outputs = [
                base / "tests" / "conformance" / "baselines" / "llvmpipe.json",
                base / "tests" / "testlab" / "qualcommstock.json",
            ]
            testlab_existing = protected_outputs[1]
            testlab_existing.parent.mkdir(parents=True, exist_ok=True)
            testlab_existing.write_text("{}\n", encoding="utf-8")
            protected_outputs[0].parent.mkdir(parents=True, exist_ok=True)
            for out_path in protected_outputs:
                with self.subTest(entry="desktop-host --out", case="baseline"):
                    proc = subprocess.run(
                        [str(desktop_binary), "--out", str(out_path)],
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(proc.returncode, 2, proc.stderr)
                    self.assertIn("device baseline path", proc.stderr)
            self.assertFalse(protected_outputs[0].exists())
            self.assertEqual(testlab_existing.read_text(encoding="utf-8"), "{}\n")

            for command in conformance_commands:
                case = conformance_cases[command]
                with self.subTest(entry="conformance-judge " + command, case=case):
                    if command == "compare":
                        for report, baseline in (
                            (desktop, device),
                            (device, desktop),
                        ):
                            proc = testlab._judge_proc(
                                ["compare", report, "--baseline", baseline]
                            )
                            self.assertEqual(proc.returncode, 2, proc.stderr)
                            self.assertIn("platform mismatch", proc.stderr)
                    elif command == "rejudge":
                        for reports in ((desktop, device), (device, desktop)):
                            proc = testlab._judge_proc(["rejudge", *reports])
                            self.assertEqual(proc.returncode, 2, proc.stderr)
                            self.assertIn("cannot rejudge desktop/software", proc.stderr)
                    elif command == "combine":
                        for reports in ((desktop, device), (device, desktop)):
                            proc = testlab._judge_proc(["combine", *reports])
                            self.assertEqual(proc.returncode, 2, proc.stderr)
                            self.assertIn("cannot combine desktop/software", proc.stderr)
                        protected = base / "tests" / "testlab" / "llvmpipe.json"
                        protected.parent.mkdir(parents=True, exist_ok=True)
                        proc = testlab._judge_proc(
                            ["combine", desktop, "--output", str(protected)]
                        )
                        self.assertEqual(proc.returncode, 2, proc.stderr)
                        self.assertIn("device baseline path", proc.stderr)
                        self.assertFalse(protected.exists())
                    elif command == "judge-run":
                        for args in (
                            [desktop, "--baseline", device],
                            [device, "--baseline", desktop],
                            [desktop, "--combined", device],
                            [device, "--combined", desktop],
                        ):
                            proc = testlab._judge_proc(["judge-run", *args])
                            self.assertEqual(proc.returncode, 2, proc.stderr)
                            self.assertIn("desktop/software", proc.stderr)
                    elif command == "host-run":
                        result = testlab._judge_json(["host-run"], payload={
                            "desktop": {"report": desktop, "code": 0, "tail": ""},
                        })
                        self.assertEqual(result["failed"], [])
                    elif command == "matrix":
                        result = testlab._judge_proc(["matrix", desktop, device])
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertIn("### Desktop/software", result.stdout)
                    elif command == "report-info":
                        desktop_info = testlab.report_info(desktop_path)
                        device_info = testlab.report_info(device_path)
                        self.assertTrue(desktop_info["is_desktop"])
                        self.assertEqual(desktop_info["platform"], "desktop")
                        self.assertEqual(desktop_info["device_key"], "llvmpipe")
                        self.assertFalse(device_info["is_desktop"])
                        self.assertEqual(device_info["platform"], "android")
                        self.assertEqual(device_info["device_key"], "qualcommstock")
                    elif command == "validate-report":
                        result = testlab._judge_proc(
                            ["validate-report", desktop, device]
                        )
                        self.assertIn(result.returncode, (0, 1), result.stderr)
                        self.assertNotIn("platform mismatch", result.stderr)
                        self.assertIn(
                            "labels: desktop, vulkan_impl=software:llvmpipe",
                            result.stdout,
                        )
                        self.assertIn("labels: device, headless", result.stdout)
                    else:
                        self.assertIsNone(case)

            for command in testlab_commands:
                case = testlab_cases[command]
                with self.subTest(entry="testlab " + command, case=case):
                    if command in ("compare", "rejudge"):
                        stdout = io.StringIO()
                        stderr = io.StringIO()
                        argv = (
                            ["compare", desktop, "--baseline", device]
                            if command == "compare"
                            else ["rejudge", desktop, device]
                        )
                        with (
                            contextlib.redirect_stdout(stdout),
                            contextlib.redirect_stderr(stderr),
                        ):
                            rc = testlab.main(argv)
                        self.assertEqual(rc, 2)
                        self.assertIn("desktop/software", stderr.getvalue())
                    elif command == "matrix":
                        reports = base / "reports"
                        reports.mkdir()
                        (reports / "desktop-1.json").write_text(
                            json.dumps(desktop_report()), encoding="utf-8"
                        )
                        (reports / "device-1.json").write_text(
                            device_path.read_text(encoding="utf-8"), encoding="utf-8"
                        )
                        stdout = io.StringIO()
                        with contextlib.redirect_stdout(stdout):
                            rc = testlab.main(["matrix", str(reports)])
                        self.assertEqual(rc, 0)
                        text = stdout.getvalue()
                        heading = (
                            "### Desktop/software (correctness-only, not device evidence)"
                        )
                        self.assertIn(heading, text)
                        real_part, _sep, desktop_part = text.partition(heading)
                        self.assertNotIn("llvmpipe", real_part)
                        self.assertIn("| llvmpipe |", desktop_part)
                        self.assertIn("| desktop/software", desktop_part)
                        self.assertNotIn("qualcommstock", desktop_part)
                    elif command == "run":
                        stderr = io.StringIO()
                        with contextlib.redirect_stderr(stderr):
                            rc = testlab.main(["run", "--level", "2", "--save-baseline"])
                        self.assertEqual(rc, 2)
                        self.assertIn("desktop runs are correctness-only", stderr.getvalue())
                        desktop_info = testlab.report_info(desktop_path)
                        baselines_dir = base / "baselines"
                        baselines_dir.mkdir()
                        with self.assertRaises(testlab.InputError) as exc:
                            testlab.device_baseline(desktop_info, baselines_dir)
                        self.assertIn("cannot be used as device baselines", str(exc.exception))
                        (baselines_dir / "llvmpipe.json").write_text(
                            json.dumps(desktop_report()), encoding="utf-8"
                        )
                        self.assertEqual(
                            testlab.find_preflight_baseline(
                                str(base / "adb"),
                                "SER1",
                                False,
                                {"PATH": str(base)},
                                lambda cmd, **kw: completed(cmd, 0, "Retroid Pocket 6\n"),
                                baselines_dir=baselines_dir,
                            ),
                            (None, None, None),
                        )
                    elif command == "validate-report":
                        for path, expected in (
                            (desktop, "labels: desktop, vulkan_impl=software:llvmpipe"),
                            (device, "labels: device, headless"),
                        ):
                            stdout = io.StringIO()
                            stderr = io.StringIO()
                            with (
                                contextlib.redirect_stdout(stdout),
                                contextlib.redirect_stderr(stderr),
                            ):
                                rc = testlab.main(["validate-report", path])
                            self.assertIn(rc, (0, 1), stderr.getvalue())
                            self.assertNotIn("platform mismatch", stderr.getvalue())
                            self.assertIn(expected, stdout.getvalue())
                    else:
                        self.assertIsNone(case)


if __name__ == "__main__":
    unittest.main()
