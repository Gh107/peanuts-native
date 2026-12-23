"""The in-game panel's pure parts (app/src/jvmtest's PanelJvmTest): PanelLook's size presets, PictureFit's picture size slider, DlssTune's Upscaler row and slider steps, and PictureFit.rect, the
launcher's twin of the present's pn_sched_fit_rect (crates/rt-scheduler/src/present_policy.rs): the touch mapping must land where the picture is drawn, so both are run over a
grid of screens, Fit / Stretch, sizes and places and must agree within a pixel. The JVM part is skipped without a JDK, the Rust parity check without cargo."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
JAVA = REPO / 'app/src/main/java/dev/peanuts/app'
SRC = [JAVA / 'PanelLook.java', JAVA / 'PictureFit.java', JAVA / 'DlssTune.java']
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/PanelJvmTest.java'
CARGO = shutil.which('cargo')


def rows(text):
    return [list(map(int, line.split())) for line in text.strip().splitlines()]


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class PanelJvm(unittest.TestCase):
    def compiled(self, d):
        subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, *map(str, SRC), str(TEST)], check=True, capture_output=True, text=True)

    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            self.compiled(d)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.PanelJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')

    @unittest.skipUnless(CARGO, 'no cargo')
    def test_same_rect_as_present(self):
        with tempfile.TemporaryDirectory() as d:
            self.compiled(d)
            j = subprocess.run(['java', '-cp', d, 'dev.peanuts.app.PanelJvmTest', 'grid'], capture_output=True, text=True, check=True).stdout
            assert CARGO is not None
            rs = subprocess.run(
                [CARGO, 'test', '--manifest-path', str(REPO / 'crates/Cargo.toml'),
                 '-p', 'rt-scheduler', '--offline', '--locked', '--',
                 '--ignored', '--exact', 'present_policy::tests::print_fit_grid', '--nocapture'],
                capture_output=True, text=True, check=True,
            ).stdout
            grid_lines = '\n'.join(line[5:] for line in rs.splitlines() if line.startswith('GRID '))
            jr, cr = rows(j), rows(grid_lines)
            self.assertEqual(len(jr), 180)
            self.assertEqual(len(jr), len(cr))
            for a, b in zip(jr, cr):
                self.assertEqual(a[:5], b[:5])
                self.assertTrue(all(abs(x - y) <= 1 for x, y in zip(a[5:], b[5:])), f'launcher {a[5:]} vs present {b[5:]} for {a[:5]}')


if __name__ == '__main__':
    unittest.main()
