"""Tests for the testlab host levels, step judging and host-known.tsv."""

from __future__ import annotations

import contextlib
import io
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
CONFORMANCE = REPO / "tests" / "conformance"
BASELINES = CONFORMANCE / "baselines"
FIXTURES = REPO / "tests" / "testlab" / "fixtures"
RP6_FIXTURE = FIXTURES / "rp6-legacy-baseline-0.2.1.json"
sys.path.insert(0, str(SCRIPTS))
import testlab  # noqa: E402


def completed(cmd, rc, out="", err=""):
    return subprocess.CompletedProcess(cmd, rc, out, err)


class HostKnownTests(unittest.TestCase):
    def test_default_host_known_has_only_peanuts_files(self):
        known = testlab.load_host_known(testlab.DEFAULT_HOST_KNOWN)
        self.assertNotIn(("rust_clippy", "archives/src/uepak.rs:2711"), known)
        peanuts = [key for key in known if key[0] == "peanuts_tests"]
        header = "\t".join(testlab.HOST_KNOWN_HEADER)
        rows = [
            line
            for line in testlab.DEFAULT_HOST_KNOWN.read_text(encoding="utf-8").splitlines()
            if line.strip() and not line.lstrip().startswith("#") and line != header
        ]
        self.assertEqual(len(peanuts), len(rows))
        self.assertEqual(len(known), len(rows))
        self.assertFalse(any("ecryptfs" in entry.reason for entry in known.values()))

    def test_optional_local_host_known_file_merges(self):
        with tempfile.TemporaryDirectory() as td:
            repo = Path(td)
            (repo / "tests" / "testlab").mkdir(parents=True)
            (repo / "tests" / "testlab" / "host-known.tsv").write_text(
                "step\ttest_id\treason\tissue\n"
                "peanuts_tests\ttests/test_a.py\treason a\t-\n",
                encoding="utf-8",
            )
            local = repo / "build" / "testlab" / "host-known.local.tsv"
            merged = testlab.load_host_known_with_local(repo)
            self.assertEqual(set(merged), {("peanuts_tests", "tests/test_a.py")})
            local.parent.mkdir(parents=True)
            local.write_text(
                "step\ttest_id\treason\tissue\n"
                "peanuts_tests\ttests/test_b.py\tlocal quirk\t-\n",
                encoding="utf-8",
            )
            merged = testlab.load_host_known_with_local(repo)
            self.assertEqual(
                set(merged),
                {
                    ("peanuts_tests", "tests/test_a.py"),
                    ("peanuts_tests", "tests/test_b.py"),
                },
            )
            local.write_text("step\ttest_id\treason\tissue\nbroken\n", encoding="utf-8")
            with self.assertRaises(testlab.InputError):
                testlab.load_host_known_with_local(repo)

    def test_host_baseline(self):
        from testlab import cli
        from unittest.mock import patch
        with patch.object(cli, "cmd_run_level") as run:
            for level in ("0", "1"):
                args = cli.build_parser().parse_args(["run", "--level", level, "--save-baseline"])
                with self.assertRaisesRegex(cli.InputError, "--save-baseline requires --device"):
                    cli.cmd_run(args)
            run.assert_not_called()

    def test_parse_host_known_columns(self):
        header = "step\ttest_id\treason\tissue\n"
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "host-known.tsv"
            path.write_text(
                "# comment\n"
                + header
                + "step_a\tid_one\treason text\t-\n"
                + "step_a\tid_two\t\t\n",
                encoding="utf-8",
            )
            known = testlab.load_host_known(path)
            self.assertEqual(known[("step_a", "id_one")].reason, "reason text")
            self.assertEqual(known[("step_a", "id_two")].issue, "")
            path.write_text(header + "step_a\tid_one\ttoo\tfew\n\ttest\n", encoding="utf-8")
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.load_host_known(path)
            self.assertIn("expected 4 tab-separated columns", str(ctx.exception))
            path.write_text(header + "step_a\tid_one\treason\textra\tmore\n", encoding="utf-8")
            with self.assertRaises(testlab.InputError):
                testlab.load_host_known(path)
            path.write_text(header + "\tid\treason\t-\n", encoding="utf-8")
            with self.assertRaises(testlab.InputError):
                testlab.load_host_known(path)

    def test_validate_inputs_catches_unknown_host_step(self):
        with tempfile.TemporaryDirectory() as td:
            host = Path(td) / "host-known.tsv"
            host.write_text(
                "step\ttest_id\treason\tissue\n"
                "no_such_step\tid\treason\t-\n",
                encoding="utf-8",
            )
            with self.assertRaises(testlab.InputError) as ctx:
                testlab.validate_conformance_inputs(
                    CONFORMANCE / "scenarios.toml",
                    CONFORMANCE / "known",
                    host,
                )
            self.assertIn("not in the STEPS table", str(ctx.exception))
        summary = testlab.validate_conformance_inputs()
        scenarios = testlab.scenario_ids(CONFORMANCE / "scenarios.toml")
        self.assertIn(f"{len(scenarios)} scenarios", summary)
        known = testlab.load_host_known_with_local()
        self.assertIn(f"{len(known)} host-known", summary)


