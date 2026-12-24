"""Exercise exclusive-window branches through the real Android rewriter."""
# synthetic only; no game dumps required.
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from capstone import Cs, CS_ARCH_ARM64, CS_MODE_ARM

sys.path.insert(0, str(Path(__file__).resolve().parent))
from test_nso import make_nso  # noqa: E402
from test_nso_match import image, RET  # noqa: E402

TOOLS = Path(__file__).resolve().parents[1]
START = 0x100
WORDS = (
    0x085ffe47,  # ldaxrb w7, [x18]
    0x34000067,  # cbz w7, store
    0xd5033f5f,  # clrex
    0x14000004,  # b occupied
    0x0806fe45,  # store: stlxrb w6, w5, [x18]
    0x35ffff66,  # cbnz w6, start
    RET,         # stored
    RET,         # occupied
)


class ExclusiveWindow(unittest.TestCase):
    def rewrite(self, tmp, words):
        raw = image({START: words})
        src = Path(tmp) / 'main'; src.write_bytes(make_nso((raw[:0x1000], raw[0x1000:0x3000], raw[0x3000:])))
        return subprocess.run([sys.executable, str(TOOLS / 'patch_nso.py'), str(src), tmp, 'main', '--target', 'android'],
                              env=dict(os.environ, DM_GAME='010015100B514000', DM_REWRITE_J='1'), capture_output=True, text=True)

    def test_checks_byte_then_stores_or_exits_after_clrex(self):
        with tempfile.TemporaryDirectory() as tmp:
            run = self.rewrite(tmp, WORDS)
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            patched = (Path(tmp) / 'main.patched.bin').read_bytes()
        md = Cs(CS_ARCH_ARM64, CS_MODE_ARM); md.detail = True
        def instruction(at): return next(md.disasm(patched[at:at + 4], at))
        entry = instruction(START)
        self.assertEqual(entry.mnemonic, 'b')
        stub = entry.operands[0].imm
        ins = list(md.disasm(patched[stub:stub + 100], stub))
        load = next(i for i, x in enumerate(ins) if x.mnemonic == 'ldaxrb')
        ld, guard, clear, skip, store, retry = ins[load:load + 6]
        self.assertEqual((guard.mnemonic, clear.mnemonic, skip.mnemonic, store.mnemonic, retry.mnemonic),
                         ('cbz', 'clrex', 'b', 'stlxrb', 'cbnz'))
        self.assertEqual(guard.operands[-1].imm, store.address)
        self.assertEqual(retry.operands[-1].imm, ld.address)
        self.assertEqual(ld.operands[-1].mem.base, store.operands[-1].mem.base)
        self.assertNotEqual(ld.reg_name(ld.operands[-1].mem.base), 'x18')
        self.assertEqual(instruction(retry.address + 12).operands[0].imm, START + 24)
        exit_stub = skip.operands[0].imm
        self.assertEqual(instruction(exit_stub).mnemonic, 'str')
        self.assertEqual(instruction(exit_stub + 8).operands[0].imm, START + 28)

    def test_outside_branch_still_cannot_enter_the_store(self):
        with tempfile.TemporaryDirectory() as tmp:
            run = self.rewrite(tmp, (*WORDS, 0x17fffffc))  # outside b to store
        self.assertNotEqual(run.returncode, 0)
        self.assertIn('branch into window 120', run.stderr)

    def test_cannot_skip_clrex_on_the_way_to_the_exit(self):
        with tempfile.TemporaryDirectory() as tmp:
            run = self.rewrite(tmp, (WORDS[0], 0x34000047, *WORDS[2:]))  # cbz w7 directly to b
        self.assertNotEqual(run.returncode, 0)
        self.assertIn('0x10c', run.stderr)


