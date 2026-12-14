"""The rewriter's instruction relocator (packer/nso_asm.py relocate, reloc_class, reloc_width, reloc_check, reloc_layout) on synthetic code: every class of
instruction that reads the PC is moved to the same target (or where moved code went) with the size its class gives, and everything it cannot move exactly is
refused. With unicorn installed, moved code is also run and checked against the original's results."""
import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import nso_asm
from nso_asm import B, ADRP, RelocError, relocate, reloc_class, reloc_width, reloc_target, reloc_check, reloc_layout

try:
    import unicorn as uc
    from unicorn import arm64_const as arm
except ImportError:
    uc = arm = None


def b_cond(cond, frm, to): return 0x54000000 | ((((to - frm) >> 2) & 0x7FFFF) << 5) | cond
def cbz(rt, frm, to, nz=False, sf=1): return (sf << 31) | 0x34000000 | (nz << 24) | ((((to - frm) >> 2) & 0x7FFFF) << 5) | rt
def tbz(rt, bit, frm, to, nz=False): return ((bit >> 5) << 31) | 0x36000000 | (nz << 24) | ((bit & 31) << 19) | ((((to - frm) >> 2) & 0x3FFF) << 5) | rt
def adr(rd, frm, to): d = to - frm; return 0x10000000 | ((d & 3) << 29) | (((d >> 2) & 0x7FFFF) << 5) | rd
def bl(frm, to): return B(frm, to) | 0x80000000