class ParserTests(unittest.TestCase):
    def test_parse_unittest_failures(self):
        output = (
            "test_ok (tests.test_a.Cls.test_ok) ... ok\n"
            "FAIL: test_bad (tests.test_a.Cls.test_bad)\n"
            "ERROR: test_oops (tests.test_a.Cls.test_oops)\n"
            "FAIL: test_bad (tests.test_a.Cls.test_bad)\n"
        )
        self.assertEqual(
            testlab.parse_unittest_failures(output),
            ["tests.test_a.Cls.test_bad", "tests.test_a.Cls.test_oops"],
        )

    def test_parse_cargo_test_failures(self):
        output = (
            "test foo::bar ... ok\n"
            "test spv_passes_500_shader_benchmark ... FAILED\n"
            "test other ... FAILED\n"
        )
        self.assertEqual(
            testlab.parse_cargo_test_failures(output),
            ["spv_passes_500_shader_benchmark", "other"],
        )

    def test_parse_clippy_failures(self):
        output = (
            "error: this boolean expression can be simplified\n"
            "  --> archives/src/uepak.rs:2711:12\n"
            "   |\n"
            "error: could not compile `archives` (lib) due to 1 previous error\n"
            "error[E0308]: mismatched types\n"
            " --> crates/other/src/lib.rs:10:5\n"
        )
        self.assertEqual(
            testlab.parse_clippy_failures(output),
            ["archives/src/uepak.rs:2711", "crates/other/src/lib.rs:10"],
        )
        locationless = (
            "error: failed to run custom build command for `foo v0.1.0`\n"
            "error: could not compile `foo` (lib) due to 1 previous error\n"
        )
        self.assertEqual(
            testlab.parse_clippy_failures(locationless),
            ["unattributed: failed to run custom build command for `foo v0.1.0`"],
        )

    def test_parse_crlf_failures(self):
        output = (
            "Found CR bytes (CRLF) in:\n"
            "  scripts/testlab.py\n"
            "  tests/test_testlab_host.py\n"
        )
        self.assertEqual(
            testlab.parse_crlf_failures(output),
            ["scripts/testlab.py", "tests/test_testlab_host.py"],
        )


