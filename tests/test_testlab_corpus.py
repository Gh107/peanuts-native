"""testlab corpus: corpus.tsv parsing, nxreplay output parsing and the old/new judgement (no device)."""

from dataclasses import asdict
import hashlib
import io
import json
import shlex
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))

from testlab import corpus  # noqa: E402
from testlab.errors import EnvironmentProblem, InputError  # noqa: E402

def judge(results, baseline, max_spread, expect_fail=()):
    reply = corpus.evaluate(dict(results=[asdict(r) for r in results], baseline=baseline,
                                 max_spread=max_spread, expect_fail=expect_fail))
    return reply["verdicts"], reply["exit_code"], reply["markdown"]


OUT_MATCH = """capture /x/a.nvncap: 0100000000000001 frame 10, build b, host h, chain c (this build: chain c)
replay 1: digest aa == live aa (1920x1080 VkFormat 37) → /o/a.png
replay 1: submits CPU 0.10 ms (recording, 1 submits), GPU 20.00 ms, wall 30 ms to the last fence; 10 draws (0 skipped)
best of the warm replays: submits CPU 0.10 ms, GPU 20.00 ms, wall 30.00 ms
best of the warm replays: submits CPU 0.20 ms, GPU 20.40 ms, wall 31.00 ms
best of the warm replays: submits CPU 0.30 ms, GPU 20.20 ms, wall 32.00 ms
3 of 3 fresh replays match the live frame
exit=0
"""
OUT_DIFF = """replay 1: digest bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb != live cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc
replay 1: 1223 pixels differ from the live frame (largest byte difference 255, x 1-2 y 3-4)
replay 2: 900 pixels differ from the live frame (largest byte difference 9, x 1-2 y 3-4)
best of the warm replays: submits CPU 0.00 ms, GPU 3.65 ms, wall 6 ms
best of the warm replays: submits CPU 0.00 ms, GPU 3.81 ms, wall 6 ms
0 of 2 fresh replays match the live frame
exit=1
"""
OUT_WARM1 = "replay 1: digest bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb != live cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc\nreplay 1: 12 pixels differ from the live frame (largest byte difference 3, x 1-2 y 3-4)\nreplay 1: submits CPU 0.50 ms (recording, 1 submits), GPU 7.25 ms, wall 9 ms to the last fence; 5 draws\nexit=1\n"
OUT_FAIL = "[RED] nxreplay: the capture's command IR is schema 2, this build reads schema 1: capture again\nexit=2\n"


class CorpusTsv(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)

    def write(self, text):
        p = Path(self.tmp.name) / "corpus.tsv"
        p.write_text(text, encoding="utf-8")
        return p

    def test_frame_id(self):
        path = self.write("id\t0100000000000001\tv1\ttitle\t/a\t10\tmali\t\n")
        self.assertEqual([f.id for f in corpus.read_corpus(path)], ["id"])

    def test_rows_and_tags(self):
        p = self.write("# my frames\nid\ttitle_id\tbuild\tscene\tcapture_path\tframe\tdevice_class\ttags\n"
                       "a\t0100000000000001\tv1\ttitle\t/sdcard/a.nvncap\t10\tmali\ttaa,discard\n")
        (f,) = corpus.read_corpus(p)
        self.assertEqual((f.id, f.tags), ("a", ["taa", "discard"]))

    def test_corpus_read(self):
        path = Path(self.tmp.name) / "frames.tsv"
        with self.assertRaisesRegex(InputError, "frames.tsv"):
            corpus.read_corpus(path)
        path.write_bytes(b"\xff")
        with self.assertRaisesRegex(InputError, "frames.tsv"):
            corpus.read_corpus(path)

    def test_bad_rows_are_refused(self):
        for bad in ["a\t01\tv\ts\t/x\t1\tm\t\n", "a\t0100000000000001\tv\ts\trel/x\t1\tm\t\n", "a\t0100000000000001\tv\ts\t/x\n",
                    "a\t0100000000000001\tv\ts\t/x\t1\tm\t\na\t0100000000000001\tv\ts\t/y\t1\tm\t\n", "# only a comment\n",
                    "../a\t0100000000000001\tv\ts\t/x\t1\tm\t\n"]:
            with self.assertRaises(InputError, msg=bad):
                corpus.read_corpus(self.write(bad))