class Classes(unittest.TestCase):
    OLD, NEW = 0x5763e4, 0x1f00000

    def test_each_class_and_its_size(self):
        o = self.OLD
        for w, k, n in ((B(o, o + 0x40), 'b', 1), (bl(o, o - 0x1000), 'bl', 1), (ADRP(3, o, 0xdb8000), 'adrp', 1), (adr(5, o, o + 0x123), 'adr', 2),
                        (b_cond(0xB, o, o + 8), 'b.cond', 2), (cbz(9, o, o + 0x20), 'cbz', 2), (cbz(9, o, o - 0x20, nz=True, sf=0), 'cbz', 2),
                        (tbz(4, 37, o, o + 0x10), 'tbz', 2), (tbz(4, 2, o, o - 0x10, nz=True), 'tbz', 2),
                        (0x1e2a5800, None, 1), (0xd65f03c0, None, 1), (0xa9bf7bfd, None, 1)):
            self.assertEqual(reloc_class(w), k, f'{w:08x}')
            self.assertEqual(reloc_width(w), n, f'{w:08x}')
            got = relocate(w, o, self.NEW)
            self.assertEqual(len(got), n, f'{w:08x}')
            if k is None: self.assertEqual(got, [w])

    def test_same_target_after_the_move(self):
        o, n = self.OLD, self.NEW
        for w in (B(o, o + 0x40), bl(o, 0xa0d610), B(o, 0x308aa0)):
            [x] = relocate(w, o, n)
            self.assertEqual(reloc_target(x, n), reloc_target(w, o)); self.assertEqual(x >> 31, w >> 31)
        [x] = relocate(ADRP(16, o, 0xdb89a0), o, n)   # the same page
        self.assertEqual(x & 31, 16); self.assertEqual(reloc_target(x, n), 0xdb8000)

    def test_adr_becomes_adrp_add(self):
        o, n = self.OLD, self.NEW
        p, a = relocate(adr(7, o, 0x5863e9), o, n)
        self.assertEqual(p, ADRP(7, n, 0x5863e9)); self.assertEqual(a, nso_asm.ADDI(7, 7, 0x3e9))

    def test_conditional_branches_skip_over_an_inverted_condition(self):
        o, n, t = self.OLD, self.NEW, self.OLD + 0x30
        for w, inv in ((b_cond(0x0, o, t), b_cond(0x1, n, n + 8)), (b_cond(0xD, o, t), b_cond(0xC, n, n + 8)),
                       (cbz(8, o, t), cbz(8, n, n + 8, nz=True)), (cbz(8, o, t, nz=True, sf=0), cbz(8, n, n + 8, sf=0)),
                       (tbz(3, 40, o, t), tbz(3, 40, n, n + 8, nz=True)), (tbz(3, 1, o, t, nz=True), tbz(3, 1, n, n + 8))):
            self.assertEqual(relocate(w, o, n), [inv, B(n + 4, t)], f'{w:08x}')

    def test_moved_targets_follow_the_code(self):
        o, n = self.OLD, self.NEW
        moved = {o + 0x40: 0x1f10000, o - 0x8: 0x1f20000}
        self.assertEqual(relocate(B(o, o + 0x40), o, n, moved), [B(n, 0x1f10000)])
        self.assertEqual(relocate(cbz(1, o, o - 8), o, n, moved)[1], B(n + 4, 0x1f20000))
        self.assertEqual(relocate(adr(2, o, o + 0x40), o, n, moved), [ADRP(2, n, 0x1f10000), nso_asm.ADDI(2, 2, 0)])
        self.assertEqual(relocate(B(o, o + 0x44), o, n, moved), [B(n, o + 0x44)])   # not moved: stays

    def test_refused(self):
        o = self.OLD
        for w, why in ((0x58000040, 'literal'), (0x18000040, 'literal'), (0x98000040, 'literal'), (0xd8000040, 'literal'), (0x1c000040, 'literal'),
                       (0x9c000040, 'literal'), (0x54000050, 'bc.cond'), (b_cond(0xE, o, o + 8), 'no inverse'), (b_cond(0xF, o, o + 8), 'no inverse'),
                       (adr(31, o, o + 8), 'adr xzr'), (0x74000000, 'compare-and-branch'), (0xf5000000, 'compare-and-branch')):
            with self.assertRaisesRegex(RelocError, why, msg=f'{w:08x}'): reloc_class(w)
            with self.assertRaisesRegex(RelocError, why, msg=f'{w:08x}'): relocate(w, o, 0x1000)
            with self.assertRaisesRegex(RelocError, why, msg=f'{w:08x}'): reloc_width(w)

    def test_out_of_reach_refused(self):
        o = 0x100000
        with self.assertRaisesRegex(RelocError, 'cannot reach'): relocate(B(o, o + 4), o, o + 0x8000008)
        with self.assertRaisesRegex(RelocError, 'cannot reach'): relocate(cbz(0, o, o + 4), o, o + 0x8000008)
        with self.assertRaisesRegex(RelocError, 'cannot reach'): relocate(ADRP(0, o, o), o, o + 0x100001000)
        self.assertEqual(len(relocate(B(o, o + 4), o, o + 0x7fffff8)), 1)   # within ±128 MiB

    def test_adrp_of_a_page_with_moved_code_refused(self):
        o = self.OLD
        with self.assertRaisesRegex(RelocError, 'holds moved code'): relocate(ADRP(0, o, o + 0x2000), o, 0x1000, {o + 0x2010: 0x5000})
        self.assertEqual(len(relocate(ADRP(0, o, o + 0x2000), o, 0x1000, {o + 0x3000: 0x5000})), 1)


