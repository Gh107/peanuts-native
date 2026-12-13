# PEANUTS: the DM_VK_UBWC_RAWVIEW gate (#640)
"""DM_VK_UBWC_RAWVIEW (raw uint views of packed formats, uncompressed images, the compression-control extension) is on for every game, and
DM_VK_UBWC_RAWVIEW=0 turns all three off: no profile sets it any more (Xenoblade Chronicles: Definitive Edition's option went when it became the
default), and the sources read it with a default of 1 at every site."""
import re
import subprocess
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
VK = REPO / 'engine/gfx/vk_android'


class RawViewGate(unittest.TestCase):
    def test_no_profile_sets_it(self):
        out = subprocess.run(['git', 'grep', '-l', 'DM_VK_UBWC_RAWVIEW', '--', 'games/*/game.tsv'], cwd=REPO, capture_output=True, text=True).stdout.split()
        self.assertEqual(out, [])

    def test_sources_default_on(self):
        tex = (VK / 'vka_tex.c').read_text(encoding='utf-8')
        self.assertRegex(tex, r'static int rawview_on\(void\) \{ return VKA_ENV\("DM_VK_UBWC_RAWVIEW", 1\); \}')
        self.assertEqual(len(re.findall(r'DM_VK_UBWC_RAWVIEW", ', tex)), 1, 'one read, through rawview_on')
        self.assertIn('if (rawview_on() && (v == VK_FORMAT_B10G11R11_UFLOAT_PACK32', tex, 'the class_twin rows')
        self.assertIn('if (nfl > 1 && f->kind <= 2 && rawview_on())', tex, 'the uncompressed images')
        dev = (VK / 'vka_dev.c').read_text(encoding='utf-8')
        self.assertIn('int x_icc = VKA_ENV("DM_VK_UBWC_RAWVIEW", 1) && has_ext(', dev, 'the device extension: on unless DM_VK_UBWC_RAWVIEW=0')
        self.assertNotIn('getenv("DM_VK_UBWC_RAWVIEW")', dev, 'read through VKA_ENV only, with the default rawview_on has')
        self.assertIn('"DM_VK_UBWC_RAWVIEW"', (VK / 'vka_ctl.c').read_text(encoding='utf-8'), 'restart-only table')


if __name__ == '__main__':
    unittest.main()