class Variants(unittest.TestCase):
    def test_variant_with_settings(self):
        v = corpus.parse_variant("poison=E:/b/new,DM_RG_POISON=1,DM_VK_X=2")
        self.assertEqual((v.name, str(v.path).replace("\\", "/"), v.env), ("poison", "E:/b/new", {"DM_RG_POISON": "1", "DM_VK_X": "2"}))
        for bad in ["new", "cap=/a", "1x=/a", "new=/a,lower=1", "new=/a,NOVALUE"]:
            with self.assertRaises(InputError, msg=bad):
                corpus.parse_variant(bad)


class Parse(unittest.TestCase):
    def test_match(self):
        r = corpus.parse_replay(OUT_MATCH, "a", "new")
        self.assertEqual((r.exit, r.matched, r.processes, r.max_pixels), (0, 3, 3, 0))
        self.assertEqual(r.gpu_ms, 20.2)
        self.assertAlmostEqual(r.gpu_spread_pct, 1.98, places=2)
        self.assertEqual(r.cpu_ms, 0.2)

    def test_diff_and_fail(self):
        r = corpus.parse_replay(OUT_DIFF, "a", "new")
        self.assertEqual((r.exit, r.max_pixels, r.matched, r.processes), (1, 1223, 0, 2))
        f = corpus.parse_replay(OUT_FAIL, "a", "new")
        self.assertEqual(f.exit, 2)
        self.assertIn("schema 2", f.note)
        self.assertIsNone(f.gpu_ms)
        self.assertEqual(corpus.parse_replay("garbage", "a", "new").exit, 2)

    def test_one_warm_replay_and_zero_gpu(self):
        r = corpus.parse_replay(OUT_WARM1, "a", "new")
        self.assertEqual((r.exit, r.gpu_ms, r.cpu_ms, r.gpu_spread_pct, r.max_pixels), (1, 7.25, 0.5, 0.0, 12))
        z = corpus.parse_replay(OUT_MATCH.replace("GPU 20.00", "GPU 0.00").replace("GPU 20.40", "GPU 0.00").replace("GPU 20.20", "GPU 0.00"), "a", "new")
        self.assertIsNone(z.gpu_ms)

    def test_median_preferred_over_best_when_present(self):
        with_med = OUT_MATCH.replace(
            "best of the warm replays: submits CPU 0.10 ms, GPU 20.00 ms, wall 30.00 ms",
            "best of the warm replays: submits CPU 0.10 ms, GPU 10.00 ms, wall 30.00 ms\nmedian of the warm replays: submits CPU 0.15 ms, GPU 20.00 ms, wall 30.50 ms",
        )
        r = corpus.parse_replay(with_med, "a", "new")
        self.assertEqual(r.gpu_ms, 20.0)


    def test_an_exit_without_a_picture_is_no_difference(self):   # libnxhost.so that does not load: exit 1, as for a frame that differs
        r = corpus.parse_replay("CANNOT LINK EXECUTABLE: library not found\nexit=1\n", "a", "new")
        self.assertEqual((r.exit, "CANNOT LINK" in r.note), (2, True))


class WarmMedian(unittest.TestCase):
    def test_median_of_the_warm_replays_not_the_best(self):
        line = "replay {}: submits CPU {} ms (recording, 2 submits), GPU {} ms, wall 30 ms to the last fence; 10 draws (0 skipped)"
        proc = lambda k, vals: "\n".join(line.format(k + i, c, g) for i, (c, g) in enumerate(vals)) + "\nbest of the warm replays: submits CPU 0.10 ms, GPU 9.00 ms, wall 30.00 ms\n"
        text = proc(1, [(9.0, 99.0), (0.1, 9.0), (0.3, 20.0), (0.2, 21.0)]) + proc(2, [(9.0, 99.0), (0.2, 19.0), (0.2, 22.0), (0.4, 20.5)]) + "exit=0\n"
        self.assertEqual(corpus.warm_per_process(text), [(0.2, 20.0), (0.2, 20.5)])   # the cold first replay (99 ms) left out, the lucky 9 ms not taken
        r = corpus.parse_replay(text, "a", "new")
        self.assertEqual((r.gpu_ms, r.cpu_ms, r.processes), (20.25, 0.2, 2))
        failed = "capture /x/a.nvncap: t frame 1\n" + line.format(1, 9.0, 99.0) + "\n" + line.format(2, 0.1, 30.0) + "\n"   # a child that stopped without its best-of line
        self.assertEqual(corpus.warm_per_process(failed + "capture /x/a.nvncap: t frame 1\n" + proc(2, [(9.0, 99.0), (0.2, 19.0), (0.2, 21.0)])), [(0.2, 20.0)])
        self.assertEqual(corpus.warm_per_process(OUT_MATCH), [(0.1, 20.0), (0.2, 20.4), (0.3, 20.2)])   # best-of lines alone: their values, as before
        self.assertEqual(corpus.warm_per_process(proc(1, [(9.0, -1.0), (0.1, -1.0)])), [(0.1, -1.0)])   # no GPU time: none, not 0


