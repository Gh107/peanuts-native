"""Check Android summary labels against representative latency windows."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


class Latency(unittest.TestCase):
    @unittest.skipUnless(shutil.which("javac") and shutil.which("java"), "JDK required")
    def test_latency_switch_combinations(self):
        with tempfile.TemporaryDirectory() as d:
            source = ROOT / "app/src/main/java/dev/peanuts/app/LatencyModes.java"
            (Path(d) / "Check.java").write_text('''package dev.peanuts.app;
class Check {
    public static void main(String[] args) {
        for (int predictor = 0; predictor < 3; predictor++) {
            for (int bits = 0; bits < 8; bits++) {
                int mode = LatencyModes.change(0, 0, true);
                for (int i = 0; i < 3; i++)
                    mode = LatencyModes.change(mode, 3 + i, (bits & (1 << i)) != 0);
                if (predictor != 0) mode = LatencyModes.change(mode, predictor, true);
                int expected = bits == 0 ? new int[]{1, 3, 2}[predictor] : new int[]{3, 12, 19}[predictor] + bits;
                if (mode != expected || LatencyModes.flags(mode) != bits) throw new AssertionError(mode);
                if (LatencyModes.change(mode, 0, false) != 0) throw new AssertionError();
                for (int i = 3; i <= 5; i++) {
                    boolean on = LatencyModes.checked(mode, i);
                    int flipped = LatencyModes.change(mode, i, !on);
                    if (LatencyModes.change(flipped, i, on) != mode) throw new AssertionError();
                }
            }
        }
        if (LatencyModes.change(19, 2, true) != 26 || LatencyModes.change(26, 1, true) != 19
                || LatencyModes.change(26, 6, true) != 11 || LatencyModes.change(11, 7, true) != 12
                || LatencyModes.change(12, 3, true) != 4) throw new AssertionError();
    }
}''', encoding="utf-8")
            subprocess.run(["javac", "-d", d, str(source), "Check.java"], cwd=d, check=True)
            subprocess.run(["java", "-cp", d, "dev.peanuts.app.Check"], cwd=d, check=True)

    @unittest.skipUnless(shutil.which("javac") and shutil.which("java"), "JDK required")
    def test_latency_summary(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            result = """[dm] [vk] latency: mode=2 driver=18 end=120 failed=0 sample_shown=66.000/77.000/120
[dm] [vk] latency: mode=2 driver=18 end=240 failed=0 slept=84 sample_submit=4.000/4.000/120 sample_shown=12.000/12.000/120
[dm] [vk] latency: mode=2 driver=18 end=360 failed=0 sample_submit=4.000/4.000/120 sample_shown=-1.000/-1.000/0
[dm] [vk] latency: mode=2 driver=18 end=480 failed=3 sample_submit=-1.000/-1.000/0 sample_shown=-1.000/-1.000/0
"""
            (tmp / "log").write_text(result, encoding="utf-8")
            (tmp / "Check.java").write_text('''package dev.peanuts.app;
class Check {
    public static void main(String[] args) {
        String s = LatencyReport.read(new java.io.File("log"));
        if (!s.contains("Turnip") || !s.contains("Adaptive") || !s.contains("12.000 / 12.000 ms")
            || !s.contains("84 delayed") || !s.contains("Submit only") || s.contains("-1.000") || s.contains("66.000") || !s.contains("3 failed"))
            throw new AssertionError(s);
        s = LatencyReport.read(new java.io.File("stock"));
        if (!s.contains("Qualcomm") || !s.contains("Baseline") || s.contains("delayed") || !s.contains("Bursts"))
            throw new AssertionError(s);
    }
}''', encoding="utf-8")
            (tmp / "stock").write_text(result.replace("mode=2 driver=18", "mode=1 driver=8").replace("end=240", "end=600"), encoding="utf-8")
            report = ROOT / "app/src/main/java/dev/peanuts/app/LatencyReport.java"
            subprocess.run(["javac", "-encoding", "UTF-8", "-d", d, str(report), "Check.java"], cwd=d, check=True)
            subprocess.run(["java", "-cp", d, "dev.peanuts.app.Check"], cwd=d, check=True)