class HostStepJudgingTests(unittest.TestCase):
    def setUp(self):
        self.step = testlab.Step("rust_clippy", (1,), "clippy")
        self.known_entry = testlab.HostKnownEntry(
            "rust_clippy", "archives/src/uepak.rs:2711", "known lint", "-"
        )
        self.known = {"archives/src/uepak.rs:2711": self.known_entry}

    def test_pass(self):
        outcome = testlab.StepOutcome(exit_code=0, note="no warnings")
        verdict = testlab.judge_host_step(self.step, outcome, {}, "build/testlab/logs/x.log")
        self.assertEqual(verdict.verdict, "PASS")
        self.assertEqual(verdict.reason, "no warnings")
        self.assertEqual(testlab.host_exit_code([verdict]), 0)

    def test_known_failure_passes_run_and_reports_log(self):
        outcome = testlab.StepOutcome(
            failures=["archives/src/uepak.rs:2711"], exit_code=101
        )
        verdict = testlab.judge_host_step(self.step, outcome, self.known, "build/testlab/logs/x.log")
        self.assertEqual(verdict.verdict, "KNOWN")
        self.assertIn("archives/src/uepak.rs:2711", verdict.reason)
        self.assertIn("log: build/testlab/logs/x.log", verdict.reason)
        self.assertEqual(testlab.host_exit_code([verdict]), 0)

    def test_new_failure_fails_run(self):
        outcome = testlab.StepOutcome(
            failures=["archives/src/uepak.rs:2711", "crates/new/src/lib.rs:12"],
            exit_code=101,
        )
        verdict = testlab.judge_host_step(self.step, outcome, self.known, "build/testlab/logs/x.log")
        self.assertEqual(verdict.verdict, "NEW-FAIL")
        self.assertIn("crates/new/src/lib.rs:12", verdict.reason)
        self.assertIn("1 known also failing", verdict.reason)
        self.assertIn("log: build/testlab/logs/x.log", verdict.reason)
        self.assertEqual(testlab.host_exit_code([verdict]), 1)

    def test_fixed_is_reported_and_not_a_failure(self):
        outcome = testlab.StepOutcome(exit_code=0, note="no warnings")
        verdict = testlab.judge_host_step(self.step, outcome, self.known, "build/testlab/logs/x.log")
        self.assertEqual(verdict.verdict, "FIXED")
        self.assertIn("archives/src/uepak.rs:2711", verdict.reason)
        self.assertEqual(verdict.fixed, ("archives/src/uepak.rs:2711",))
        self.assertEqual(testlab.host_exit_code([verdict]), 0)
        mixed = testlab.judge_host_step(
            self.step,
            testlab.StepOutcome(failures=["archives/src/uepak.rs:2711"], exit_code=101),
            {
                "archives/src/uepak.rs:2711": self.known_entry,
                "other/file.rs:1": testlab.HostKnownEntry("rust_clippy", "other/file.rs:1", "was", "-"),
            },
            "log",
        )
        self.assertEqual(mixed.verdict, "KNOWN")
        self.assertIn("fixed: other/file.rs:1", mixed.reason)

    def test_exit_code_without_parsed_failure_is_new_fail(self):
        outcome = testlab.StepOutcome(exit_code=1)
        verdict = testlab.judge_host_step(self.step, outcome, {}, "log")
        self.assertEqual(verdict.verdict, "NEW-FAIL")
        self.assertIn("rust_clippy", verdict.reason)
        self.assertIn("log: log", verdict.reason)

    def test_flaky_retry_is_marked(self):
        outcome = testlab.StepOutcome(
            flaky=["spv_passes_500_shader_benchmark"],
            exit_code=0,
            note="passed after flaky retry",
        )
        verdict = testlab.judge_host_step(self.step, outcome, {}, "log")
        self.assertEqual(verdict.verdict, "PASS")
        self.assertIn("FLAKY spv_passes_500_shader_benchmark", verdict.reason)
        self.assertIn("failed then passed on retry", verdict.reason)
        text = testlab.format_host_run([verdict], [Path("build") / "x.log"])
        self.assertIn("FLAKY=1", text.splitlines()[-1])
        self.assertTrue(text.splitlines()[-1].startswith("counts: "))

    def test_flaky_failed_twice_is_still_marked_not_new_fail(self):
        outcome = testlab.StepOutcome(
            flaky_failed=["spv_passes_500_shader_benchmark"],
            exit_code=0,
            note="known flaky failed both attempts",
        )
        verdict = testlab.judge_host_step(self.step, outcome, {}, "log")
        self.assertEqual(verdict.verdict, "PASS")
        self.assertIn("FLAKY spv_passes_500_shader_benchmark", verdict.reason)
        self.assertIn("failed twice", verdict.reason)
        self.assertEqual(testlab.host_exit_code([verdict]), 0)

    def test_rust_tests_retries_flaky_once(self):
        step = next(s for s in testlab.STEPS if s.name == "rust_tests")
        first = completed(
            ["cargo"],
            101,
            "test golden_parity_all_passes_vs_python ... ok\n"
            "test spv_passes_500_shader_benchmark ... FAILED\n",
        )
        second = completed(["cargo"], 0, "test spv_passes_500_shader_benchmark ... ok\n")
        calls = []

        def fake_run_logged(cmd, log_path, **kwargs):
            calls.append(list(cmd))
            return first if len(calls) == 1 else second

        with tempfile.TemporaryDirectory() as td:
            log_path = Path(td) / "rust.log"
            with mock.patch.object(testlab, "_run_logged", side_effect=fake_run_logged):
                outcome = testlab._rust_tests_step(
                    step, log_path, testlab.RunContext(level=1, env={})
                )
        self.assertEqual(outcome.failures, [])
        self.assertEqual(outcome.flaky, ["spv_passes_500_shader_benchmark"])
        self.assertEqual(outcome.exit_code, 0)
        self.assertEqual(len(calls), 2)
        self.assertIn("spv_passes_500_shader_benchmark", calls[1])

    def test_rust_tests_does_not_retry_other_failures(self):
        step = next(s for s in testlab.STEPS if s.name == "rust_tests")
        first = completed(
            ["cargo"],
            101,
            "test spv_passes_500_shader_benchmark ... FAILED\n"
            "test unrelated_regression ... FAILED\n",
        )
        retry = completed(["cargo"], 0, "test spv_passes_500_shader_benchmark ... ok\n")
        calls = []

        def fake_run_logged(cmd, log_path, **kwargs):
            calls.append(list(cmd))
            return first if len(calls) == 1 else retry

        with tempfile.TemporaryDirectory() as td:
            log_path = Path(td) / "rust.log"
            with mock.patch.object(testlab, "_run_logged", side_effect=fake_run_logged):
                outcome = testlab._rust_tests_step(
                    step, log_path, testlab.RunContext(level=1, env={})
                )
        self.assertEqual(len(calls), 2)
        self.assertIn("spv_passes_500_shader_benchmark", calls[1])
        self.assertNotIn("unrelated_regression", calls[1])
        self.assertEqual(outcome.failures, ["unrelated_regression"])
        self.assertEqual(outcome.flaky, ["spv_passes_500_shader_benchmark"])
        self.assertEqual(outcome.exit_code, 1)

    def test_clippy_unattributed_error_is_new_fail(self):
        step = next(s for s in testlab.STEPS if s.name == "rust_clippy")
        output = (
            "error: this boolean expression can be simplified\n"
            "  --> archives/src/uepak.rs:2711:12\n"
            "error: linking with `cc` failed: exit status: 1\n"
            "error: could not compile `archives` (lib) due to 2 previous errors\n"
        )
        fake = completed(["cargo"], 101, out=output)
        with tempfile.TemporaryDirectory() as td:
            log_path = Path(td) / "clippy.log"
            with mock.patch.object(testlab, "_run_logged", return_value=fake):
                outcome = testlab._clippy_step(
                    step, log_path, testlab.RunContext(level=1, env={})
                )
        verdict = testlab.judge_host_step(
            step,
            outcome,
            {"archives/src/uepak.rs:2711": self.known_entry},
            "log",
        )
        self.assertEqual(verdict.verdict, "NEW-FAIL")
        self.assertIn("unattributed: linking with `cc` failed", verdict.reason)
        self.assertIn("archives/src/uepak.rs:2711", outcome.failures)

    def test_rust_tests_failed_retry_is_marked_flaky_not_failure(self):
        step = next(s for s in testlab.STEPS if s.name == "rust_tests")
        fail = completed(["cargo"], 101, "test spv_passes_500_shader_benchmark ... FAILED\n")
        calls = []

        def fake_run_logged(cmd, log_path, **kwargs):
            calls.append(list(cmd))
            return fail

        with tempfile.TemporaryDirectory() as td:
            log_path = Path(td) / "rust.log"
            with mock.patch.object(testlab, "_run_logged", side_effect=fake_run_logged):
                outcome = testlab._rust_tests_step(
                    step, log_path, testlab.RunContext(level=1, env={})
                )
        self.assertEqual(outcome.failures, [])
        self.assertEqual(outcome.flaky, [])
        self.assertEqual(outcome.flaky_failed, ["spv_passes_500_shader_benchmark"])
        self.assertEqual(outcome.exit_code, 0)
        self.assertEqual(len(calls), 2)


