"""The CRT filter on the bottom screen's companion page (dev.peanuts.companion.CompanionCrt): the same looks as the top screen's present (crt.frag, rt-vk-backend's
present/passes.rs), drawn as an AGSL RuntimeShader on the page's ImageView. The two copies are kept in step by hand; these checks catch them drifting apart."""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
CRT_JAVA = REPO / 'app/src/main/java/dev/peanuts/companion/CompanionCrt.java'
PRESENT = REPO / 'crates/rt-vk-backend/src/present/passes.rs'
FRAG = REPO / 'engine/gfx/vk_android/crt/crt.frag'
FILTER = REPO / 'app/src/main/java/dev/peanuts/app/CrtFilter.java'
PAGE = REPO / 'app/src/main/java/dev/peanuts/companion/CompanionPage.java'


def rows(text):
    """The {…} rows of a C or Java float table, as lists of floats ({0} padded with zeros later)"""
    return [[float(x.rstrip('f')) for x in r.split(',') if x.strip()] for r in re.findall(r'\{([-0-9., f]+)\}', text)]


def pad(t, n):
    return [r + [0.0] * (n - len(r)) for r in t]


class Looks(unittest.TestCase):
    def test_same_table_as_the_present(self):
        c = re.search(r'const LOOKS: \[\[f32; (\d+)\]; (\d+)\] = \[(.*?)\];', PRESENT.read_text(encoding='utf-8'), re.S)
        j = re.search(r'static final float\[\]\[\] LOOKS = \{(.*?)\};', CRT_JAVA.read_text(), re.S)
        self.assertIsNotNone(c, 'passes.rs has no looks table')
        self.assertIsNotNone(j, 'CompanionCrt has no LOOKS table')
        w, n = int(c.group(1)), int(c.group(2))
        present = [[float(x) for x in r.split(',') if x.strip()] for r in re.findall(r'\[([-0-9., \n]+)\]', c.group(3))]
        self.assertEqual(present, pad(rows(j.group(1)), w))
        self.assertEqual(len(rows(j.group(1))), n)

    def test_one_look_per_choice(self):
        modes = re.search(r'static final String\[\] MODES = \{(.*?)\};', FILTER.read_text(), re.S).group(1)
        j = re.search(r'static final float\[\]\[\] LOOKS = \{(.*?)\};', CRT_JAVA.read_text(), re.S).group(1)
        self.assertEqual(len(re.findall(r'"[^"]*"', modes)), len(rows(j)))

    def test_shader_constants_match(self):
        # The numbers the looks' math uses (beam widths, dot gamma, LCD3x brightening) appear in both shaders
        agsl = CRT_JAVA.read_text()
        frag = FRAG.read_text()
        for k in ['0.22, 0.42', 'beam * 1.25', 'mk * 2.0 + 0.25', '0.35', '-2.4', '1.05, 0.95', '1.2 * mid', '0.65', '16.0 + sin(a.y)) / 17.0',
                  '4.0 + sin(a.x', '0.5 - 2.0 / 3.0, 0.5 - 4.0 / 3.0', '6.2831853', '1.0 + k']:
            self.assertIn(k, agsl, k)
            self.assertIn(k.replace('1.0 + k', '1.0 + pc.k'), frag, k)

    def test_page_follows_the_setting(self):
        p = PAGE.read_text()
        self.assertIn('CrtBridge.bottomMode', p)
        self.assertIn('crtKey = null', p)   # a layout change sets the look again (the picture's place moved)
        self.assertIn('image == null', p)   # the SurfaceView page beside the game is left alone


if __name__ == '__main__':
    unittest.main()