class Judge(unittest.TestCase):
    def test_new_failure_fails_and_shared_failure_does_not(self):
        res = [corpus.parse_replay(OUT_MATCH, "a", "old"), corpus.parse_replay(OUT_DIFF, "a", "new"),
               corpus.parse_replay(OUT_DIFF, "b", "old"), corpus.parse_replay(OUT_DIFF, "b", "new")]
        rows, rc, md = judge(res, "old", 3.0)
        self.assertEqual(rc, 1)
        v = {(r["frame"], r["variant"]): r for r in rows}
        self.assertEqual(v[("a", "new")]["verdict"], "FAIL")
        self.assertEqual(v[("b", "new")]["verdict"], "SAME")
        self.assertIn("| a | old | 0 | 3/3 | 0 |", md)

    def test_a_dead_device_or_red_baseline_is_not_green(self):
        res = [corpus.parse_replay("", f, v) for f in ("a", "b") for v in ("old", "new")]
        rows, rc, md = judge(res, "old", 3.0)
        self.assertEqual(rc, 1)
        self.assertIn("BASELINE-RED", {r["verdict"] for r in rows})

    def test_more_pixels_or_a_worse_exit_fail(self):
        res = [corpus.parse_replay(OUT_DIFF, "a", "old"), corpus.parse_replay(OUT_DIFF.replace("1223", "5000"), "a", "new"),
               corpus.parse_replay(OUT_DIFF, "b", "old"), corpus.parse_replay(OUT_FAIL, "b", "new")]
        rows, rc, md = judge(res, "old", 3.0)
        self.assertEqual([r["verdict"] for r in rows], ["FAIL", "FAIL"])

    def test_a_crashed_or_missing_baseline_is_red(self):
        for code in ("139", "127", "124"):
            res = [corpus.parse_replay(f"exit={code}\n", "a", "old"), corpus.parse_replay(OUT_DIFF, "a", "new")]
            self.assertEqual(res[0].exit, 2, code)
            rows, rc, md = judge(res, "old", 3.0)
            self.assertEqual(rc, 1, code)
        self.assertEqual(corpus.parse_replay("exit=124\n", "a", "old").note, "timed out on the device")

    def test_warm1_with_repeat_uses_every_process(self):
        r = corpus.parse_replay(OUT_WARM1 + OUT_WARM1.replace("7.25", "8.25"), "a", "new")
        self.assertEqual((r.gpu_ms, r.gpu_spread_pct), (7.75, 12.9))

    def test_the_gate_compares_old_and_new_digests(self):   # render-graph spec 03: the new path draws each frame as the old one did
        A, B = "a" * 64, "b" * 64
        def out(d, shadow=""):
            return (f"replay 1: digest {d} == live {A} (1920x1080 VkFormat 37)\nreplay 2: digest {d} == live {A} (1920x1080 VkFormat 37)\n"
                    f"best of the warm replays: submits CPU 0.10 ms, GPU 20.00 ms, wall 30.00 ms\n{shadow}exit=0\n")
        old = corpus.parse_replay(out(A), "f", "old")
        same = corpus.parse_replay(out(A, "[dm] [vk] render graph comparison: 1 submissions (0 uncertain, 0 failed), pass ends matched 3, wrong_cause 0\n"), "f", "new")
        old1 = corpus.parse_replay(out(A).replace("exit=0", "exit=1"), "f", "old")   # both differ from the live frame (exit 1), but not alike
        other = corpus.parse_replay(out(B).replace("exit=0", "exit=1"), "f", "new")
        self.assertEqual((old.digests, same.shadow[:13]), ([A], "1 submissions"))
        rows, bad, md = judge([old, same], "old", 100.0)
        self.assertEqual((rows[0]["verdict"], bad), ("PASS", 0))
        rows, bad, md = judge([old1, other], "old", 100.0)
        self.assertEqual((rows[0]["verdict"], bad), ("FAIL", 1))
        self.assertIn("digest bbbbbbbbbbbb differs", rows[0]["why"])
        new_ok = corpus.parse_replay(out(B), "f", "new")   # within --max-pixels of the live frame (exit 0) but not the old path's frame: fails too
        self.assertEqual(judge([old, new_ok], "old", 100.0)[0][0]["verdict"], "FAIL")
        two = corpus.parse_replay(out(A).replace("replay 2: digest " + A, "replay 2: digest " + B), "f", "old")   # an unstable baseline: no digest gate
        rows = judge([two, new_ok], "old", 100.0)[0]
        self.assertEqual(rows[0]["verdict"], "PASS"); self.assertIn("digest gate skipped", rows[0]["why"])
        self.assertIn("| f | new | 1 submissions", judge([old, same], "old", 100.0)[2])

    def test_poison_must_differ(self):
        res = [corpus.parse_replay(OUT_MATCH, "a", "old"), corpus.parse_replay(OUT_MATCH, "a", "poison"),
               corpus.parse_replay(OUT_MATCH, "b", "old"), corpus.parse_replay(OUT_DIFF, "b", "poison")]
        rows, rc, md = judge(res, "old", 99.0, ("poison",))
        self.assertEqual([r["verdict"] for r in rows], ["FAIL", "PASS"])
        with self.assertRaises(InputError):
            judge(res, "nope", 3.0)

    def test_unstable_gpu(self):
        res = [corpus.parse_replay(OUT_MATCH, "a", "old"), corpus.parse_replay(OUT_MATCH.replace("20.40", "25.00"), "a", "new")]
        rows, rc, md = judge(res, "old", 3.0)
        self.assertEqual((rc, rows[0]["verdict"]), (0, "UNSTABLE"))
        self.assertEqual(rows[0]["gpu_delta_pct"], 0.0)

    def test_missing_gpu_time_has_no_delta(self):
        for base, new in [(10, 0), (0, 10), (10, -1), (None, 10)]:
            results = [corpus.Result("a", "old", 0, gpu_ms=base), corpus.Result("a", "new", 0, gpu_ms=new)]
            rows, _, _ = judge(results, "old", 3)
            self.assertIsNone(rows[0]["gpu_delta_pct"])

    def test_warm_median_takes_precedence(self):
        text = OUT_MATCH + "median of the warm replays: submits CPU 1.50 ms, GPU 8.00 ms\n"
        r = corpus.parse_replay(text, "a", "new")
        self.assertEqual((r.cpu_ms, r.gpu_ms, r.gpu_spread_pct), (1.5, 8.0, 0.0))

    def test_reject_incomplete_or_duplicate_reports(self):
        rows = [dict(frame=f, variant=v, exit=0) for f in ("a", "b") for v in ("old", "new")]
        for report in (dict(results=rows[1:]), dict(results=rows[:-1]), dict(results=rows + rows[:1]),
                       dict(results=rows[::2]), dict(results=rows, frames=["a", "b", "c"]),
                       dict(results=rows, variants=[dict(name=v) for v in ("old", "new", "missing")]),
                       dict(results=rows, expect_fail=["old"]), dict(results=rows, schema="unknown")):
            with self.subTest(report=report), self.assertRaises(InputError):
                corpus.evaluate(report)

    def test_replay_counts(self):
        from testlab.cli import build_parser
        for flag in ("--warm", "--repeat"):
            args = build_parser().parse_args(["corpus", "job", "--job", "unused", "--variant",
                                             "old=build", "--corpus", "unused", flag, "0"])
            with mock.patch.object(corpus, "read_corpus", side_effect=AssertionError), self.assertRaises(InputError):
                corpus.cmd_corpus(args)

    def test_run_and_rejudge_settings(self):
        from testlab.cli import build_parser
        parser = build_parser()
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            for name in ("nxreplay", "libnxhost.so"):
                (root / name).touch()
            tsv = root / "corpus.tsv"
            tsv.write_text("a\t0100000000000001\tv\ts\t/a\t1\tmali\t\n", encoding="utf-8")
            results = [corpus.Result("a", "ref", 0, gpu_ms=10),
                       corpus.Result("a", "probe", 0, gpu_ms=11, gpu_spread_pct=4)]
            args = parser.parse_args(["corpus", "run", "--corpus", str(tsv), "--out", d,
                                      "--variant", f"ref={d}", "--variant", f"probe={d}",
                                      "--baseline", "ref", "--expect-fail", "probe", "--max-spread", "5"])
            with mock.patch.object(corpus, "run", return_value=results), mock.patch("sys.stdout", new=io.StringIO()):
                self.assertEqual(corpus.cmd_corpus(args), 1)
            path = root / "corpus-report.json"
            report = json.loads(path.read_text(encoding="utf-8"))
            self.assertEqual(report["frames"], ["a"])
            self.assertEqual(report["verdicts"][0]["gpu_delta_pct"], 10)
            for flags, code, verdict in [([], 1, "FAIL"), (["--no-expect-fail"], 0, "PASS"),
                                         (["--no-expect-fail", "--max-spread", "3"], 0, "UNSTABLE"),
                                         (["--baseline", "probe", "--expect-fail", "ref"], 1, "FAIL")]:
                with self.subTest(flags=flags), mock.patch("sys.stdout", new=io.StringIO()) as out:
                    self.assertEqual(corpus.cmd_corpus(parser.parse_args(["corpus", "judge", str(path), *flags])), code)
                    self.assertIn(verdict, out.getvalue())

    def test_judge_reads_a_report(self):
        res = [corpus.parse_replay(OUT_MATCH, "a", "old"), corpus.parse_replay(OUT_FAIL, "a", "new")]
        with tempfile.TemporaryDirectory() as d:
            p = Path(d) / "r.json"
            p.write_text(json.dumps({"results": [r.__dict__ for r in res]}), encoding="utf-8")
            args = type("A", (), {"corpus_cmd": "judge", "report": str(p), "baseline": "old", "max_spread": 3.0, "expect_fail": []})
            self.assertEqual(corpus.cmd_corpus(args), 1)