class InputPolicyTests(unittest.TestCase):
    def _run_main(self, argv: list[str]) -> tuple[int, str]:
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            rc = testlab.main(argv)
        return rc, stderr.getvalue()

    def test_compare_malformed_scenarios_exits_2_with_file_line(self):
        with tempfile.TemporaryDirectory() as td:
            bad = Path(td) / "bad.toml"
            bad.write_text(
                'schema = "peanuts-testlab-scenarios/1"\nbroken = [\n',
                encoding="utf-8",
            )
            rc, stderr = self._run_main(
                ["compare", str(RP6_FIXTURE), "--scenarios", str(bad)]
            )
        self.assertEqual(rc, 2)
        self.assertRegex(stderr, rf"{re.escape(str(bad))}:\d+:")
        self.assertIn("invalid TOML", stderr)

    def test_compare_malformed_scenario_value_exits_2_with_file_line(self):
        with tempfile.TemporaryDirectory() as td:
            bad = Path(td) / "bad.toml"
            bad.write_text(
                'schema = "peanuts-testlab-scenarios/1"\n\n'
                '[scenario."hal.probe"]\n'
                'version = "one"\n'
                'source = "crates/rt-vk-backend/src/diag/host/conformance/hal.rs:probe"\n',
                encoding="utf-8",
            )
            rc, stderr = self._run_main(
                ["compare", str(RP6_FIXTURE), "--scenarios", str(bad)]
            )
        self.assertEqual(rc, 2)
        self.assertIn(f"{bad}:4:", stderr)

    def test_compare_malformed_known_tsv_exits_2_with_file_line(self):
        with tempfile.TemporaryDirectory() as td:
            known = Path(td)
            bad = known / "any.tsv"
            bad.write_text(
                "scenario_id\tversion\texpect\tissue\tnote\n"
                "hal.probe\t1\tMAYBE\t-\tbad expect\n",
                encoding="utf-8",
            )
            rc, stderr = self._run_main(
                [
                    "compare",
                    str(RP6_FIXTURE),
                    "--known-dir",
                    str(known),
                ]
            )
        self.assertEqual(rc, 2)
        self.assertIn(f"{bad}:2:", stderr)
        self.assertIn("expect", stderr)

    def _make_run_repo(self, base: Path) -> Path:
        repo = base / "repo"
        (repo / "tests" / "conformance" / "known").mkdir(parents=True)
        (repo / "tests" / "testlab").mkdir(parents=True)
        (repo / "tests" / "conformance" / "scenarios.toml").write_text(
            (CONFORMANCE / "scenarios.toml").read_text(encoding="utf-8"), encoding="utf-8"
        )
        (repo / "tests" / "conformance" / "known" / "any.tsv").write_text(
            (CONFORMANCE / "known" / "any.tsv").read_text(encoding="utf-8"), encoding="utf-8"
        )
        (repo / "tests" / "testlab" / "host-known.tsv").write_text(
            "step\ttest_id\treason\tissue\n", encoding="utf-8"
        )
        return repo

    def test_run_malformed_inputs_exit_2_with_file_line(self):
        cases = {
            "scenarios.toml": (
                Path("tests/conformance/scenarios.toml"),
                'schema = "peanuts-testlab-scenarios/1"\nbroken = [\n',
                1,
            ),
            "known": (
                Path("tests/conformance/known/any.tsv"),
                "scenario_id\tversion\texpect\tissue\tnote\n"
                "hal.probe\t1\tMAYBE\t-\tbad\n",
                2,
            ),
            "host-known": (
                Path("tests/testlab/host-known.tsv"),
                "step\ttest_id\treason\tissue\n"
                "rust_clippy\tid\ttoo\tfew\n",
                2,
            ),
        }
        for name, (rel, content, line) in cases.items():
            with self.subTest(input=name), tempfile.TemporaryDirectory() as td:
                repo = self._make_run_repo(Path(td))
                (repo / rel).write_text(content, encoding="utf-8")
                with (
                    mock.patch.object(testlab, "REPO", repo),
                    mock.patch.object(
                        testlab,
                        "STEPS",
                        (testlab.Step("conformance_inputs", (0,), "inputs"),),
                    ),
                ):
                    rc, stderr = self._run_main(["run", "--level", "0"])
                self.assertEqual(rc, 2, stderr)
                self.assertRegex(stderr, rf"{re.escape(str(repo / rel))}:\d+:")
                if name != "scenarios.toml":
                    self.assertIn(f"{repo / rel}:{line}:", stderr)


