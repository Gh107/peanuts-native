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
            for (int bits = 0; bits < 64; bits++) {
                int mode = LatencyModes.change(0, 0, true);
                for (int i = 0; i < 6; i++)
                    mode = LatencyModes.change(mode, 3 + i, (bits & (1 << i)) != 0);
                if (predictor != 0) mode = LatencyModes.change(mode, predictor, true);
                int expected = bits >= 8 ? 29 + predictor * 56 + bits - 8 : bits == 0 ? new int[]{1, 3, 2}[predictor] : new int[]{3, 12, 19}[predictor] + bits;
                if (mode != expected || LatencyModes.flags(mode) != bits) throw new AssertionError(mode);
                if (LatencyModes.change(mode, 0, false) != 0) throw new AssertionError();
                for (int i = 3; i <= 8; i++) {
                    boolean on = LatencyModes.checked(mode, i);
                    int flipped = LatencyModes.change(mode, i, !on);
                    if (LatencyModes.change(flipped, i, on) != mode) throw new AssertionError();
                }
            }
        }
        for (int c : new int[]{11,12,27,28}) {
            for (int i=9; i<=12; i++)
                if (LatencyModes.change(c,i,true) != new int[]{11,12,27,28}[i-9]) throw new AssertionError();
            for (int i=1; i<=8; i++)
                if (LatencyModes.change(c,i,true) != LatencyModes.change(1,i,true)) throw new AssertionError();
        }
        if (LatencyModes.valid(-1)!=0 || LatencyModes.valid(197)!=0 || LatencyModes.valid(196)!=196) throw new AssertionError();
        if (LatencyModes.change(19, 2, true) != 26 || LatencyModes.change(26, 1, true) != 19
                || LatencyModes.change(26, 9, true) != 11 || LatencyModes.change(11, 10, true) != 12
                || LatencyModes.change(12, 3, true) != 4) throw new AssertionError();
    }
}''', encoding="utf-8")
            subprocess.run(["javac", "-d", d, str(source), "Check.java"], cwd=d, check=True)
            subprocess.run(["java", "-cp", d, "dev.peanuts.app.Check"], cwd=d, check=True)

    @unittest.skipUnless(shutil.which("javac") and shutil.which("java"), "JDK required")
    def test_latency_summary(self):
        with tempfile.TemporaryDirectory() as d:
            tmp = Path(d)
            rows = []
            for block, mode in enumerate((1, 7, 23, 2, 2, 23, 7, 1)):
                for scene in range(1, 6):
                    end = 600 * block + 120 * scene
                    ms = {1: 30, 7: 26, 23: 22, 2: 28}[mode]
                    rows.append(f'[vk] latency: mode={mode} driver=18 end={end} failed=0 '
                                f'sample_shown=10/{ms}/120 bypass=120 slept=50 sched=197')
            log = '\n'.join(rows)
            (tmp / 'log').write_text(log)
            (tmp / 'missing').write_text(log.replace('/120 ', '/0 '))
            (tmp / 'inactive').write_text(log.replace('bypass=120', 'bypass=0'))
            (tmp / 'reverse').write_text(log.replace('10/22/', '10/36/', 5))
            (tmp / 'Check.java').write_text('''package dev.peanuts.app;
class Check {
    static void check(String name, String expected) {
        String s = LatencyReport.read(new java.io.File(name));
        if (!s.contains(expected)) throw new AssertionError(s);
    }
    public static void main(String[] args) {
        check("log", "here\\nAll-input prediction + GPU-side wait");
        check("missing", "No recommendation");
        check("inactive", "here\\nAll-input prediction\\n");
        check("reverse", "here\\nGPU-side wait");
    }
}''', encoding='utf-8')
            report = ROOT / "app/src/main/java/dev/peanuts/app/LatencyReport.java"
            subprocess.run(["javac", "-encoding", "UTF-8", "-d", d, str(report), "Check.java"], cwd=d, check=True)
            subprocess.run(["java", "-cp", d, "dev.peanuts.app.Check"], cwd=d, check=True)


if __name__ == '__main__':
    unittest.main()