class Stored(unittest.TestCase):
    """--save-baseline, --against and --max-slower"""
    FRAME = "a\t0100000000000001\tv\ts\t/a\t1\tmali\t\n"

    def cmd(self, results, *flags):
        from testlab.cli import build_parser
        args = build_parser().parse_args(["corpus", "run", "--corpus", str(self.d / "corpus.tsv"), "--out", str(self.d), "--variant", f"new={self.d}", *flags])
        now = lambda serial, frames, v, warm, repeat: dict(self.now, warm=warm, repeat=repeat, captures={f.id: f.capture_path for f in frames})
        with mock.patch.object(corpus, "run", return_value=results), mock.patch.object(corpus, "_setting", side_effect=now), \
                mock.patch("sys.stdout", new=io.StringIO()) as out:
            return corpus.cmd_corpus(args), out.getvalue()

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.d, self.now = Path(tmp.name), {"device": "a/b/c:16", "driver": ""}
        for name in ("nxreplay", "libnxhost.so"):
            (self.d / name).touch()
        (self.d / "corpus.tsv").write_text(self.FRAME, encoding="utf-8")
        self.base = str(self.d / "base.json")

    def res(self, **kw):
        return [corpus.Result("a", "new", **{"exit": 0, "gpu_ms": 10.0, "gpu_spread_pct": 1.0, "digests": ["aa"], **kw})]

    def test_baseline_drivers(self):
        with mock.patch.object(corpus, "_check_variant", side_effect=AssertionError):
            with self.assertRaisesRegex(InputError, "driver"):
                self.cmd(self.res(), "--against", self.base, "--variant", f"other={self.d},DM_VK_DRIVER=custom")

    def test_one_build_against_the_stored_results(self):
        self.assertEqual(self.cmd(self.res(), "--save-baseline", self.base)[0], 0)
        for kw, code, says in (({}, 0, "PASS"), ({"digests": ["bb"]}, 1, "digest"), ({"exit": 2}, 1, "FAIL"), ({"gpu_ms": 10.4}, 0, "PASS"),
                               ({"gpu_ms": 11.0}, 1, "GPU time +10.0 %"), ({"gpu_ms": 11.0, "gpu_spread_pct": 12.0}, 1, "NOISY"), ({"gpu_ms": None}, 1, "NOISY"), ({"gpu_ms": 8.0}, 0, "PASS")):
            with self.subTest(kw):
                rc, out = self.cmd(self.res(**kw), "--against", self.base, "--max-slower", "5")
                self.assertEqual(rc, code, out)
                self.assertIn(says, out)
        self.assertEqual(self.cmd(self.res(gpu_ms=20.0), "--against", self.base)[0], 0)   # without --max-slower only reported

    def test_baseline_rows(self):
        frames = corpus.read_corpus(self.d / "corpus.tsv")
        now = dict(self.now, warm=1, repeat=1, captures={"a": "/a"})
        row = asdict(self.res()[0])
        for results in ([row, row], [{}]):
            data = dict(schema=corpus.BASE_SCHEMA, results=results, setting=now, env={})
            Path(self.base).write_text(json.dumps(data), encoding="utf-8")
            with self.assertRaises(InputError):
                corpus.load_baseline(Path(self.base), frames, now, {})

    def test_what_cannot_be_compared_is_refused(self):
        for kw in ({"exit": 2}, {"digests": ["aa", "bb"]}, {"digests": []}, {"gpu_ms": None}, {"gpu_spread_pct": 40.0}):
            self.assertEqual(self.cmd(self.res(**kw), "--save-baseline", self.base)[0], 1)
            self.assertFalse(Path(self.base).exists())
        self.cmd(self.res(), "--save-baseline", self.base)
        with self.assertRaises(InputError):
            self.cmd(self.res(), "--against", self.base, "--warm", "9")
        (self.d / "corpus.tsv").write_text(self.FRAME + self.FRAME.replace("a", "b", 1), encoding="utf-8")
        with self.assertRaises(InputError):   # a frame the baseline has not
            self.cmd(self.res(), "--against", self.base)
        (self.d / "corpus.tsv").write_text(self.FRAME, encoding="utf-8")
        for key, other in (("device", "a/b/c:17"), ("driver", "/data/turnip")):
            with mock.patch.dict(self.now, {key: other}), self.assertRaises(InputError):
                self.cmd(self.res(), "--against", self.base)
        (self.d / "corpus.tsv").write_text(self.FRAME.replace("/a", "/other"), encoding="utf-8")   # another capture under the same id
        with self.assertRaises(InputError):
            self.cmd(self.res(), "--against", self.base)


