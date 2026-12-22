"""Host defaults on for every game (owner decision 2026-12-07, no phone or Mac run before landing), each kept as an override of the old path:

- enc_thread, vconv_range: the Metal host's defaults, gone with it; the profile keys stay and game.py writes both as 0 without the key, 1 on, 2 off (Keys below).
- DM_VK_TBUF_STATIC: static texel buffers viewed in place (engine/gfx/vk_android/vka_draw.c tbuf_static); 0 copies them every submission.
- DM_VK_IMG_FAMILY: live resolution variants share one allocation (engine/gfx/vk_android/vka_tex.c ifam_on); 0 gives each image its own memory.
rt-config reads both switches and holds their defaults; the replay's own fallback (a build without rt-config) says the same.
The logic of the last two is unit-tested in crates/rt-texture/src/texel_buffers.rs and engine/host/tests/t_android_imgfam.c."""
from pathlib import Path
import os
import re
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
GAME = ROOT / 'games/game.py'
CONFIG = ROOT / 'crates/rt-config/src'
ID = '0100000000F0F000'
TSV = ('title_id\t' + ID + '\nname\tTest\nprogram_id\t' + ID + '\nmodules\tmain\nromfs_marker\tromfs.img\n'
       'mem_reserve\t0x100000\nmem_alias\t0x100000\nmem_stack\t0x100000\napp_pool\t0x100000\n')


def header(rows):
    """(exit code, output, {macro: value} of DM_GAME_ENC_THREAD and DM_GAME_VCONV_RANGE) of game.py header for a synthetic profile with these rows"""
    with tempfile.TemporaryDirectory() as d:
        Path(d, ID).mkdir()
        (Path(d, ID) / 'game.tsv').write_text(TSV + rows)
        out = Path(d, 'game.h')
        r = subprocess.run([sys.executable, str(GAME), 'header', ID, str(out)], env=dict(os.environ, DM_GAMES_DIR=d), capture_output=True, text=True)
        vals = dict(re.findall(r'(?m)^#define (DM_GAME_(?:ENC_THREAD|VCONV_RANGE)) (\d+)', out.read_text())) if out.exists() else {}
    return r.returncode, (r.stderr + r.stdout).strip(), vals


def env_row(name):
    rows = [ln for ln in (ROOT / 'peanuts-docs/reference/env_switches.tsv').read_text(encoding='utf-8').splitlines() if ln.startswith(name + '\t')]
    assert len(rows) == 1, name
    return rows[0]


class Replay(unittest.TestCase):   # the Vulkan replay's two switches: one reader each, default 1 in rt-config and in the replay's fallback
    def test_tbuf_static_default_is_on(self):
        src = (ROOT / 'engine/gfx/vk_android/vka_draw.c').read_text(encoding='utf-8')
        self.assertEqual(re.findall(r'DRAW_LIVE_\w+\(tbuf_static, (\w+)\)', src), ['1'])
        live = (CONFIG / 'live.rs').read_text(encoding='utf-8')
        self.assertEqual(re.findall(r'\btbuf_static: AtomicBool::new\((\w+)\)', live), ['true'])
        self.assertRegex(live, r'"DM_VK_TBUF_STATIC" => \{\s*self\.tbuf_static\.store\(v\.and_then\(parse_c_bool\)\.unwrap_or\(true\),')
        self.assertIn('default 1', env_row('DM_VK_TBUF_STATIC'))

    def test_img_family_default_is_on(self):
        src = (ROOT / 'engine/gfx/vk_android/vka_tex.c').read_text(encoding='utf-8')
        self.assertEqual(re.findall(r'TEX_CFG_\w+\(tex\.img_family, (\w+)\)', src), ['1'])
        self.assertEqual(re.findall(r'\bimg_family: (\w+),', (CONFIG / 'vulkan.rs').read_text(encoding='utf-8').split('impl Default for PnTexConfig')[1]), ['true'])
        self.assertRegex((CONFIG / 'parse.rs').read_text(encoding='utf-8'),
                         r'get_nonempty\("DM_VK_IMG_FAMILY"\) \{\s*self\.tex\.img_family = parse_c_bool\(&v\)\.unwrap_or\(true\);')
        self.assertIn('default 1', env_row('DM_VK_IMG_FAMILY'))

    def test_no_default_gate_columns(self):   # the new defaults reach every game at once, as DM_VK_TEX_FOLLOW's did
        for name in ('DM_VK_TBUF_STATIC', 'DM_VK_IMG_FAMILY'): self.assertEqual(len(env_row(name).split('\t')), 3, name)


class Keys(unittest.TestCase):   # the keys still build and force either path
    def test_values(self):
        for rows, et, vc in (('', '0', '0'), ('enc_thread\ton\nvconv_range\ton\n', '1', '1'), ('enc_thread\toff\nvconv_range\toff\n', '2', '2')):
            rc, out, vals = header(rows)
            self.assertEqual((rc, vals), (0, {'DM_GAME_ENC_THREAD': et, 'DM_GAME_VCONV_RANGE': vc}), (rows, out))

    def test_rejected(self):
        for key in ('enc_thread', 'vconv_range'):
            rc, out, _ = header(f'{key}\tyes\n')
            self.assertNotEqual(rc, 0, key)
            self.assertIn(f'{key} must be on or off', out)



def rows(tid):
    return [ln.split('\t') for ln in (ROOT / 'games' / tid / 'game.tsv').read_text(encoding='utf-8', errors='replace').splitlines() if ln.strip() and not ln.startswith('#')]


class Profiles(unittest.TestCase):   # the rows the four defaults replaced are gone; a profile may still set a key to force the old path
    def test_no_profile_repeats_a_default(self):
        for tsv in sorted((ROOT / 'games').glob('*/game.tsv')):
            for r in rows(tsv.parent.name):
                self.assertNotIn((r[0], r[1].strip() if len(r) > 1 else ''), {('enc_thread', 'on'), ('vconv_range', 'on')}, tsv.parent.name)



if __name__ == '__main__':
    unittest.main()
