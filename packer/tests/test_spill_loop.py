"""An exclusive loop with a store to the stack inside (patch_nso.py spill_loop_sites, site_spill_loop): on a core that drops its reservation at any store (Snapdragon 8 Elite) the
loop never ends; the rewriter runs it from a copy with the store after the loop. Synthetic words through the real rewriter, then both versions on a small model of such a core and of
one that keeps the reservation (the Switch's), which must leave the same registers and memory. No game files needed."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import unittest

from capstone import Cs, CS_ARCH_ARM64, CS_MODE_ARM
from capstone.arm64 import ARM64_OP_IMM, ARM64_OP_MEM

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_nso import make_nso  # noqa: E402
from test_nso_match import image, RET  # noqa: E402

TOOLS = Path(__file__).resolve().parents[1]
START, NOP = 0x100, 0xD503201F
# Pokemon Legends: Arceus 1.1.1 main+0x1e916b8 and main+0x1a5aea4, from the report on issue #363
ARCEUS = (0xC85FFD09, 0xF90053E9, 0xC809FD1F, 0x35FFFFA9)    # ldaxr x9,[x8]; str x9,[sp,#0xa0]; stlxr w9,xzr,[x8]; cbnz w9
ARCEUS2 = (0xC85FFF48, 0xF90047E8, 0xC808FF5F, 0x35FFFFA8)   # ldaxr x8,[x26]; str x8,[sp,#0x88]; stlxr w8,xzr,[x26]; cbnz w8
# ldxr w9,[x8]; add w10,w9,#1; stp w9,w10,[sp,#0x20]; stur w10,[x29,#-8]; stxr w11,w10,[x8]; cbnz w11
COUNT = (0x885F7D09, 0x1100052A, 0x29042BE9, 0xB81F83AA, 0x880B7D0A, 0x35FFFF6B)
SP, FP, WORD = 0x8000, 0x8100, 0x9000

md = Cs(CS_ARCH_ARM64, CS_MODE_ARM); md.detail = True


def rewrite(words):
    """(the rewritten image, its *.changed.tsv words, the tool's output) of a function with these words at START"""
    with tempfile.TemporaryDirectory() as tmp:
        raw = image({START: (*words, RET)})
        src = Path(tmp) / 'main'; src.write_bytes(make_nso((raw[:0x1000], raw[0x1000:0x3000], raw[0x3000:])))
        run = subprocess.run([sys.executable, str(TOOLS / 'patch_nso.py'), str(src), tmp, 'main', '--target', 'android'],
                             env=dict(os.environ, DM_GAME='', DM_REWRITE_J='1'), capture_output=True, text=True)
        if run.returncode: raise AssertionError(run.stdout + run.stderr)
        rows = [r.split('\t') for r in (Path(tmp) / 'main.changed.tsv').read_text().splitlines() if not r.startswith('#')]
        return (Path(tmp) / 'main.patched.bin').read_bytes(), {a for o, n in rows for a in range(int(o, 16), int(o, 16) + int(n, 16), 4)}, run.stdout


class Hangs(Exception): pass


def run(code, keeps, fail_first=0, limit=200):
    """(registers, memory outside the red zone) after the function at START. keeps: the reservation outlives a store of the same core. fail_first: how many store-exclusives fail by chance"""
    x = {n: 0x1111 * (n + 1) for n in range(31)}; x[8] = x[26] = WORD; x[29] = FP
    mem, reserved, pc = {WORD + i: b for i, b in enumerate(struct.pack('<Q', 0x1122334455667788))}, False, START
    def reg(i, r):
        n = {'fp': 'x29'}.get(i.reg_name(r), i.reg_name(r))
        return (0 if n in ('xzr', 'wzr') else SP if n == 'sp' else x[int(n[1:])] & (2**64 - 1 if n[0] == 'x' else 2**32 - 1)), 8 if n[0] == 'x' else 4
    def put(i, r, v):
        n = i.reg_name(r)
        if n not in ('xzr', 'wzr'): x[int(n[1:])] = v & (2**64 - 1 if n[0] == 'x' else 2**32 - 1)
    def store(a, v, n):
        for k in range(n): mem[a + k] = v >> 8 * k & 255
    for _ in range(limit):
        i = next(md.disasm(code[pc:pc + 4], pc)); pc += 4; o, m = i.operands, i.mnemonic
        at = [reg(i, q.mem.base)[0] + q.mem.disp for q in o if q.type == ARM64_OP_MEM]
        if m == 'ret': return x, {a: v for a, v in mem.items() if not SP - 0x80 <= a < SP}
        if m == 'b': pc = o[0].imm
        elif m == 'cbnz': pc = o[1].imm if reg(i, o[0].reg)[0] else pc
        elif m in ('mov', 'movz') and o[1].type == ARM64_OP_IMM: put(i, o[0].reg, o[1].imm)
        elif m == 'add': put(i, o[0].reg, reg(i, o[1].reg)[0] + o[2].imm)
        elif m in ('ldxr', 'ldaxr', 'ldur'):
            n = reg(i, o[0].reg)[1]; put(i, o[0].reg, sum(mem.get(at[0] + k, 0) << 8 * k for k in range(n)))
            if m != 'ldur': reserved = True
        elif m in ('stxr', 'stlxr'):
            ok = reserved and fail_first <= 0; fail_first -= 1; reserved = False
            if ok: store(at[0], *reg(i, o[1].reg))
            put(i, o[0].reg, not ok)
        elif m in ('str', 'stur', 'stp'):
            off = 0
            for q in o[:-1]: v, n = reg(i, q.reg); store(at[0] + off, v, n); off += n
            reserved = reserved and keeps
        elif m != 'nop': raise AssertionError(f'{i.address:#x} {m} {i.op_str}')
    raise Hangs


class SpillLoop(unittest.TestCase):
    def test_the_copy_ends_and_leaves_the_same_state(self):
        for name, words in (('arceus', ARCEUS), ('arceus2', ARCEUS2), ('count', COUNT)):
            with self.subTest(name):
                orig = bytes(image({START: (*words, RET)})); new, changed, out = rewrite(words)
                with self.assertRaises(Hangs): run(orig, keeps=False)   # the player's freeze
                want = run(orig, keeps=True)
                for keeps in (False, True):
                    for fails in (0, 3): self.assertEqual(run(new, keeps, fails), want, (keeps, fails))
                self.assertEqual(changed, set(range(START, START + 4 * len(words), 4)))   # all of its words run from the copy (a cheat may not write there)
                self.assertIn("'spill_loop': 1", out)

    def test_other_loops_are_left_alone(self):
        ldaxr, spill, stlxr, cbnz = ARCEUS
        for name, words in (
                ('no store', (ldaxr, stlxr, 0x35FFFFC9)),
                ('a load', (ldaxr, spill, 0xF94053EA, stlxr, 0x35FFFF89)),              # ldr x10,[sp,#0xa0]
                ('a store elsewhere', (ldaxr, 0xF9000269, stlxr, cbnz)),                # str x9,[x19]: may be the word itself
                ('a branch out', (ldaxr, spill, 0xB4000069, stlxr, 0x35FFFF89)),        # cbz x9
                ('a call', (ldaxr, spill, 0x94000002, stlxr, 0x35FFFF89)),
                ('the stored register changes', (ldaxr, spill, 0x91000529, stlxr, 0x35FFFF89)),   # add x9,x9,#1
                ('the address changes', (ldaxr, spill, 0x91000508, stlxr, 0x35FFFF89)),           # add x8,x8,#1
                ('sp changes', (ldaxr, spill, 0x910043FF, stlxr, 0x35FFFF89)),                    # add sp,sp,#0x10
                ('another address', (ldaxr, spill, 0xC809FD5F, cbnz)),                  # stlxr w9,xzr,[x10]
                ('another size', (ldaxr, spill, 0x8809FD1F, cbnz)),                     # stlxr w9,wzr,[x8]
                ('no retry', (ldaxr, spill, stlxr, NOP)),
                ('a retry elsewhere', (ldaxr, spill, stlxr, 0x35FFFFC9))):              # cbnz w9, the store
            with self.subTest(name):
                new, changed, out = rewrite(words)
                self.assertEqual(new[START:START + 4 * len(words)], struct.pack(f'<{len(words)}I', *words))
                self.assertEqual(changed, set()); self.assertNotIn('spill_loop', out)


if __name__ == '__main__':
    unittest.main()