class Device(unittest.TestCase):
    """run() against a fake adb"""

    def test_a_non_debuggable_app_gives_no_profile(self):
        def fake(serial, *args, timeout=600, binary=False):
            out = b"run-as: package not debuggable: x" if binary else ""
            return subprocess.CompletedProcess(args, 0 if not binary else 1, out, b"" if binary else "")
        with tempfile.TemporaryDirectory() as d, mock.patch.object(corpus, "_adb", side_effect=fake):
            with self.assertRaises(InputError) as e:
                corpus._profile("s", "p", "0100000000000001", Path(d))
            self.assertIn("not debuggable", str(e.exception))

    def test_replay_pictures(self):
        def fake(serial, *args, **kwargs):
            return subprocess.CompletedProcess(args, int(args[0] == "pull"), "exit=0", "")

        with tempfile.TemporaryDirectory() as tmp, mock.patch.object(corpus, "_adb", side_effect=fake), \
                mock.patch.object(corpus, "_push_checked"), mock.patch.object(corpus, "_profile", return_value="profile"):
            root = Path(tmp)
            for name in ("nxreplay", "libnxhost.so"):
                (root / name).touch()
            frame = corpus.Frame("a", "0100000000000001", "v", "s", "/a", "1", "gpu", [])
            with self.assertRaises(EnvironmentProblem):
                corpus.run([frame], [corpus.Variant("old", root)], "s", "p", 1, 1, root, pictures=True)

    def test_an_offline_device_stops_the_run(self):
        def fake(serial, *args, timeout=600, binary=False):
            return subprocess.CompletedProcess(args, 1, "", "error: device offline")
        with tempfile.TemporaryDirectory() as d:
            v = Path(d) / "v"
            v.mkdir()
            for f in ("nxreplay", "libnxhost.so"):
                (v / f).write_bytes(b"x")
            frame = corpus.Frame("a", "0100000000000001", "v", "s", "/sdcard/a.nvncap", "1", "m", [])
            with mock.patch.object(corpus, "_adb", side_effect=fake), self.assertRaises(EnvironmentProblem):
                corpus.run([frame], [corpus.Variant("old", v)], "s", "p", 1, 1, Path(d) / "out")

    def test_captures_of_this_computer_take_turns_on_the_device(self):
        there, seen = {}, []
        def fake(serial, *args, timeout=600, binary=False):
            out, cmd = "", args[-1]
            if args[0] == "push": there[args[2]] = hashlib.md5(Path(args[1]).read_bytes()).hexdigest()
            elif cmd.startswith("md5sum"): out = there.get(shlex.split(cmd)[1], "") + "  x"
            elif cmd.startswith("df"): out = f"Filesystem 1K-blocks Used Available Use%\n/dev/x 9 9 {self.free} 1% /data\n"
            elif cmd.startswith(f"rm -rf {corpus.REMOTE}/cap"):
                for k in [k for k in there if "/cap/" in k]: del there[k]
            elif "./nxreplay" in cmd:
                seen.append((cmd, sorted(k for k in there if "/cap/" in k)))
                out = OUT_MATCH
            return subprocess.CompletedProcess(args, 0, out, "")
        with tempfile.TemporaryDirectory() as d:
            v = Path(d) / "v"
            v.mkdir()
            for f in ("nxreplay", "libnxhost.so"):
                (v / f).write_bytes(b"x")
            (v / "0100000000000001.profile.bin").write_bytes(corpus.PROFILE_MAGIC)
            for f in ("a.nvncap", "a.dmsh_vk.lib", "b.nvncap"):
                (Path(d) / f).write_bytes(f.encode())
            tsv = Path(d) / "corpus.tsv"
            tsv.write_text("".join(f"{n}\t0100000000000001\tv\ts\t{n}.nvncap\t1\tm\t\n" for n in "ab"), encoding="utf-8")
            frames, self.free = corpus.read_corpus(tsv), 9 << 20
            go = lambda: corpus.run(frames, [corpus.Variant("x", v), corpus.Variant("y", v)], "s", "p", 1, 1, Path(d) / "out")
            with mock.patch.object(corpus, "_adb", side_effect=fake), mock.patch("sys.stdout", new=io.StringIO()):
                self.assertEqual([(r.frame, r.variant) for r in go()], [("a", "x"), ("a", "y"), ("b", "x"), ("b", "y")])
                cap = f"{corpus.REMOTE}/cap/"
                self.assertEqual([s[1] for s in seen], [[cap + "a.dmsh_vk.lib", cap + "a.nvncap"]] * 2 + [[cap + "b.nvncap"]] * 2)
                self.assertIn(f"DM_VK_SHLIB={cap}a.dmsh_vk.lib", seen[0][0])
                self.assertNotIn("DM_VK_SHLIB", seen[2][0])
                self.free = 1000
                with self.assertRaises(EnvironmentProblem):
                    go()

    def test_a_variant_brings_its_own_profile(self):   # the app's profile has another layout than a newer build's: the variant's own is used, no run-as
        calls, files = [], {}
        def fake(serial, *args, timeout=600, binary=False):
            calls.append(args)
            if args[0] == "push": files[args[2]] = hashlib.md5(Path(args[1]).read_bytes()).hexdigest()
            if args[0] == "shell" and args[1].startswith("md5sum"): return subprocess.CompletedProcess(args, 0, files.get(shlex.split(args[1])[1], "") + "  x", "")
            if args[0] == "shell" and "./nxreplay" in args[1]: raise EnvironmentProblem(args[1])
            return subprocess.CompletedProcess(args, 0, b"" if binary else "", b"" if binary else "")
        with tempfile.TemporaryDirectory() as d:
            v = Path(d) / "v"
            v.mkdir()
            for f in ("nxreplay", "libnxhost.so"):
                (v / f).write_bytes(b"x")
            (v / "0100000000000001.profile.bin").write_bytes(corpus.PROFILE_MAGIC + b"\0" * 8)
            (v / "libnxadreno.so").write_bytes(b"y")   # pushed beside libnxhost.so (DM_VK_DRIVER loads it by name)
            frame = corpus.Frame("a", "0100000000000001", "v", "s", "/sdcard/a.nvncap", "1", "m", [])
            with mock.patch.object(corpus, "_adb", side_effect=fake), self.assertRaises(EnvironmentProblem) as e:
                corpus.run([frame], [corpus.Variant("new", v)], "s", "p", 1, 1, Path(d) / "out")
            self.assertIn(f"DM_PROFILE_PATH={corpus.REMOTE}/new/0100000000000001.profile.bin", str(e.exception))
            self.assertFalse(any("run-as" in a for a in calls))
            self.assertEqual(files[f"{corpus.REMOTE}/new/libnxadreno.so"], hashlib.md5(b"y").hexdigest())
            self.assertEqual(sum(a[0] == "push" for a in calls), 4)   # libnxhost.so, nxreplay, libnxadreno.so, the profile: each once
            calls.clear()   # a driver variant without the hooks: refused before any adb call
            with mock.patch.object(corpus, "_adb", side_effect=fake), self.assertRaises(InputError) as e:
                corpus.run([frame], [corpus.Variant("new", v, {"DM_VK_DRIVER": "/data/local/tmp/d"})], "s", "p", 1, 1, Path(d) / "out")
            self.assertIn("libhook_impl.so", str(e.exception))
            self.assertEqual(calls, [])
            for env in ({"DM_VK_DRIVER": "system"}, {"DM_VK_DRIVER": "/data/local/tmp/d", "DM_VK_HOOKDIR": "/data/local/tmp/h"}):   # no hooks needed here
                corpus._check_variant(corpus.Variant("new", v, env))
            (v / "libnxadreno.so").unlink()   # a hook folder elsewhere still needs libnxadreno.so beside libnxhost.so
            with self.assertRaises(InputError):
                corpus._check_variant(corpus.Variant("new", v, {"DM_VK_DRIVER": "/data/local/tmp/d", "DM_VK_HOOKDIR": "/data/local/tmp/h"}))
            (v / "0100000000000002.profile.bin").write_bytes(b"not a profile")   # refused before any adb call
            calls.clear()
            with mock.patch.object(corpus, "_adb", side_effect=fake), self.assertRaises(InputError):
                corpus.run([frame], [corpus.Variant("new", v)], "s", "p", 1, 1, Path(d) / "out")
            self.assertEqual(calls, [])


