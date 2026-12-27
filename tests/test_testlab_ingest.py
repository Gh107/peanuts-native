"""Tests for validate-report input handling (JSON, zip, folders) and CLI output."""

from __future__ import annotations

import contextlib
import io
import json
import os
import stat
import subprocess
import sys
import tempfile
import unittest
import warnings
import zipfile
import zlib
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[1]
SCRIPTS = REPO / "scripts"
FIXTURES = REPO / "tests" / "testlab" / "fixtures" / "validate_report"
REPORT_FIXTURE = FIXTURES / "report.json"
DESKTOP_FIXTURE = FIXTURES / "desktop.json"
MD_COLUMNS = (
    "Device",
    "SoC / API / Hz",
    "GPU & Driver",
    "Wave",
    "Result",
    "`bcn_mask` / Mem Strategy",
    "`perf.soak` FPS (CPU / GPU ms)",
    "`mem.leak_10k` RSS Delta",
    "`fg.chain_smoke` Delta",
)
MD_HEADER = "| " + " | ".join(MD_COLUMNS) + " |"
MD_SEPARATOR = "|---|---|---|---|---|---|---|---:|---:|"
sys.path.insert(0, str(SCRIPTS))
import testlab  # noqa: E402
from testlab import ingest  # noqa: E402


def fixture_bytes() -> bytes:
    return REPORT_FIXTURE.read_bytes()


def fixture_report() -> dict:
    return json.loads(REPORT_FIXTURE.read_text(encoding="utf-8"))


def verdict_pass_count(report: dict) -> int:
    with tempfile.TemporaryDirectory() as td:
        path = Path(td) / "report.json"
        path.write_text(json.dumps(report), encoding="utf-8")
        verdicts = testlab._judge_json(["rejudge", str(path), "--json"])
    return sum(1 for verdict in verdicts if verdict["verdict"] == "PASS")


def run_main(argv: list[str]) -> tuple[int, str, str]:
    stdout = io.StringIO()
    stderr = io.StringIO()
    with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
        code = testlab.main(argv)
    return code, stdout.getvalue(), stderr.getvalue()


def write_zip(
    path: Path,
    entries: list[tuple[str, bytes]],
    compression: int = zipfile.ZIP_DEFLATED,
) -> Path:
    with zipfile.ZipFile(path, "w", compression=compression) as archive:
        for name, data in entries:
            archive.writestr(name, data)
    return path


def corrupt_deflate_zip(path: Path, data: bytes | None = None) -> Path:
    archive_path = write_zip(
        path,
        [("report.json", fixture_bytes() if data is None else data)],
        compression=zipfile.ZIP_DEFLATED,
    )
    with zipfile.ZipFile(archive_path) as archive:
        info = archive.infolist()[0]
    raw = bytearray(archive_path.read_bytes())
    offset = info.header_offset
    name_len = int.from_bytes(raw[offset + 26 : offset + 28], "little")
    extra_len = int.from_bytes(raw[offset + 28 : offset + 30], "little")
    data_offset = offset + 30 + name_len + extra_len
    raw[data_offset : data_offset + info.compress_size] = (
        b"\xff" * info.compress_size
    )
    archive_path.write_bytes(raw)
    return archive_path


def bad_utf8_name_zip(path: Path, data: bytes | None = None) -> Path:
    placeholder = b"aaaa.json"
    bad_name = b"\xff\xff\xff\xff.json"
    assert len(placeholder) == len(bad_name)
    archive_path = write_zip(
        path,
        [(placeholder.decode("ascii"), fixture_bytes() if data is None else data)],
        compression=zipfile.ZIP_DEFLATED,
    )
    raw = archive_path.read_bytes()
    assert raw.count(placeholder) == 2
    raw = bytearray(raw.replace(placeholder, bad_name))
    raw[6:8] = (int.from_bytes(raw[6:8], "little") | 0x800).to_bytes(2, "little")
    index = raw.find(b"PK\x01\x02")
    while index != -1:
        raw[index + 8 : index + 10] = (
            int.from_bytes(raw[index + 8 : index + 10], "little") | 0x800
        ).to_bytes(2, "little")
        index = raw.find(b"PK\x01\x02", index + 4)
    archive_path.write_bytes(raw)
    return archive_path