class PreflightTests(unittest.TestCase):
    def test_level1_missing_lz4_python_exits_2(self):
        stderr = io.StringIO()
        with (
            mock.patch.object(
                testlab,
                "_find_executable",
                side_effect=lambda name, env: f"/fake/{name}",
            ),
            mock.patch.object(testlab, "rust_missing_components", return_value=[]),
            mock.patch.object(testlab, "find_lz4_python", return_value=None),
            contextlib.redirect_stderr(stderr),
        ):
            rc = testlab.main(["run", "--level", "1"])
        self.assertEqual(rc, 2)
        self.assertIn("capstone and lz4", stderr.getvalue())
        self.assertIn("TESTLAB_PYTHON=/path/to/python3", stderr.getvalue())


class DesktopBuildStepTests(unittest.TestCase):
    def _step(self):
        return next(step for step in testlab.STEPS if step.name == "desktop_build")

    def _repo(self, base: Path, *, vulkan_headers: bool = True) -> Path:
        repo = base / "repo"
        if vulkan_headers:
            for name in testlab.DESKTOP_VULKAN_HEADERS:
                header = repo / name
                header.parent.mkdir(parents=True, exist_ok=True)
                header.write_text("", encoding="utf-8")
        return repo

    @staticmethod
    def _c_compiler(name, _env):
        return "cc" if name in ("cc", "clang", "gcc") else None

    @staticmethod
    @contextlib.contextmanager
    def _host(sys_platform: str, machine: str):
        with (
            mock.patch.object(sys, "platform", sys_platform),
            mock.patch.object(platform, "machine", return_value=machine),
        ):
            yield

    def test_desktop_build_is_a_level1_step_that_builds_native_replay(self):
        step = self._step()
        self.assertEqual(step.levels, (1,))
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            repo = self._repo(base)
            log_path = base / "desktop_build.log"
            calls = []

            def fake_run_logged(cmd, log_path, **kwargs):
                calls.append((list(cmd), kwargs))
                return completed(cmd, 0, "finished\n")

            with (
                self._host("linux", "x86_64"),
                mock.patch.object(
                    testlab, "_find_executable", side_effect=self._c_compiler
                ),
                mock.patch.object(testlab, "_run_logged", side_effect=fake_run_logged),
            ):
                outcome = testlab.execute_step(
                    step,
                    log_path,
                    testlab.RunContext(level=1, repo=repo, env={}),
                )
            self.assertEqual(outcome.exit_code, 0)
            self.assertEqual(outcome.failures, [])
            self.assertEqual(len(calls), 1)
            cmd, kwargs = calls[0]
            self.assertEqual(
                cmd,
                [
                    "cargo",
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
            self.assertEqual(kwargs["cwd"], repo)
            verdict = testlab.judge_host_step(step, outcome, {}, "log")
            self.assertEqual(verdict.verdict, "PASS")
            self.assertIn("native-replay", verdict.reason)

    def test_desktop_build_failure_is_new_fail(self):
        step = self._step()
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            repo = self._repo(base)
            log_path = base / "desktop_build.log"
            fake = completed(["cargo"], 101, "", "error: build failed\n")
            with (
                self._host("linux", "x86_64"),
                mock.patch.object(
                    testlab, "_find_executable", side_effect=self._c_compiler
                ),
                mock.patch.object(testlab, "_run_logged", return_value=fake),
            ):
                outcome = testlab.execute_step(
                    step,
                    log_path,
                    testlab.RunContext(level=1, repo=repo, env={}),
                )
            self.assertEqual(outcome.exit_code, 101)
            self.assertEqual(outcome.failures, ["desktop_build"])
            verdict = testlab.judge_host_step(step, outcome, {}, "log")
            self.assertEqual(verdict.verdict, "NEW-FAIL")
            self.assertEqual(testlab.host_exit_code([verdict]), 1)

    def test_desktop_build_skips_without_c_compiler(self):
        step = self._step()
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            repo = self._repo(base)
            log_path = base / "desktop_build.log"
            with (
                self._host("linux", "x86_64"),
                mock.patch.object(testlab, "_find_executable", return_value=None),
                mock.patch.object(
                    testlab,
                    "_run_logged",
                    side_effect=AssertionError("must not build without a C compiler"),
                ),
            ):
                outcome = testlab.execute_step(
                    step,
                    log_path,
                    testlab.RunContext(level=1, repo=repo, env={}),
                )
            self.assertEqual(outcome.exit_code, 0)
            self.assertEqual(outcome.failures, [])
            self.assertIn("skipped", outcome.note)
            self.assertIn("C compiler", outcome.note)
            self.assertIn("SKIP", log_path.read_text(encoding="utf-8"))
            verdict = testlab.judge_host_step(step, outcome, {}, "log")
            self.assertEqual(verdict.verdict, "PASS")
            self.assertIn("skipped", verdict.reason)

    def test_desktop_build_fails_without_vendored_vulkan_headers(self):
        step = self._step()
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            repo = self._repo(base)
            missing = testlab.DESKTOP_VULKAN_HEADERS[0]
            (repo / missing).unlink()
            log_path = base / "desktop_build.log"
            with (
                self._host("linux", "x86_64"),
                mock.patch.object(
                    testlab, "_find_executable", side_effect=self._c_compiler
                ),
                mock.patch.object(
                    testlab,
                    "_run_logged",
                    side_effect=AssertionError("must not build without Vulkan headers"),
                ),
            ):
                outcome = testlab.execute_step(
                    step,
                    log_path,
                    testlab.RunContext(level=1, repo=repo, env={}),
                )
            self.assertEqual(outcome.exit_code, 1)
            self.assertEqual(outcome.failures, ["desktop_build"])
            self.assertNotIn("skipped", outcome.note)
            text = log_path.read_text(encoding="utf-8")
            self.assertIn("FAIL", text)
            self.assertIn(missing, text)
            for other in testlab.DESKTOP_VULKAN_HEADERS:
                if other != missing:
                    self.assertNotIn(other, text)
            verdict = testlab.judge_host_step(step, outcome, {}, "log")
            self.assertEqual(verdict.verdict, "NEW-FAIL")
            self.assertEqual(testlab.host_exit_code([verdict]), 1)

    def test_desktop_build_skips_on_hosts_where_native_replay_does_not_build(self):
        step = self._step()
        for sys_platform, machine in (("win32", "AMD64"), ("darwin", "x86_64")):
            with (
                self.subTest(sys_platform=sys_platform, machine=machine),
                tempfile.TemporaryDirectory() as td,
            ):
                base = Path(td)
                repo = self._repo(base)
                log_path = base / "desktop_build.log"
                with (
                    self._host(sys_platform, machine),
                    mock.patch.object(
                        testlab, "_find_executable", side_effect=self._c_compiler
                    ),
                    mock.patch.object(
                        testlab,
                        "_run_logged",
                        side_effect=AssertionError(
                            "must not build on a host where build.rs builds no C replay"
                        ),
                    ),
                ):
                    outcome = testlab.execute_step(
                        step,
                        log_path,
                        testlab.RunContext(level=1, repo=repo, env={}),
                    )
                self.assertEqual(outcome.exit_code, 0)
                self.assertEqual(outcome.failures, [])
                self.assertEqual(outcome.note, testlab.DESKTOP_NATIVE_REPLAY_SKIP_REASON)
                self.assertIn("SKIP", log_path.read_text(encoding="utf-8"))
                verdict = testlab.judge_host_step(step, outcome, {}, "log")
                self.assertEqual(verdict.verdict, "PASS")
                self.assertIn("skipped", verdict.reason)
                self.assertNotIn("built with native-replay", verdict.reason)

    def test_desktop_build_runs_on_arm64_macos(self):
        step = self._step()
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            repo = self._repo(base)
            log_path = base / "desktop_build.log"
            calls = []

            def fake_run_logged(cmd, log_path, **kwargs):
                calls.append(list(cmd))
                return completed(cmd, 0, "finished\n")

            with (
                self._host("darwin", "arm64"),
                mock.patch.object(
                    testlab, "_find_executable", side_effect=self._c_compiler
                ),
                mock.patch.object(testlab, "_run_logged", side_effect=fake_run_logged),
            ):
                outcome = testlab.execute_step(
                    step,
                    log_path,
                    testlab.RunContext(level=1, repo=repo, env={}),
                )
            self.assertEqual(outcome.exit_code, 0)
            self.assertEqual(outcome.note, "desktop-host built with native-replay")
            self.assertEqual(len(calls), 1)


class StepPathsTests(unittest.TestCase):
    def test_every_script_path_named_in_steps_and_gates_exists(self):
        paths = {
            arg
            for step in testlab.STEPS
            for arg in step.command
            if arg.startswith("scripts/")
        }
        source = (SCRIPTS / "testlab" / "host.py").read_text(encoding="utf-8")
        paths.update(re.findall(r'"(scripts/[A-Za-z0-9_./-]+\.(?:py|sh))"', source))
        paths.add(testlab.RUST_CORE_GATE)
        self.assertTrue(paths)
        for rel in sorted(paths):
            self.assertTrue((REPO / rel).is_file(), f"host step references missing script {rel}")


class CliHelpTests(unittest.TestCase):
    def test_help_shows_verdict_table_and_exit_codes(self):
        text = testlab.build_parser().format_help()
        for verdict in (
            "KNOWN",
            "NEW-FAIL",
            "FIXED",
            "NEW-SKIP",
            "REGRESSION",
            "REGRESSION?",
            "PASS",
            "SKIP",
            "NOT-RUN",
        ):
            self.assertIn(verdict, text)
        self.assertIn("Exit codes: 0", text)
        self.assertIn("1 at least one (NEW-FAIL takes precedence", text)
        self.assertIn("2 input problem", text)
        self.assertIn(
            "min(max(regress_pct, 2 x baseline spread), spread_cap_pct)", text
        )
        self.assertIn("spread_cap_pct defaults to 30", text)
        self.assertIn("tolerance capped at X%", text)


class JudgeClientTimeoutTests(unittest.TestCase):
    def test_timeout_output(self):
        from testlab import util
        from unittest.mock import patch
        import subprocess
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp) / "build.log"
            error = subprocess.TimeoutExpired("build", 2, output=b"step\n", stderr=b"error\xe2")
            with patch.object(util, "_run_capture", side_effect=error):
                result = util._run_logged(["build"], log, env={}, timeout=2)
            self.assertEqual(result.returncode, 124)
            self.assertIn("step\nerror\ufffd", log.read_text(encoding="utf-8"))

    def test_timeout_exits_2_with_testlab_message(self):
        stderr = io.StringIO()
        with (
            mock.patch.object(
                testlab,
                "ensure_judge_binary",
                return_value=Path("build") / "conformance-judge",
            ),
            mock.patch.object(
                testlab.subprocess,
                "run",
                side_effect=subprocess.TimeoutExpired(["conformance-judge"], 600),
            ),
            contextlib.redirect_stderr(stderr),
        ):
            rc = testlab.main(["compare", str(RP6_FIXTURE)])
        self.assertEqual(rc, 2)
        self.assertTrue(stderr.getvalue().startswith("testlab: "))
        self.assertIn("timed out", stderr.getvalue())



if __name__ == "__main__":
    unittest.main()
