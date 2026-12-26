"""patch_nso.py's rule for Unity 2018's ThreadedStreamBuffer handshake (unity_tsb_sites, unity_2018_version, ldar_word): hand-assembled words in the shapes of
Pokémon Mystery Dungeon DX's and FINAL FANTASY CRYSTAL CHRONICLES Remastered Edition's patches.tsv rows (original word 080140b9, ldr w8,[x8], after
add x8, x19, #0x118), and, when a game's main is given, the rule's sites against the rows that list them."""
import ast
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from typing import Any
import unittest

TOOLS = Path(__file__).resolve().parents[1]
tree = ast.parse((TOOLS / 'patch_nso.py').read_text(encoding='utf-8'))   # the program loads and rewrites an image: compile only the rule
NAMES = {'unity_tsb_sites', 'unity_tsb_tail', 'unity_2018_version', 'ldar_word', 'unity_tsb_on', 'unity_tsb_red'}
CONSTS = {'UNITY_VERSION', 'UNITY_TSB_PAIRS', 'UNITY_TSB_TAIL', 'STLR_W_B', 'BRANCH_B3'}
ns: dict[str, Any] = {'struct': struct, 're': re}
exec(compile(ast.Module([n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in NAMES
                         or isinstance(n, ast.Assign) and any(getattr(t, 'id', None) in CONSTS for t in n.targets)], []), 'patch_nso.py', 'exec'), ns)
sites, version, ldar_word, tsb_on, red = ns['unity_tsb_sites'], ns['unity_2018_version'], ns['ldar_word'], ns['unity_tsb_on'], ns['unity_tsb_red']

NOP = 0xD503201F
def add(d, n, imm): return 0x91000000 | imm << 10 | n << 5 | d   # add xd, xn, #imm
def stlr(t, n, x=0): return 0x889FFC00 | x << 30 | n << 5 | t      # stlr wt / xt, [xn]
def ldr(t, n, off=0): return 0xB9400000 | off // 4 << 10 | n << 5 | t   # ldr wt, [xn, #off]
def ldar(t, n): return 0x88DFFC00 | n << 5 | t
def cbz(t, words): return 0x34000000 | (words & 0x7FFFF) << 5 | t
def tbnz0(t, words): return 0x37000000 | (words & 0x3FFF) << 5 | t    # tbnz wt, #0
def b(words): return 0x14000000 | (words & 0x3FFFFFF)
def bl(words): return 0x94000000 | (words & 0x3FFFFFF)
def img(*w): return b''.join(struct.pack('<I', x) for x in w)
def find(code, ordered=None): return sites(code, [(0, len(code))], ordered)

# The writer as both games' rows describe it (and Monster Sanctuary 2.1.0's main has it): the write position = start + count, stored with a store-release, then a plain
# load of "reader sleeping"; x19 the buffer, x8 / x9 the addresses
LDR_114, LDR_108, ADD_W8 = ldr(8, 19, 0x114), ldr(9, 19, 0x108), 0x0B080128   # ldr w8,[x19,#0x114]; ldr w9,[x19,#0x108]; add w8, w9, w8
def handshake(f1, f2, between=(), tail=(cbz(8, 4),)):
    """[pad, the writer's two loads], add x9, x19, #f1; stlr w8, [x9]; between...; add x8, x19, #f2; ldr w8, [x8]; tail: the words and the ldr's offset"""
    head = (NOP, LDR_114, LDR_108, ADD_W8, add(9, 19, f1), stlr(8, 9), *between, add(8, 19, f2))
    return img(*head, ldr(8, 8), *tail, NOP, NOP, NOP, NOP), 4 * len(head)