class Blocks(unittest.TestCase):
    def test_layout_by_class_size_and_forward_branches(self):
        # two runs of code written at 0x1000 and 0x8000: the first branches forward into the second, the second back into the first
        words = [(0x1000, cbz(0, 0x1000, 0x8004)), (0x1004, adr(1, 0x1004, 0x8000)), (0x1008, B(0x1008, 0x8000)),
                 (0x8000, 0xd503201f), (0x8004, b_cond(0x1, 0x8004, 0x1000)), (0x8008, 0xd65f03c0)]
        reloc_check(words)
        start = 0x400000
        m = reloc_layout(words, start)
        self.assertEqual(m, {0x1000: start, 0x1004: start + 8, 0x1008: start + 16, 0x8000: start + 20, 0x8004: start + 24, 0x8008: start + 32})
        out = [x for old, w in words for x in relocate(w, old, m[old], m)]
        self.assertEqual(len(out), 9)
        self.assertEqual(out[1], B(start + 4, start + 24))                    # cbz → the moved 0x8004
        self.assertEqual(out[2:4], [ADRP(1, start + 8, start + 20), nso_asm.ADDI(1, 1, (start + 20) & 0xfff)])
        self.assertEqual(out[4], B(start + 16, start + 20))
        self.assertEqual(out[7], B(start + 28, start))                        # b.ne back to the moved 0x1000

    def test_check_refuses(self):
        for words, why in (([(0x1002, 0xd65f03c0)], 'multiple of 4'), ([(0x1000, 0xd65f03c0), (0x1000, 0xd65f03c0)], 'repeated'),
                           ([(0x1000, 0xd503201f)], 'fall through'), ([(0x1000, bl(0x1000, 0x2000))], 'fall through'),
                           ([(0x1000, cbz(0, 0x1000, 0x2000)), (0x2000, 0xd65f03c0)], 'fall through'),
                           ([(0x1000, 0x58000040), (0x1004, 0xd65f03c0)], 'literal')):
            with self.assertRaisesRegex(RelocError, why, msg=str(words)): reloc_check(words)
        for last in (B(0x1000, 0x5000), 0xd65f03c0, 0xd61f0220):   # b, ret, br x17 end a run
            reloc_check([(0x1000, last), (0x2000, 0xd65f03c0)])


@unittest.skipIf(uc is None, 'optional ARM64 execution dependency: unicorn')
class Execution(unittest.TestCase):
    """Moved code computes what the original computes: each case runs once at its old address and once moved, from the same registers"""
    OLD, NEW, END = 0x10000, 0x200000, 0x30000

    def run_at(self, words, at, regs, nzcv=0):
        u = uc.Uc(uc.UC_ARCH_ARM64, uc.UC_MODE_ARM)
        u.mem_map(0, 0x400000)
        for a, w in words: u.mem_write(a, struct.pack('<I', w))
        u.mem_write(self.END, struct.pack('<I', 0xd503201f))
        for r, v in regs.items(): u.reg_write(getattr(arm, f'UC_ARM64_REG_{r}'), v)
        u.reg_write(arm.UC_ARM64_REG_NZCV, nzcv)
        u.emu_start(at, self.END, count=100)
        return [u.reg_read(getattr(arm, f'UC_ARM64_REG_X{i}')) for i in range(8)]

    def case(self, code, regs, nzcv=0):
        o, n = self.OLD, self.NEW
        words = [(o + 4 * i, w) for i, w in enumerate(code)]
        m = reloc_layout(words, n)
        moved, pos = [], n
        for a, w in words:
            for x in relocate(w, a, pos, m): moved.append((pos, x)); pos += 4
        self.assertEqual(self.run_at(moved, n, regs, nzcv), self.run_at(words, o, regs, nzcv), [f'{w:08x}' for w in code])

    def test_moved_code_runs_the_same(self):
        o, e = self.OLD, self.END
        mov = lambda rd, imm: 0xd2800000 | (imm << 5) | rd
        ret_to_end = lambda at: B(at, e)
        for x0 in (0, 1, 5):
            for nzcv in (0, 0x40000000, 0x80000000):
                code = [cbz(0, o, o + 12), mov(1, 7), ret_to_end(o + 8), b_cond(0x0, o + 12, o + 24), mov(2, 9), ret_to_end(o + 20),
                        tbz(0, 0, o + 24, o + 36, nz=True), mov(3, 11), ret_to_end(o + 32), adr(4, o + 36, o + 4), bl(o + 40, o + 48), ret_to_end(o + 44),
                        mov(5, 13), ret_to_end(o + 52)]
                self.case(code, {'X0': x0}, nzcv)


if __name__ == '__main__':
    unittest.main()
