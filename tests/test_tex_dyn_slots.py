"""Dynamic texture handles (peanuts-docs/reference/shaders.md, Texture slots picked at run time): the Android replay loads a shader with
Ryujinx's fallback arrays of buffer-texture handles only when its module proves every handle reaching them comes from c2's tables (crates/rt-pso/src/dyn_handles.rs, asked by
played.rs), for every game. A profile key (tex_dyn_slots) said so per game first (OCTOPATH TRAVELER 0, FINAL FANTASY RESONANCE and its Asian release,
CAPTAIN TSUBASA 2: WORLD FIGHTERS, Minecraft Dungeons II, FANTASY LIFE i); the key is gone. The Metal host (nvn_mtl.m) refuses such a shader.

Checked here: that the Vulkan replay reads no profile value for it. The proof's own test is crates/rt-pso/tests/dyn_handles_tests.rs."""
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
VKA = ROOT / 'engine/gfx/vk_android'


class Replay(unittest.TestCase):
    def test_no_profile_value(self):   # the Vulkan replay decides per shader: no file of it reads the key
        for p in sorted(VKA.glob('*.[ch]')):
            self.assertNotIn('DM_GAME_TEX_DYN_SLOTS', p.read_text(encoding='utf-8', errors='replace'), p.name)
        self.assertIn('prove(&words', (ROOT / 'crates/rt-pso/src/played.rs').read_text(encoding='utf-8'))


if __name__ == '__main__':
    unittest.main()