def b(at, to): return 0x14000000 | (to - at) // 4 & 0x3ffffff
def bcond(cond, at, to): return 0x54000000 | ((to - at) // 4 & 0x7ffff) << 5 | cond
def cbz(reg, at, to, non=0): return 0x34000000 | non << 24 | ((to - at) // 4 & 0x7ffff) << 5 | reg
NOP, CLREX, ADD18 = 0xd503201f, 0xd5033f5f, 0x91000652   # add x18, x18, #1
LDAXRB18, STLXRB = 0x085ffc32, 0x0802fc23                # ldaxrb w18, [x1]; stlxrb w2, w3, [x1]
LDAXR, STLXR, CMP18, CMP5 = 0xc85ffc24, 0xc802fc23, 0xeb12009f, 0xeb05009f   # ldaxr x4, [x1]; stlxr w2, x3, [x1]; cmp x4, x18; cmp x4, x5
OTHER_STORE = 0xc805fce6                                 # stlxr w5, x6, [x7]


def over_a_block():
    """0x104: the load; ...; 0x10c: b 0x11c; 0x110: another block, up to a ret; 0x11c: nop; the store; its retry"""
    return [cbz(0, 0x100, 0x110, 1), LDAXRB18, cbz(18, 0x108, 0x100), b(0x10c, 0x11c), NOP, NOP, RET, NOP, STLXRB, cbz(2, 0x124, 0x100, 1), RET]


def store_first():
    """0x104: the store; its retry; ...; 0x110: clrex; ...; 0x120: the load; cmp; b.eq 0x104; b 0x110"""
    return [b(0x100, 0x120), STLXR, cbz(2, 0x108, 0x120, 1), b(0x10c, 0x134), CLREX, NOP, b(0x118, 0x120), NOP,
            LDAXR, CMP18, bcond(0, 0x128, 0x104), b(0x12c, 0x110), NOP, RET]


class SplitWindow(unittest.TestCase):
    """A window whose store does not follow its load in one piece: both parts run from one copy, and what lies between them stays as it is"""

    def rewrite(self, functions, error=None):
        raw = image(functions)
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / 'main'; src.write_bytes(make_nso((raw[:0x1000], raw[0x1000:0x3000], raw[0x3000:])))
            run = subprocess.run([sys.executable, str(TOOLS / 'patch_nso.py'), str(src), tmp, 'main', '--target', 'android'],
                                 env=dict(os.environ, DM_GAME='', DM_REWRITE_J='1'), capture_output=True, text=True)
            if error:
                self.assertNotEqual(run.returncode, 0); self.assertIn(error, run.stderr)
                return None
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            rows = [l.split('\t') for l in (Path(tmp) / 'main.sites.tsv').read_text().splitlines()]
            runs = [l.split('\t') for l in (Path(tmp) / 'main.changed.tsv').read_text().splitlines() if not l.startswith('#')]
            changed = {int(at, 0) + k for at, n in runs for k in range(0, int(n, 0), 4)}
            return rows, changed, (Path(tmp) / 'main.patched.bin').read_bytes()

    def copy_of(self, patched, at):
        """The instructions of the stub a site branches to"""
        md = Cs(CS_ARCH_ARM64, CS_MODE_ARM); md.detail = True
        entry = next(md.disasm(patched[at:at + 4], at)); self.assertEqual(entry.mnemonic, 'b')
        stub = entry.operands[0].imm
        ins = list(md.disasm(patched[stub:stub + 160], stub))
        return ins[next(n for n, x in enumerate(ins) if x.mnemonic.startswith('ldax')):]

    def test_over_a_block(self):
        rows, changed, patched = self.rewrite({0x100: over_a_block()})
        self.assertIn(['0x104', 'W', '0x110'], rows); self.assertIn(['0x11c', 'W', '0x128'], rows)
        self.assertTrue({0x104, 0x108, 0x10c, 0x11c, 0x120, 0x124} <= changed)
        self.assertTrue({0x110, 0x114, 0x118}.isdisjoint(changed))
        ins = self.copy_of(patched, 0x104)
        self.assertEqual([x.mnemonic for x in ins[:6]], ['ldaxrb', 'cbz', 'b', 'nop', 'stlxrb', 'cbnz'])
        self.assertEqual(ins[2].operands[0].imm, ins[3].address)
        self.assertEqual([x.mnemonic for x in ins[6:10]], ['str', 'ldp', 'b', 'nop'])   # after the store
        self.assertEqual(ins[8].operands[0].imm, 0x128)

    def test_store_first(self):
        rows, changed, patched = self.rewrite({0x100: store_first()})
        self.assertIn(['0x120', 'W', '0x12c'], rows); self.assertIn(['0x104', 'W', '0x10c'], rows)
        self.assertFalse(any(r[0] == '0x124' for r in rows), 'the comparison with x18 has no stub of its own, which would lose the reservation')
        self.assertTrue({0x10c, 0x110, 0x114, 0x118, 0x11c}.isdisjoint(changed))
        ins = self.copy_of(patched, 0x120)
        self.assertEqual([x.mnemonic for x in ins[:3]], ['ldaxr', 'cmp', 'b.eq'])
        self.assertNotIn('x18', ins[1].op_str)
        self.assertEqual(ins[5].operands[0].imm, 0x12c)                    # not equal: on to the b to the clrex
        store, retry = ins[7:9]
        self.assertEqual((store.mnemonic, retry.mnemonic), ('stlxr', 'cbnz'))
        self.assertEqual(ins[2].operands[-1].imm, store.address); self.assertEqual(retry.operands[-1].imm, ins[0].address)
        self.assertEqual(ins[11].operands[0].imm, 0x10c)

    def test_a_later_store_is_not_taken_for_the_first_one(self):
        words = store_first()[:-1] + [b(0x134, 0x13c), OTHER_STORE, RET]
        words[5] = b(0x114, 0x134)
        self.assertIn(['0x104', 'W', '0x10c'], self.rewrite({0x100: words})[0])
        words = store_first(); words[5] = OTHER_STORE   # right after the clrex
        self.assertIn(['0x104', 'W', '0x10c'], self.rewrite({0x100: words})[0])

    def test_nothing_enters_a_part(self):
        for words, at, to in ((over_a_block(), 0x100, 0x11c), (store_first(), 0x118, 0x104)):
            enter = list(words); enter[(at - 0x100) // 4] = cbz(0, at, to, 1) if at == 0x100 else b(at, to)
            self.rewrite({0x100: enter}, f'branch into window {at:x}')
            self.rewrite({0x100: words, 0x200: [b(0x200, to), RET]}, 'branch into split window from another function 200')

    def test_a_block_that_falls_into_the_store_is_no_split(self):
        words = over_a_block(); words[6] = NOP
        self.rewrite({0x100: words}, 'branch into window 100')

    def test_windows_without_x18_leave_the_block_alone(self):
        words = [cbz(0, 0x100, 0x10c, 1), LDAXRB18 & ~0x1f | 4, b(0x108, 0x114), ADD18, RET, STLXRB, cbz(2, 0x118, 0x104, 1), RET]
        rows = self.rewrite({0x100: words})[0]
        self.assertIn(['0x10c', 'x18'], rows); self.assertFalse(any(r[1] == 'W' for r in rows))
        words = store_first(); words[9] = CMP5; words[12:] = [ADD18, OTHER_STORE, RET]
        rows = self.rewrite({0x100: words})[0]
        self.assertIn(['0x130', 'x18'], rows); self.assertFalse(any(r[1] == 'W' for r in rows))

    def test_a_retry_of_a_window_before_it_stays_a_retry(self):
        words = [LDAXR, CMP18, bcond(1, 0x108, 0x118), STLXR, cbz(2, 0x110, 0x120, 1), b(0x114, 0x138), CLREX, b(0x11c, 0x130),
                 LDAXR, CMP5, bcond(0, 0x128, 0x10c), b(0x12c, 0x118), NOP, OTHER_STORE, RET]
        rows = self.rewrite({0x100: words})[0]
        self.assertEqual([r for r in rows if r[1] == 'W'], [['0x100', 'W', '0x114']])


if __name__ == '__main__': unittest.main()