def encrypted_zip(path: Path, data: bytes | None = None) -> Path:
    archive_path = write_zip(
        path,
        [("report.json", fixture_bytes() if data is None else data)],
        compression=zipfile.ZIP_STORED,
    )
    raw = bytearray(archive_path.read_bytes())
    raw[6:8] = (int.from_bytes(raw[6:8], "little") | 0x1).to_bytes(2, "little")
    index = raw.find(b"PK\x01\x02")
    raw[index + 8 : index + 10] = (
        int.from_bytes(raw[index + 8 : index + 10], "little") | 0x1
    ).to_bytes(2, "little")
    archive_path.write_bytes(raw)
    return archive_path


class EntryPointTests(unittest.TestCase):
    def test_json_zip_and_folder_entry_points_agree(self):
        data = fixture_report()
        expected_pass = verdict_pass_count(data)
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            json_path = base / "conformance-report.json"
            json_path.write_bytes(fixture_bytes())
            zip_path = write_zip(
                base / "conformance-report.zip",
                [("reports/conformance-report.json", fixture_bytes())],
            )
            folder = base / "reports"
            folder.mkdir()
            (folder / "one.json").write_bytes(fixture_bytes())
            folder_zip = write_zip(
                folder / "two.zip",
                [("conformance-report.json", fixture_bytes())],
            )
            self.assertTrue(folder_zip.is_file())

            for label, target in (
                ("json", json_path),
                ("zip", zip_path),
                ("folder", folder),
            ):
                with self.subTest(entry=label):
                    code, out, err = run_main(["validate-report", str(target)])
                    self.assertEqual(code, 0, err)
                    self.assertNotIn("Traceback", out + err)
                    self.assertIn("overall: OK", out)
                    self.assertIn("labels: device, headless", out)
                    self.assertIn(f"PASS={expected_pass}", out)
                    self.assertIn("baseline: none (no baseline for this device class)", out)
            code, out, _err = run_main(["validate-report", str(zip_path)])
            self.assertIn("conformance-report.json", out)
            code, out, err = run_main(["validate-report", str(folder)])
            self.assertEqual(code, 0, err)
            self.assertEqual(out.count("report: "), 2)
            self.assertEqual(out.count("overall: OK"), 2)

    def test_same_bad_input_is_invalid_on_json_zip_and_folder(self):
        bad_bytes = b'{"format": "peanuts-conformance/2", "results": ['
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            bad_json = base / "bad.json"
            bad_json.write_bytes(bad_bytes)
            bad_zip = write_zip(base / "bad.zip", [("bad.json", bad_bytes)])
            bad_folder = base / "bad-folder"
            bad_folder.mkdir()
            (bad_folder / "bad.json").write_bytes(bad_bytes)
            for label, target in (
                ("json", bad_json),
                ("zip", bad_zip),
                ("folder", bad_folder),
            ):
                with self.subTest(entry=label):
                    code, out, err = run_main(["validate-report", str(target)])
                    self.assertEqual(code, 2)
                    self.assertIn("overall: INVALID", out)
                    self.assertIn("invalid JSON", out)
                    self.assertNotIn("Traceback", out + err)
                    self.assertNotIn("Traceback", err)

    def test_every_entry_point_fails_closed(self):
        bad = b'{"format": "peanuts-conformance/2", "results": ['
        good = fixture_bytes()
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            cases: dict[str, Path] = {}

            cases["json"] = base / "bad.json"
            cases["json"].write_bytes(bad)

            cases["zip"] = write_zip(base / "bad.zip", [("bad.json", bad)])
            cases["zip corrupt deflate"] = corrupt_deflate_zip(
                base / "bad-deflate.zip", bad
            )
            cases["zip bad UTF-8 name"] = bad_utf8_name_zip(
                base / "bad-utf8.zip", bad
            )
            cases["zip encrypted"] = encrypted_zip(base / "bad-encrypted.zip", bad)
            cases["zip with folder entry"] = write_zip(
                base / "bad-nested.zip", [("logs/run/bad.json", bad)]
            )
            cases["zip with traversal"] = write_zip(
                base / "bad-traversal.zip", [("../bad.json", good)]
            )
            cases["mixed zip"] = write_zip(
                base / "mixed.zip", [("good.json", good), ("bad.json", bad)]
            )

            folder = base / "folder"
            folder.mkdir()
            (folder / "bad.json").write_bytes(bad)
            cases["folder"] = folder

            nested = base / "nested" / "one" / "two"
            nested.mkdir(parents=True)
            (nested / "bad.json").write_bytes(bad)
            cases["nested folder"] = base / "nested"

            mixed = base / "mixed"
            mixed.mkdir()
            (mixed / "good.json").write_bytes(good)
            (mixed / "bad.json").write_bytes(bad)
            cases["mixed folder"] = mixed

            mixed_zip_folder = base / "mixed-zip-folder"
            mixed_zip_folder.mkdir()
            (mixed_zip_folder / "good.json").write_bytes(good)
            corrupt_deflate_zip(mixed_zip_folder / "bad.zip")
            cases["folder with one bad zip plus good reports"] = mixed_zip_folder

            zipped = base / "zipped"
            zipped.mkdir()
            write_zip(zipped / "good.zip", [("good.json", good)])
            write_zip(zipped / "bad.zip", [("bad.json", bad)])
            cases["folder of zips"] = zipped

            empty = base / "empty"
            empty.mkdir()
            cases["empty folder"] = empty

            sidecars = base / "sidecars"
            sidecars.mkdir()
            (sidecars / "only.state.json").write_text("{}", encoding="utf-8")
            (sidecars / ".hidden.json").write_bytes(good)
            cases["folder with only sidecars"] = sidecars

            cases["missing"] = base / "missing.json"

            for fmt in ("text", "tsv", "md"):
                for label, target in cases.items():
                    with self.subTest(entry=label, format=fmt):
                        code, out, err = run_main(
                            ["validate-report", str(target), "--format", fmt]
                        )
                        self.assertEqual(code, 2, out + err)
                        self.assertNotIn("Traceback", out + err)
                        self.assertIn("INVALID", out)
                        if fmt == "text":
                            self.assertIn("overall: INVALID", out)

            # A good report next to a bad one is still judged, but the run stays invalid.
            code, out, _err = run_main(["validate-report", str(mixed)])
            self.assertEqual(code, 2)
            self.assertIn("overall: OK", out)
            self.assertIn("overall: INVALID", out)
            code, out, _err = run_main(["validate-report", str(mixed_zip_folder)])
            self.assertEqual(code, 2)
            self.assertIn("overall: OK", out)
            self.assertIn("overall: INVALID", out)

    def test_path_starting_with_dash_is_accepted(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            (base / "-report.json").write_bytes(fixture_bytes())
            previous = os.getcwd()
            try:
                os.chdir(base)
                for args in (
                    ["validate-report", "--", "-report.json"],
                    ["validate-report", "."],
                ):
                    with self.subTest(args=args):
                        code, out, err = run_main(args)
                        self.assertEqual(code, 0, out + err)
                        self.assertIn("overall: OK", out)
                        self.assertNotIn("Traceback", out + err)
            finally:
                os.chdir(previous)

    def test_desktop_fixture_is_labelled_and_attention_only(self):
        data = json.loads(DESKTOP_FIXTURE.read_text(encoding="utf-8"))
        expected_pass = sum(
            1 for row in data["results"] if row["status"] in ("PASS", "PASS-FALLBACK")
        )
        code, out, err = run_main(["validate-report", str(DESKTOP_FIXTURE)])
        self.assertEqual(code, 0, err)
        self.assertIn("labels: desktop, vulkan_impl=software:llvmpipe", out)
        self.assertIn("baseline: none (desktop reports are correctness-only)", out)
        self.assertIn("overall: ATTENTION", out)
        self.assertIn(f"PASS={expected_pass}", out)
        self.assertNotIn("Traceback", out + err)

    def test_folder_skips_state_sidecars_and_hidden_files(self):
        with tempfile.TemporaryDirectory() as td:
            folder = Path(td) / "reports"
            folder.mkdir()
            (folder / "clean.json").write_bytes(fixture_bytes())
            (folder / "stray.state.json").write_text("not json", encoding="utf-8")
            (folder / ".hidden.json").write_text("not json", encoding="utf-8")
            (folder / "notes.txt").write_text("ignored", encoding="utf-8")
            code, out, err = run_main(["validate-report", str(folder)])
        self.assertEqual(code, 0, err)
        self.assertEqual(out.count("report: "), 1)
        self.assertIn("overall: OK", out)
        self.assertNotIn("INVALID", out)

    def test_zip_sidecar_is_extracted_but_not_judged_as_a_report(self):
        sidecar = json.dumps(
            {"format": "peanuts-testlab-state/1", "injected": "slow"}
        ).encode("utf-8")
        with tempfile.TemporaryDirectory() as td:
            archive = write_zip(
                Path(td) / "with-sidecar.zip",
                [
                    ("report.json", fixture_bytes()),
                    ("report.json.state.json", sidecar),
                ],
            )
            code, out, err = run_main(["validate-report", str(archive)])
        self.assertEqual(code, 0, err)
        self.assertEqual(out.count("report: "), 1)
        self.assertIn("labels: device, headless, injected=slow", out)
        self.assertIn("overall: ATTENTION (injected=slow)", out)


class ZipSafetyTests(unittest.TestCase):
    def test_unsafe_entries_are_rejected(self):
        unsafe_names = [
            "../escape.json",
            "/absolute.json",
            "dir/../../escape.json",
            "..\\windows.json",
            "C:/drive.json",
            "bad\nname.json",
        ]
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            for index, name in enumerate(unsafe_names):
                with self.subTest(name=name):
                    archive_path = base / f"unsafe-{index}.zip"
                    write_zip(archive_path, [(name, fixture_bytes())])
                    code, out, err = run_main(["validate-report", str(archive_path)])
                    self.assertEqual(code, 2)
                    self.assertIn("overall: INVALID", out)
                    self.assertIn("unsafe zip entry", out)
                    self.assertNotIn("Traceback", out + err)

            symlink_path = base / "symlink.zip"
            with zipfile.ZipFile(symlink_path, "w") as archive:
                info = zipfile.ZipInfo("link.json")
                info.external_attr = (stat.S_IFLNK | 0o777) << 16
                archive.writestr(info, "/etc/passwd")
            code, out, err = run_main(["validate-report", str(symlink_path)])
            self.assertEqual(code, 2)
            self.assertIn("overall: INVALID", out)
            self.assertIn("symlink", out)
            self.assertNotIn("Traceback", out + err)

            duplicate_path = base / "duplicate.zip"
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", UserWarning)
                write_zip(
                    duplicate_path,
                    [("dup.json", fixture_bytes()), ("dup.json", fixture_bytes())],
                )
            code, out, err = run_main(["validate-report", str(duplicate_path)])
            self.assertEqual(code, 2)
            self.assertIn("overall: INVALID", out)
            self.assertIn("duplicate zip entry", out)
            self.assertNotIn("Traceback", out + err)

    def test_zip_caps(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            many = base / "many.zip"
            write_zip(
                many,
                [
                    (f"r{index}.json", b"{}")
                    for index in range(ingest.MAX_ZIP_ENTRIES + 1)
                ],
                compression=zipfile.ZIP_STORED,
            )
            code, out, err = run_main(["validate-report", str(many)])
            self.assertEqual(code, 2, err)
            self.assertIn("too many entries", out)
            self.assertNotIn("Traceback", out + err)

            big_entry = base / "big-entry.zip"
            write_zip(
                big_entry,
                [("big.json", b"x" * 2048)],
                compression=zipfile.ZIP_STORED,
            )
            with mock.patch.object(ingest, "MAX_ZIP_FILE_BYTES", 1024):
                code, out, err = run_main(["validate-report", str(big_entry)])
            self.assertEqual(code, 2, err)
            self.assertIn("zip entry too large", out)
            self.assertNotIn("Traceback", out + err)

            total = base / "total.zip"
            write_zip(
                total,
                [("a.json", b"x" * 200), ("b.json", b"y" * 200)],
                compression=zipfile.ZIP_STORED,
            )
            with mock.patch.object(ingest, "MAX_ZIP_TOTAL_BYTES", 300):
                code, out, err = run_main(["validate-report", str(total)])
            self.assertEqual(code, 2, err)
            self.assertIn("uncompressed size too large", out)
            self.assertNotIn("Traceback", out + err)

            ratio = base / "ratio.zip"
            write_zip(
                ratio,
                [("bomb.json", b"a" * (1024 * 1024))],
                compression=zipfile.ZIP_DEFLATED,
            )
            code, out, err = run_main(["validate-report", str(ratio)])
            self.assertEqual(code, 2, err)
            self.assertIn("compression ratio too high", out)
            self.assertNotIn("Traceback", out + err)

    def test_non_json_entries_do_not_trip_extraction_caps(self):
        log = b"log line\n" * (10 * 1024 * 1024 // 9 + 1)
        with tempfile.TemporaryDirectory() as td:
            archive = write_zip(
                Path(td) / "report-with-log.zip",
                [
                    ("conformance-report.json", fixture_bytes()),
                    ("run.log", log),
                ],
                compression=zipfile.ZIP_DEFLATED,
            )
            code, out, err = run_main(["validate-report", str(archive)])
        self.assertEqual(code, 0, out + err)
        self.assertIn("overall: OK", out)
        self.assertNotIn("INVALID", out)
        self.assertEqual(out.count("report: "), 1)

    def test_zip_entries_are_extracted_under_generated_names(self):
        with tempfile.TemporaryDirectory() as td:
            archive = write_zip(
                Path(td) / "reserved.zip",
                [
                    ("CON.json", fixture_bytes()),
                    ("nested/report.json", fixture_bytes()),
                ],
            )
            with ingest.collect_reports(str(archive)) as inputs:
                self.assertEqual(len(inputs.reports), 2)
                names = [item.path.name for item in inputs.reports]
                for name in names:
                    self.assertRegex(name, r"^report-\d{4}\.json$")
                self.assertEqual(len(set(names)), len(names))
                labels = [item.label for item in inputs.reports]
                self.assertTrue(labels[0].endswith(":CON.json"))
                self.assertTrue(labels[1].endswith(":nested/report.json"))
                paths = [item.path for item in inputs.reports]
            for path in paths:
                self.assertFalse(path.exists())
        with tempfile.TemporaryDirectory() as td:
            archive = write_zip(
                Path(td) / "con.json.zip", [("CON.json", fixture_bytes())]
            )
            code, out, err = run_main(["validate-report", str(archive)])
        self.assertEqual(code, 0, out + err)
        self.assertIn(":CON.json", out)
        self.assertIn("overall: OK", out)

    def test_folder_walk_skips_symlinks(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            outside = base / "outside"
            outside.mkdir()
            (outside / "linked.json").write_bytes(fixture_bytes())
            folder = base / "reports"
            folder.mkdir()
            try:
                (folder / "pw.json").symlink_to(outside / "linked.json")
                (folder / "linkdir").symlink_to(outside, target_is_directory=True)
            except (OSError, NotImplementedError):
                self.skipTest("symlinks are not available here")
            code, out, err = run_main(["validate-report", str(folder)])
            self.assertEqual(code, 2, out + err)
            self.assertIn("no report JSON", out)
            self.assertNotIn("invalid JSON", out)
            self.assertNotIn("Traceback", out + err)
            (folder / "real.json").write_bytes(fixture_bytes())
            code, out, err = run_main(["validate-report", str(folder)])
            self.assertEqual(code, 0, out + err)
            self.assertEqual(out.count("report: "), 1)
            self.assertNotIn("pw.json", out)
            self.assertNotIn("linked.json", out)

    def test_folder_file_count_is_capped(self):
        with tempfile.TemporaryDirectory() as td:
            folder = Path(td) / "many"
            folder.mkdir()
            for index in range(ingest.MAX_ZIP_ENTRIES + 1):
                (folder / f"r{index}.json").write_bytes(b"{}")
            code, out, err = run_main(["validate-report", str(folder)])
        self.assertEqual(code, 2, out + err)
        self.assertIn("too many files", out)
        self.assertIn(
            f"{ingest.MAX_ZIP_ENTRIES + 1} > {ingest.MAX_ZIP_ENTRIES}", out
        )
        self.assertNotIn("Traceback", out + err)

    def test_bidi_and_format_characters_are_stripped_from_labels(self):
        entry = "r\u202e.json"
        with tempfile.TemporaryDirectory() as td:
            archive = write_zip(
                Path(td) / "bidi.zip", [(entry, fixture_bytes())]
            )
            code, out, err = run_main(["validate-report", str(archive)])
        self.assertEqual(code, 0, out + err)
        self.assertIn("overall: OK", out)
        self.assertNotIn("\u202e", out)
        self.assertIn(":r.json", out)

    def test_extracted_temp_dir_is_cleaned_up_on_an_error_path(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            archive = base / "duplicate.zip"
            with warnings.catch_warnings():
                warnings.simplefilter("ignore", UserWarning)
                write_zip(
                    archive,
                    [("dup.json", fixture_bytes()), ("dup.json", fixture_bytes())],
                )
            scratch = base / "scratch"
            scratch.mkdir()
            with mock.patch.object(tempfile, "tempdir", str(scratch)):
                code, out, err = run_main(["validate-report", str(archive)])
            self.assertEqual(code, 2, out + err)
            self.assertIn("duplicate zip entry", out)
            self.assertEqual(list(scratch.glob("testlab-report-*")), [])

    def test_bad_zip_and_empty_inputs_are_invalid(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            not_zip = base / "not-a-zip.zip"
            not_zip.write_text("not a zip", encoding="utf-8")
            no_json = write_zip(
                base / "logs-only.zip",
                [("run.log", b"log line\n")],
                compression=zipfile.ZIP_STORED,
            )
            empty_folder = base / "empty-folder"
            empty_folder.mkdir()
            (empty_folder / "notes.txt").write_text("nothing", encoding="utf-8")
            missing = base / "missing.json"
            for label, target, needle in (
                ("bad zip", not_zip, "invalid zip"),
                ("no json", no_json, "no report JSON"),
                ("empty folder", empty_folder, "no report JSON"),
                ("missing", missing, "not found"),
            ):
                with self.subTest(case=label):
                    code, out, err = run_main(["validate-report", str(target)])
                    self.assertEqual(code, 2)
                    self.assertIn("overall: INVALID", out)
                    self.assertIn(needle, out)
                    self.assertNotIn("Traceback", out + err)

    def test_corrupt_deflate_bad_utf8_encrypted_and_truncated_zips_are_invalid(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            unsupported = base / "unsupported.zip"
            with zipfile.ZipFile(unsupported, "w", compression=zipfile.ZIP_BZIP2) as archive:
                archive.writestr("report.json", fixture_bytes())
            truncated = write_zip(base / "truncated.zip", [("report.json", fixture_bytes())])
            raw = truncated.read_bytes()
            truncated.write_bytes(raw[: max(1, len(raw) // 2)])
            cases = (
                ("corrupt deflate", corrupt_deflate_zip(base / "corrupt.zip"), "corrupt compressed entry"),
                ("bad UTF-8 name", bad_utf8_name_zip(base / "bad-utf8.zip"), "UTF-8"),
                ("encrypted", encrypted_zip(base / "encrypted.zip"), "encrypted"),
                ("unsupported compression", unsupported, "compression"),
                ("truncated", truncated, "invalid zip"),
            )
            for label, target, needle in cases:
                with self.subTest(case=label):
                    code, out, err = run_main(["validate-report", str(target)])
                    self.assertEqual(code, 2, out + err)
                    self.assertIn("overall: INVALID", out)
                    self.assertIn(needle, out)
                    self.assertNotIn("Traceback", out + err)

    def test_any_untrusted_read_exception_becomes_invalid(self):
        exceptions = (
            ("BadZipFile", zipfile.BadZipFile("broken")),
            ("zlib.error", zlib.error("invalid block type")),
            (
                "UnicodeDecodeError",
                UnicodeDecodeError("utf-8", b"\xff", 0, 1, "invalid start byte"),
            ),
            ("OSError", OSError("permission denied")),
            ("EOFError", EOFError("unexpected end of file")),
            ("NotImplementedError", NotImplementedError("unsupported compression")),
            ("RuntimeError", RuntimeError("encrypted entry")),
        )
        with tempfile.TemporaryDirectory() as td:
            archive = write_zip(
                Path(td) / "report.zip",
                [("report.json", fixture_bytes())],
            )
            for label, exc in exceptions:
                with self.subTest(case=label):
                    with mock.patch.object(zipfile.ZipFile, "open", side_effect=exc):
                        code, out, err = run_main(["validate-report", str(archive)])
                    self.assertEqual(code, 2, out + err)
                    self.assertIn("overall: INVALID", out)
                    self.assertNotIn("Traceback", out + err)
            with self.subTest(case="constructor OSError"):
                with mock.patch.object(zipfile, "ZipFile", side_effect=OSError("cannot open")):
                    code, out, err = run_main(["validate-report", str(archive)])
                self.assertEqual(code, 2, out + err)
                self.assertIn("overall: INVALID", out)
                self.assertIn("cannot read zip archive", out)
                self.assertNotIn("Traceback", out + err)

    def test_folder_with_bad_zip_still_judges_good_reports(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            folder = base / "drop"
            folder.mkdir()
            (folder / "good.json").write_bytes(fixture_bytes())
            write_zip(folder / "good-archive.zip", [("report.json", fixture_bytes())])
            corrupt_deflate_zip(folder / "bad-deflate.zip")
            bad_utf8_name_zip(folder / "bad-utf8.zip")
            encrypted_zip(folder / "bad-encrypted.zip")
            (folder / "notes.txt").write_text("ignored", encoding="utf-8")

            code, out, err = run_main(["validate-report", str(folder)])
            self.assertEqual(code, 2, out + err)
            self.assertNotIn("Traceback", out + err)
            self.assertEqual(out.count("report: "), 5)
            self.assertEqual(out.count("overall: OK"), 2)
            self.assertEqual(out.count("overall: INVALID"), 3)
            self.assertIn("report: good.json", out)
            self.assertIn("report: good-archive.zip:report.json", out)
            self.assertIn("report: bad-deflate.zip", out)
            self.assertIn("report: bad-utf8.zip", out)
            self.assertIn("report: bad-encrypted.zip", out)
            self.assertNotIn(str(folder), out)
            self.assertNotIn(str(base), out)

            for fmt in ("tsv", "md"):
                with self.subTest(format=fmt):
                    code, out, err = run_main(
                        ["validate-report", str(folder), "--format", fmt]
                    )
                    self.assertEqual(code, 2, out + err)
                    self.assertNotIn("Traceback", out + err)
                    lines = out.splitlines()
                    if fmt == "tsv":
                        self.assertEqual(len(lines), 6)
                        self.assertEqual(out.count("\tINVALID\t"), 3)
                    else:
                        self.assertEqual(lines[0], MD_HEADER)
                        self.assertEqual(lines[1], MD_SEPARATOR)
                        self.assertEqual(len(lines), 7)
                        self.assertEqual(out.count("| INVALID \\("), 3)

    def test_labels_are_file_names_capped_without_local_paths(self):
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            folder = base / "some" / "deep"
            folder.mkdir(parents=True)
            report_path = folder / "conformance-report.json"
            report_path.write_bytes(fixture_bytes())

            code, out, err = run_main(["validate-report", str(report_path)])
            self.assertEqual(code, 0, err)
            self.assertIn("report: conformance-report.json", out)
            self.assertNotIn(str(base), out)

            archive = write_zip(
                base / "archive.zip",
                [("reports/conformance-report.json", fixture_bytes())],
            )
            code, out, err = run_main(["validate-report", str(archive)])
            self.assertEqual(code, 0, err)
            self.assertIn("report: archive.zip:reports/conformance-report.json", out)
            self.assertNotIn(str(base), out)

            code, out, err = run_main(["validate-report", str(folder)])
            self.assertEqual(code, 0, err)
            self.assertIn("report: conformance-report.json", out)
            self.assertNotIn(str(base), out)

            missing = folder / "missing.json"
            code, out, err = run_main(["validate-report", str(missing)])
            self.assertEqual(code, 2, out + err)
            self.assertIn("report: missing.json", out)
            self.assertNotIn(str(base), out)

            long_entry = "x" * 300 + ".json"
            long_zip = write_zip(
                base / "long.zip", [(long_entry, fixture_bytes())]
            )
            code, out, err = run_main(["validate-report", str(long_zip)])
            self.assertEqual(code, 0, out + err)
            label_line = next(
                line for line in out.splitlines() if line.startswith("report: ")
            )
            label = label_line[len("report: ") :]
            self.assertLessEqual(len(label), ingest.MAX_LABEL_CHARS)
            self.assertTrue(label.endswith("..."))
            self.assertNotIn(long_entry, out)
            code, out, err = run_main(
                ["validate-report", str(long_zip), "--format", "tsv"]
            )
            self.assertEqual(code, 0, err)
            cells = out.splitlines()[1].split("\t")
            self.assertLessEqual(len(cells[0]), ingest.MAX_LABEL_CHARS)

    def test_utf8_output_works_on_a_non_utf8_console(self):
        data = fixture_report()
        data["device"]["model"] = "Xiaomi 小米 测试"
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "chinese.json"
            path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")
            raw_out = io.BytesIO()
            raw_err = io.BytesIO()
            stdout = io.TextIOWrapper(raw_out, encoding="cp1252", write_through=True)
            stderr = io.TextIOWrapper(raw_err, encoding="cp1252", write_through=True)
            previous_out, previous_err = sys.stdout, sys.stderr
            try:
                sys.stdout, sys.stderr = stdout, stderr
                code = testlab.main(["validate-report", str(path)])
                stdout.flush()
                stderr.flush()
            finally:
                sys.stdout, sys.stderr = previous_out, previous_err
            text = raw_out.getvalue().decode("utf-8")
            error_text = raw_err.getvalue().decode("utf-8", errors="replace")
            self.assertEqual(code, 0, error_text)
            self.assertIn("Xiaomi 小米 测试", text)
            self.assertIn("overall: OK", text)

    def test_rust_binary_gets_utf8_environment(self):
        from testlab import cli as testlab_cli

        observed: dict[str, str | None] = {}

        def fake_judge(argv: list[str]) -> subprocess.CompletedProcess[str]:
            for key in ("PYTHONIOENCODING", "PYTHONUTF8", "LC_ALL", "LANG"):
                observed[key] = os.environ.get(key)
            return subprocess.CompletedProcess(
                argv,
                0,
                stdout="```text\nreport: report.json\noverall: OK\n```\n",
                stderr="",
            )

        previous = {
            key: os.environ.get(key)
            for key in ("PYTHONIOENCODING", "PYTHONUTF8", "LC_ALL", "LANG")
        }
        try:
            with mock.patch.object(testlab_cli, "_judge_proc", side_effect=fake_judge):
                code, out, err = run_main(
                    ["validate-report", str(REPORT_FIXTURE)]
                )
        finally:
            after = {
                key: os.environ.get(key)
                for key in ("PYTHONIOENCODING", "PYTHONUTF8", "LC_ALL", "LANG")
            }
        self.assertEqual(code, 0, err)
        self.assertIn("overall: OK", out)
        self.assertEqual(observed["PYTHONIOENCODING"], "utf-8")
        self.assertEqual(observed["PYTHONUTF8"], "1")
        self.assertEqual(after, previous)

    def test_extracted_temp_dir_is_cleaned_up(self):
        with tempfile.TemporaryDirectory() as td:
            archive = write_zip(
                Path(td) / "report.zip",
                [("nested/report.json", fixture_bytes())],
            )
            with ingest.collect_reports(str(archive)) as inputs:
                self.assertEqual(len(inputs.reports), 1)
                extracted = inputs.reports[0].path
                self.assertTrue(extracted.is_file())
                self.assertTrue(extracted.parent.is_dir())
            self.assertFalse(extracted.exists())
            self.assertFalse(extracted.parent.exists())


class OutputFormatTests(unittest.TestCase):
    def test_tsv_and_markdown_rows(self):
        data = fixture_report()
        passing_statuses = sum(
            1 for row in data["results"] if row["status"] in ("PASS", "PASS-FALLBACK")
        )
        expected_pass = verdict_pass_count(data)
        code, out, err = run_main(
            ["validate-report", str(REPORT_FIXTURE), "--format", "tsv"]
        )
        self.assertEqual(code, 0, err)
        lines = out.splitlines()
        self.assertEqual(len(lines), 2)
        header = lines[0].split("\t")
        row = lines[1].split("\t")
        self.assertEqual(len(row), len(header))
        self.assertEqual(header[0], "report")
        self.assertEqual(row[header.index("PASS")], str(expected_pass))
        self.assertEqual(row[header.index("overall")], "OK")
        self.assertEqual(row[header.index("registry")], str(len(data["results"])))

        code, out, err = run_main(
            ["validate-report", str(REPORT_FIXTURE), "--format", "md"]
        )
        self.assertEqual(code, 0, err)
        lines = out.splitlines()
        self.assertEqual(len(lines), 3)
        self.assertEqual(lines[0], MD_HEADER)
        self.assertEqual(lines[1], MD_SEPARATOR)
        self.assertIn(
            f"| {passing_statuses}/{len(data['results'])} PASS |", lines[2]
        )

    def test_invalid_rows_in_tsv_and_markdown(self):
        bad = b'{"format": "peanuts-conformance/2", "results": ['
        with tempfile.TemporaryDirectory() as td:
            path = Path(td) / "bad.json"
            path.write_bytes(bad)
            code, out, err = run_main(
                ["validate-report", str(path), "--format", "tsv"]
            )
            self.assertEqual(code, 2, out + err)
            self.assertNotIn("Traceback", out + err)
            lines = out.splitlines()
            self.assertEqual(len(lines), 2)
            header = lines[0].split("\t")
            row = lines[1].split("\t")
            self.assertEqual(len(row), len(header))
            self.assertEqual(row[header.index("overall")], "INVALID")
            self.assertIn("invalid JSON", row[header.index("error")])

            code, out, err = run_main(
                ["validate-report", str(path), "--format", "md"]
            )
            self.assertEqual(code, 2, out + err)
            self.assertNotIn("Traceback", out + err)
            lines = out.splitlines()
            self.assertEqual(len(lines), 3)
            self.assertEqual(lines[0], MD_HEADER)
            self.assertEqual(lines[1], MD_SEPARATOR)
            self.assertIn("| INVALID \\(invalid JSON", lines[2])

    def test_invalid_format_is_rejected_by_argparse(self):
        stderr = io.StringIO()
        with contextlib.redirect_stderr(stderr):
            with self.assertRaises(SystemExit) as ctx:
                testlab.main(
                    ["validate-report", str(REPORT_FIXTURE), "--format", "wide"]
                )
        self.assertEqual(ctx.exception.code, 2)


if __name__ == "__main__":
    unittest.main()