class Sites(unittest.TestCase):
    def test_rows_words(self):   # the rows' original and new words: 080140b9 ldr w8,[x8] → 08fddf88 ldar w8,[x8]; 290140b9 ldr w9,[x9] → 29fddf88
        for old, new in (('080140b9', '08fddf88'), ('290140b9', '29fddf88')):
            w = struct.unpack('<I', bytes.fromhex(old))[0]
            self.assertEqual(struct.pack('<I', ldar_word(w)).hex(), new)
        self.assertEqual(struct.pack('<I', ldr(8, 8)).hex(), '080140b9')

    def test_each_pair_found(self):
        for f1, f2 in ((0x80, 0x118), (0x118, 0x80), (0x40, 0xD8), (0xD8, 0x40)):
            code, at = handshake(f1, f2)
            self.assertEqual(find(code), [at], f'{f1:#x} → {f2:#x}')

    def test_reader_going_to_sleep(self):   # PMD main+0x1684438 / main+0x1684440: add x8, x19, #0x118; stlr w9, [x8]; add x8, x19, #0x80; ldr w8, [x8]
        code = img(NOP, add(8, 19, 0x118), stlr(9, 8), add(8, 19, 0x80), ldr(8, 8), NOP)
        self.assertEqual(find(code), [16])
        code = img(NOP, add(9, 20, 0xD8), stlr(10, 9), add(9, 20, 0x40), ldr(9, 9), NOP)   # the writer's mirror: 290140b9, ldr w9,[x9]
        self.assertEqual(find(code), [16])

    def test_add_two_words_back(self):   # add x8, x19, #0x80; add w9, w10, w9; stlr w9, [x8] (Monster Sanctuary's readers)
        code = img(add(8, 19, 0x40), 0x0B090149, stlr(9, 8), add(8, 19, 0xD8), ldr(8, 8), NOP)
        self.assertEqual(find(code), [16])

    def test_conditional_branch_falls_through(self):   # a tbnz or a b.eq that skips the check: the path that falls through stored first
        code, at = handshake(0x80, 0x118, between=(tbnz0(1, 3),))
        self.assertEqual(find(code), [at])

    def test_already_ordered(self):   # Monster Sanctuary's Unity 2018.4.23: both "going to sleep" loads are ldar already
        code = img(NOP, add(8, 19, 0x118), stlr(25, 8), add(8, 19, 0x80), ldar(8, 8), NOP)
        got = []
        self.assertEqual(find(code, got), [])
        self.assertEqual(got, [16])

    def test_not_the_handshake(self):
        cases = {
            'not a pair (0x80 then 0x40)': handshake(0x80, 0x40)[0],
            'not a pair (0x118 then 0x118)': handshake(0x118, 0x118)[0],
            'another base': img(NOP, add(9, 19, 0x80), stlr(8, 9), add(8, 20, 0x118), ldr(8, 8), NOP),
            'an ldr with an offset': img(NOP, add(9, 19, 0x80), stlr(8, 9), add(8, 19, 0x118), ldr(8, 8, 4), NOP),
            'the partner loaded from the base with an offset': img(NOP, add(9, 19, 0x80), stlr(8, 9), ldr(8, 19, 0x118), NOP, NOP),
            'stlr x': img(NOP, add(9, 19, 0x40), stlr(8, 9, 1), add(8, 19, 0xD8), ldr(8, 8), NOP),
            'an ldr x': img(NOP, add(9, 19, 0x80), stlr(8, 9), add(8, 19, 0x118), ldr(8, 8) | 1 << 30, NOP),
            'no add before the stlr': img(NOP, NOP, stlr(8, 9), add(8, 19, 0x118), ldr(8, 8), NOP),
            'the add four words back': img(add(9, 19, 0x80), NOP, NOP, NOP, stlr(8, 9), add(8, 19, 0x118), ldr(8, 8), NOP),
            'the stlr address written after the add': img(NOP, add(9, 19, 0x80), 0xAA1403E9, stlr(8, 9), add(8, 19, 0x118), ldr(8, 8), NOP),   # mov x9, x20
            'the base written': handshake(0x80, 0x118, between=(0xAA1503F3,))[0],   # mov x19, x21
            'the load address used before': img(NOP, add(9, 19, 0x80), stlr(8, 9), add(8, 19, 0x118), 0xF9400100, ldr(8, 8), NOP),   # ldr x0, [x8]
            'a b between': handshake(0x80, 0x118, between=(b(2), NOP))[0],
            'a call between': handshake(0x80, 0x118, between=(bl(0x100),))[0],
            'a ret between': handshake(0x80, 0x118, between=(0xD65F03C0,))[0],
            'too far': handshake(0x80, 0x118, between=(NOP,) * 16)[0],
        }
        for name, code in cases.items():
            got = []
            self.assertEqual(find(code, got), [], name)
            self.assertEqual(got, [], name)

    def test_a_branch_target_between(self):   # another path joins between the store and the load: it did not store
        code, at = handshake(0x80, 0x118)
        join = at - 4   # the add x8, x19, #0x118
        for branch in (b((join - (len(code) - 4)) // 4), cbz(3, (join - (len(code) - 4)) // 4), tbnz0(3, (join - (len(code) - 4)) // 4)):
            joined = code[:-4] + img(branch)   # the last pad word jumps back to the add
            self.assertEqual(find(joined), [], f'{branch:08x}')
        to_ldr = code[:-4] + img(b((at - (len(code) - 4)) // 4))   # a jump straight to the load
        self.assertEqual(find(to_ldr), [])
        to_stlr = code[:-4] + img(b((at - 12 - (len(code) - 4)) // 4))   # a jump to the stlr itself: that path stores
        self.assertEqual(find(to_stlr), [at])

    def test_last_check_through_the_stack(self):   # Unity 2018.1.2f1 (Katamari Damacy REROLL) and 2018.4.2f1: two checks in the function, then one whose address is in a stack slot
        def tail(f1, slot, load=ldr(8, 8), test=cbz(8, 2)): return [add(9, 19, f1), stlr(8, 9), 0x7100069F, 0x54000080, 0xF94003E8 | slot // 8 << 10, load, test, NOP]
        for f1, f2, slot in ((0x40, 0xD8, 0x10), (0x80, 0x118, 0x18), (0x40, 0xD8, 0x18), (0x80, 0x118, 0x10)):
            check = [add(9, 19, f1), stlr(8, 9), add(8, 19, f2), ldr(8, 8), NOP]
            self.assertEqual(find(img(NOP, *check, *check, *tail(f1, slot))), [16, 36, 64])
            got = []
            self.assertEqual(find(img(NOP, *check, *check, *tail(f1, slot, ldar(8, 8))), got), [16, 36])
            self.assertEqual(got, [64])
            self.assertEqual(find(img(NOP, *tail(f1, slot))), [])   # no check before it: the slot could hold any address
            self.assertEqual(find(img(NOP, *check, *([NOP] * 0x100), *tail(f1, slot))), [16])   # too far after one
            self.assertEqual(find(img(NOP, *check, *tail({0x40: 0x80, 0x80: 0x40}[f1], slot))), [16])   # it stores another field
            self.assertEqual(find(img(NOP, *check, *tail(f1, slot, ldr(8, 9)))), [16])   # not the address from the slot
            self.assertEqual(find(img(NOP, *check, *tail(f1, slot, test=cbz(9, 2)))), [16])   # another word is tested

    def test_many_and_range(self):
        one, at = handshake(0x80, 0x118)
        code = one + one + img(NOP, add(8, 19, 0x118), stlr(9, 8), add(8, 19, 0x80), ldr(8, 8), NOP)
        self.assertEqual(find(code), [at, len(one) + at, 2 * len(one) + 16])
        self.assertEqual(sites(code, [(len(one), 2 * len(one))]), [len(one) + at])
        self.assertEqual(sites(code, [(0, at)]), [])   # the load outside the range


class Fingerprint(unittest.TestCase):
    def test_unity_2018(self):
        self.assertEqual(version(b'\0' * 64 + b'UnityGfxDeviceWorker\0' + b'2018.4.23f1\0'), '2018.4.23f1')
        self.assertEqual(version(b'2018.3.12f1\0..UnityGfxDeviceWorker'), '2018.3.12f1')

    def test_not_unity_2018(self):
        self.assertIsNone(version(b'UnityGfxDeviceWorker\0' + b'2017.4.10f1\0'))   # Hollow Knight
        self.assertIsNone(version(b'UnityGfxDeviceWorker\0' + b'2021.3.26f1\0'))   # My Time at Sandrock
        self.assertIsNone(version(b'2018.4.2f1\0'))   # no Unity thread
        self.assertIsNone(version(b'UnityGfxDeviceWorker\0'))


def unity_2018_module():
    """(the raw image of a made-up Unity 2018 module, the offset of its first handshake load): the fingerprint strings, the writer's stlr then plain ldr, and the last check through a stack slot.
    Also in test_rewriter_equiv.py's corpus, so a kept copy of a patch_nso.py from before the rule found both fails its Proof"""
    from test_nso_match import image
    raw = image({0x100: [NOP, add(9, 19, 0x80), stlr(8, 9), add(8, 19, 0x118), ldr(8, 8), cbz(8, 2), NOP,
                         add(9, 19, 0x80), stlr(8, 9), 0x7100069F, 0x54000080, 0xF9400FE8, ldr(8, 8), cbz(8, 2), NOP, 0xD65F03C0]})
    strings = b'UnityGfxDeviceWorker\0' + b'2018.4.23f1\0'; raw[0x2800:0x2800 + len(strings)] = strings
    return raw, 0x100 + 4 * 4   # NOP, add x9, x19, #0x80; stlr w8, [x9]; add x8, x19, #0x118; ldr w8, [x8]


class EveryUnity2018Module(unittest.TestCase):
    """The rule runs on every module with the Unity 2018 fingerprint, with or without a profile's `rule unity_tsb` row (which asks only for the [RED] check)"""
    def test_decision(self):
        self.assertEqual(tsb_on('2018.4.23f1', {}), (True, False))   # Monster Sanctuary, Ori: no row, changed all the same
        self.assertEqual(tsb_on('2018.3.12f1', {'unity_tsb': 'named'}), (True, True))
        self.assertEqual(tsb_on(None, {'unity_tsb': 'named'}), (False, False))   # not Unity 2018: nothing to change or check

    def test_red_check(self):   # (loads changed, ldar already, the profile names the rule, its row's count)
        self.assertIsNone(red(0, 0, False, None))   # no row: nothing to check
        self.assertIsNone(red(0, 0, False, 131))
        self.assertIn('none changed', red(0, 0, True, None))   # a row without a count: only zero is wrong
        self.assertIsNone(red(0, 2, True, None))
        self.assertIsNone(red(5, 0, True, None))
        self.assertIsNone(red(131, 2, True, 131))   # Pokémon Mystery Dungeon DX: rule unity_tsb 131
        self.assertIsNone(red(140, 0, True, 131))   # more is not a shortfall
        self.assertEqual(red(120, 2, True, 131), 'the profile asks for 131 loads changed, 120 changed: 11 short')
        self.assertEqual(red(0, 8, True, 8), 'the profile asks for 8 loads changed, 0 changed: 8 short')   # ordered already (the profile's own cuts) is no change

    def test_rewrite_without_a_profile(self):   # patch_nso.py on a made-up Unity 2018 module, no DM_GAME: the handshake load becomes ldar; then with a counted row
        try:
            import capstone, lz4  # noqa: F401
            if capstone.cs_version()[0] != 5: raise ImportError
        except ImportError: self.skipTest('the rewriter needs Capstone 5 and lz4')
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        from test_nso import make_nso
        raw, at = unity_2018_module()
        t = Path(tempfile.mkdtemp(prefix='unity_tsb_'))
        try:
            src = t / 'main.nso'; src.write_bytes(make_nso((raw[:0x1000], raw[0x1000:0x3000], raw[0x3000:])))
            def run(game='', rule=None):   # rule: a `rule` row of an external profile (DM_GAMES_DIR) named game
                if rule:
                    d = t / 'games' / game; d.mkdir(parents=True, exist_ok=True)
                    (d / 'game.tsv').write_text('name\tMade up\nmodules\tmain\n', encoding='utf-8')
                    (d / 'patches.tsv').write_text(f'format\t1\n{rule}\n', encoding='utf-8')
                out = t / f'out_{game or "none"}'; shutil.rmtree(out, ignore_errors=True); out.mkdir()
                r = subprocess.run([sys.executable, str(TOOLS / 'patch_nso.py'), str(src), str(out), 'main', '--target', 'android'],
                                   env=dict(os.environ, DM_GAME=game, DM_GAMES_DIR=str(t / 'games'), DM_REWRITE_J='1'), capture_output=True, text=True, timeout=300)
                self.assertEqual(r.returncode, 0, (r.stdout + r.stderr)[-600:])
                return r.stdout, out
            got, out = run()
            self.assertIn('Unity 2018.4.23f1 ThreadedStreamBuffer: 2 plain loads after a store-release → ldar', got)
            self.assertNotIn('[RED]', got)
            self.assertEqual(struct.unpack_from('<I', (out / 'main.patched.bin').read_bytes(), at)[0], ldar(8, 8))
            # a profile's count: the rule changes 2 loads here, so a row asking for 2 is quiet and one asking for 3 names the shortfall
            got, _ = run('0100000000000a01', 'rule\tunity_tsb\t2\tmade up: two loads')
            self.assertNotIn('[RED]', got)
            got, out = run('0100000000000a03', 'rule\tunity_tsb\t3\tmade up: three loads')
            self.assertIn('[RED] main: Unity 2018.4.23f1: rule unity_tsb: the profile asks for 3 loads changed, 2 changed: 1 short', got)
            self.assertEqual(struct.unpack_from('<I', (out / 'main.patched.bin').read_bytes(), at)[0], ldar(8, 8))   # the check only reports
        finally: shutil.rmtree(t, ignore_errors=True)


def game_main(var):
    """(image, its code ranges as the rewriter takes them, build ID) of the main NSO an environment variable names, or None"""
    p = os.environ.get(var)
    if not p or not Path(p).is_file(): return None
    sys.path.insert(0, str(TOOLS))
    import nso, nso_code
    from capstone import Cs, CS_ARCH_ARM64, CS_MODE_ARM
    m = nso.cli_read(p); image = bytes(m.image); md = Cs(CS_ARCH_ARM64, CS_MODE_ARM); md.detail = True
    blocks = nso_code.data_blocks(image, m.text_end, md, lambda pieces: [nso_code.count_undecodable(image, s, e, md) for s, e in pieces])
    return image, list(zip([0] + [e for _, e in blocks], [s for s, _ in blocks] + [m.text_end])), m.build_id[:0x10].hex()


class ListedSites(unittest.TestCase):
    """The rule against the sites the profiles recorded as cut rows (unity_tsb_listed.tsv beside this file): it must find
    them, and past them only last checks through a stack slot, which it did not know when Katamari's were listed (a contributor with the game closes this). NX_TEST_PMD_MAIN: Pokémon Mystery Dungeon DX 1.0.0's main (131 sites); NX_TEST_FFCC_MAIN: FINAL FANTASY
    CRYSTAL CHRONICLES Remastered Edition 1.0.3's main (8 sites); NX_TEST_DAMACY_MAIN: Katamari Damacy REROLL 1.2 (94 sites)"""
    def check(self, var, gid, count):
        listed = [c for c in (l.split('\t') for l in (Path(__file__).resolve().parent / 'unity_tsb_listed.tsv').read_text(encoding='utf-8').splitlines() if l and not l.startswith('#')) if c[0] == gid]
        self.assertEqual(len(listed), count)
        got = game_main(var)
        if got is None: self.skipTest(f'{var}: no main NSO of {gid}')
        image, ranges, bid = got
        rows = [(int(o, 16), old, new, '') for _, b, o, old, new in listed if b == bid]
        self.assertEqual(len(rows), count, f'{var}: build {bid} is not the listed one')
        self.assertIsNotNone(version(image), 'no Unity 2018 fingerprint')
        found = sites(image, ranges)
        listed_at = {o for o, _, _, _ in rows}
        self.assertEqual(sorted(listed_at - set(found)), [])
        for o in set(found) - listed_at: self.assertTrue(ns['unity_tsb_tail'](struct.unpack_from('<5I', image, o - 12)), f'{o:#x}: not listed, and no check through a stack slot')
        for o, old, new, _ in rows:
            w = struct.unpack_from('<I', image, o)[0]
            self.assertEqual((struct.pack('<I', w).hex(), struct.pack('<I', ldar_word(w)).hex()), (old, new), f'{o:#x}')

    def test_pokemon_mystery_dungeon_dx(self): self.check('NX_TEST_PMD_MAIN', '01003D200BAA2000', 131)

    def test_final_fantasy_crystal_chronicles(self): self.check('NX_TEST_FFCC_MAIN', '0100CE4010AAC000', 8)

    def test_katamari_damacy(self): self.check('NX_TEST_DAMACY_MAIN', '0100D7000C2C6000', 94)

    def test_monster_sanctuary(self):   # 2.1.0 (Unity 2018.4.23f1), no rows: 131 plain loads in three clusters, the two "going to sleep" loads ldar already
        got = game_main('NX_TEST_MS_MAIN')
        if got is None: self.skipTest('NX_TEST_MS_MAIN: no main NSO of 0100A0F00DA68000')
        image, ranges, _ = got
        self.assertEqual(version(image), '2018.4.23f1')
        ordered = []
        found = sites(image, ranges, ordered)
        self.assertEqual((len(found), len(ordered)), (131, 2))
        self.assertEqual({struct.unpack_from('<I', image, o)[0] for o in found}, {ldr(8, 8)})


if __name__ == '__main__':
    unittest.main()
