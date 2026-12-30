# the DM_VK_UBWC_RAWVIEW gate (#640)
"""DM_VK_UBWC_RAWVIEW (raw uint views of packed formats, uncompressed images, the compression-control extension) is on for every game, and
DM_VK_UBWC_RAWVIEW=0 turns all three off: no profile sets it any more (Xenoblade Chronicles: Definitive Edition's option went when it became the
default), and the sources read it with a default of 1 at every site."""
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
        self.assertIn('ubwc_rawview: true,', (REPO / 'crates/rt-config/src/vulkan.rs').read_text(encoding='utf-8'))
        self.assertIn('return TEX_CFG_BOOL(dev.ubwc_rawview, 1);', tex)
        self.assertIn('pn_tex_class_twin(v, cls, rawview_on())', tex)
        self.assertIn('.raw_views = rawview_on() != 0', tex)
        images = (REPO / 'crates/rt-vk-backend/src/texture/images.rs').read_text(encoding='utf-8')
        self.assertIn('self.dev.raw_views && views.has_raw(f.vk)', images, 'the uncompressed images')
        dev = (VK / 'vka_dev.c').read_text(encoding='utf-8')
        self.assertIn('int x_icc = want_icc && has_ext(', dev, 'the device extension: on unless DM_VK_UBWC_RAWVIEW=0')
        self.assertIn('int want_icc = cfg ? (cfg->dev.ubwc_rawview ? 1 : 0) : 1;', dev)
        self.assertIn('"DM_VK_UBWC_RAWVIEW"', (REPO / 'crates/rt-vk-backend/src/diag/live_switches.rs').read_text(encoding='utf-8'), 'restart-only table')


if __name__ == '__main__':
    unittest.main()
