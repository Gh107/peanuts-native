"""The Rust feedback_mips test covers level selection. Check the Vulkan binding here."""
import unittest
from pathlib import Path

VK = Path(__file__).resolve().parents[2] / 'engine/gfx/vk_android'


class PinnedLevel(unittest.TestCase):
    def test_the_draw_passes_its_sampler(self):
        source = (VK / 'vka_tex.c').read_text()
        view = source[source.index('static VkImageView view_of('):source.index('int tgt = v && v->set_target')]
        self.assertIn('pn_tex_feedback_levels(&l0, &nl, g_fb_lv[i], pin)', view)
        self.assertIn('pn_vkb_samp_pin(t_view_sid)', view)
        self.assertIn('vka_tex_id_view_samp_rec(tid, storage ? 0 : r[i].sid,', (VK / 'vka_draw.c').read_text())


if __name__ == '__main__':
    unittest.main()