class Cli(unittest.TestCase):
    def test_job_script(self):
        from testlab.cli import build_parser
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        d = Path(tmp.name)
        tsv = d / "corpus.tsv"
        tsv.write_text("a\t0100000000000001\tv\ts\t/sdcard/a.nvncap\t1\tmali\t\n", encoding="utf-8")
        for v in ("old", "new"):
            (d / v).mkdir()
            for f in ("nxreplay", "libnxhost.so"):
                (d / v / f).write_bytes(b"x")
        job = d / "job.sh"
        args = build_parser().parse_args(["corpus", "job", "--corpus", str(tsv), "--variant", f"old={d / 'old'}", "--variant", f"new={d / 'new'},DM_X=1", "--job", str(job)])
        self.assertEqual(corpus.cmd_corpus(args), 0)
        text = job.read_text(encoding="utf-8")
        self.assertIn("corpus run", text)
        self.assertIn('--serial "${ANDROID_SERIAL:?}"', text)
        self.assertIn(",DM_X=1", text)
        self.assertIn('OUT=${JOB_OUT:?}\nOUT=$(cygpath -w "$OUT"', text)   # Windows Python would read /d/... as D:\\d\\...
        self.assertIn('--out "$OUT/corpus"', text)
        self.assertNotIn("\r", text)
        args = build_parser().parse_args(["corpus", "job", "--corpus", str(tsv), "--variant", f"new={d / 'new'}", "--job", str(job)])
        with self.assertRaises(InputError):
            corpus.cmd_corpus(args)


if __name__ == "__main__":
    unittest.main()
