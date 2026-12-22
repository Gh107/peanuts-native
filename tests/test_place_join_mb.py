"""DM_VK_PLACE_JOIN_MB (engine/gfx/vk_android/vka_mem.c join_cap): the largest run of a memory pool's placed parts the Android replay joins into one. Without the switch the cap
is measured: half of what MemAvailable holds past the texture cache's reserve when the join is decided, 256 to 2048 MiB, and 256 MiB while memory is under pressure
(pn_mem_join_cap, pn_mem_join_floor_mb, vka_tex.c vka_tex_join_mem). The player's own DM_VK_PLACE_JOIN_MB line (env.txt, Extra environment: the process environment the switch
reads) fixes it. The profile has no key for it (NieR:Automata's two profiles set 512 until the cap was measured: GitHub issues #394, #651).

The cap rule has its tests in crates/rt-memory/src/pool_parts.rs. Checked here: vka_mem.c uses it."""
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
MEM = ROOT / 'engine/gfx/vk_android/vka_mem.c'


class JoinCap(unittest.TestCase):
    def test_mem_uses_it(self):
        src = MEM.read_text()
        self.assertIn('pn_mem_join_mode(set, set ? strtod(e, NULL) : 0)', src)
        self.assertIn('m.pressed ? pn_mem_join_floor_mb(mem_ram_tier()) << 20 : pn_mem_join_cap(m.avail, m.reserve)', src)
        self.assertIn('vka_tex_join_mem(&m.avail, &m.reserve, &m.pressed)', src)
        self.assertIn('pthread_once(&g_join_once, join_cap_init)', src)


if __name__ == '__main__':
    unittest.main()
