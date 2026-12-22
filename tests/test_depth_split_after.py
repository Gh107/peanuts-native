# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""games/<id>/game.tsv depth_split_after (games/game.py, vka_draw.c): the D16 depth pass split after a pixel shader key's draw, on drivers whose HAL default asks
for it. The replay used to compare two keys for every game; the key moved into the profiles of every game whose shader table has one of them, so the split
happens in exactly the games it happened in before."""
from pathlib import Path
import re
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'games'))
import game  # noqa: E402

# the two pixel shader keys vka_draw.c compared before (the shadow-depth stitch of the Trails engine)
STITCH_KEYS = {'eb824d256484ca7f', 'e356305a9fe7e4de'}


def listed(gid):
    rows = game.load(gid).values('depth_split_after')
    return rows[0][0] if rows else None


def pixel_keys(gid):
    p = game.table_path(ROOT / 'games' / gid, 'shader_map.tsv')   # in the tables' store since it left the tree
    if not p.exists(): return set()
    out = set()
    for line in p.read_text(encoding='utf-8', errors='replace').splitlines():
        f = line.split('\t')
        if len(f) >= 4 and f[2] == 'pixel': out.add(f[3])
    return out


class DepthSplitAfter(unittest.TestCase):
    def test_same_games_as_the_old_key_compare(self):
        games = sorted(p.name for p in (ROOT / 'games').iterdir() if (p / 'game.tsv').exists())
        want = {g: sorted(pixel_keys(g) & STITCH_KEYS) for g in games}
        want = {g: k for g, k in want.items() if k}
        got = {g: listed(g) for g in games if listed(g)}
        self.assertEqual(sorted(want), sorted(got), 'every game whose shader table has a stitch key lists it, and no other game lists one')
        for g, keys in want.items():
            self.assertEqual(len(keys), 1, f'{g}: one key per game')
            self.assertEqual(got[g], keys[0], g)

    def test_listed_key_is_a_pixel_shader_of_the_game(self):
        for p in sorted((ROOT / 'games').iterdir()):
            if not (p / 'game.tsv').exists(): continue
            k = listed(p.name)
            if k: self.assertIn(k, pixel_keys(p.name), f'{p.name}: depth_split_after {k} is no pixel shader of the game')

    def test_header_macro(self):
        h = game.header(game.load('01007A2027548000'))
        self.assertIn('#define DM_GAME_DEPTH_SPLIT_AFTER 0xeb824d256484ca7f', h)
        any_other = next(p.name for p in sorted((ROOT / 'games').iterdir()) if (p / 'game.tsv').exists() and not listed(p.name))
        self.assertIn('#define DM_GAME_DEPTH_SPLIT_AFTER 0x0', game.header(game.load(any_other)))

    def test_replay_reads_the_profile_not_keys(self):
        src = (ROOT / 'engine/gfx/vk_android/vka_draw.c').read_text(encoding='utf-8')
        for k in STITCH_KEYS: self.assertNotIn(k, src)
        self.assertIn('sh[1]->key == (uint64_t)DM_GAME_DEPTH_SPLIT_AFTER', src)
        self.assertIn('vka_hal_defaults()->d16_depth_split', src)


if __name__ == '__main__':
    unittest.main()
