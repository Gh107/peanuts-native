# AArch64 instruction encoders of the NSO rewriter (dm/tools/patch_nso.py) and of the per-build patch files (dm/tools/sdk_patches.py, dm/games/<id>/patches.py),
# which assemble their stubs with them. Each returns the instruction word; a branch asserts its reach
def B(frm, to):
    off = to - frm; assert -(1 << 27) <= off < (1 << 27) and off % 4 == 0
    return 0x14000000 | ((off >> 2) & 0x3FFFFFF)
def STP(t, t2, n, off): return 0xA9000000 | (((off // 8) & 0x7F) << 15) | (t2 << 10) | (n << 5) | t
def LDP(t, t2, n, off): return 0xA9400000 | (((off // 8) & 0x7F) << 15) | (t2 << 10) | (n << 5) | t
def STP_PRE(t, t2, n, off): return 0xA9800000 | (((off // 8) & 0x7F) << 15) | (t2 << 10) | (n << 5) | t
def LDP_POST(t, t2, n, off): return 0xA8C00000 | (((off // 8) & 0x7F) << 15) | (t2 << 10) | (n << 5) | t
def STUR(t, n, off): return 0xF8000000 | ((off & 0x1FF) << 12) | (n << 5) | t   # stur xt,[xn,#off] (off may be negative)
def LDUR(t, n, off): return 0xF8400000 | ((off & 0x1FF) << 12) | (n << 5) | t   # ldur xt,[xn,#off]
def LDRX(t, n, imm12=0): return 0xF9400000 | (imm12 << 10) | (n << 5) | t
def STRX(t, n, imm12=0): return 0xF9000000 | (imm12 << 10) | (n << 5) | t
def MRS_TPIDRRO(t): return 0xD53BD060 | t
def MRS_TPIDR(t): return 0xD53BD040 | t     # mrs xt, tpidr_el0
def ADRP(dd, pc, target):
    imm = ((target & ~0xFFF) - (pc & ~0xFFF)) >> 12; assert -(1 << 20) <= imm < (1 << 20)
    return 0x90000000 | ((imm & 3) << 29) | (((imm >> 2) & 0x7FFFF) << 5) | dd
def ADDI(dd, n, imm12, sh=0): return 0x91000000 | (sh << 22) | (imm12 << 10) | (n << 5) | dd
def ADDR(dd, n, m): return 0x8B000000 | (m << 16) | (n << 5) | dd
def SUBI(dd, n, imm12, sh=0): return 0xD1000000 | (sh << 22) | (imm12 << 10) | (n << 5) | dd
def BR(n): return 0xD61F0000 | (n << 5)
def CMPR(n, m): return 0xEB00001F | (m << 16) | (n << 5)   # cmp xn, xm (subs xzr)
def BEQ(frm, to):
    off = to - frm; assert -(1 << 20) <= off < (1 << 20) and off % 4 == 0
    return 0x54000000 | (((off >> 2) & 0x7FFFF) << 5)
def BRK(imm): return 0xD4200000 | ((imm & 0xFFFF) << 5)
def BLR(n): return 0xD63F0000 | (n << 5)
NOP = 0xD503201F


# ---- Moving code: instructions written for one address, re-encoded for another (a profile's frame step rows step_reloc_block / step_reloc_site, nso_match.py
# frame_step_program; dm/games/README.md). Here, not in a module of its own: a new file in the rewrite key's file list (scripts/pack_android.py REWRITER) would rewrite
# every pack. relocate(w, old, new, moved) gives the words that do at new what w did at old, for every instruction that reads the PC:
#   b, bl                    one word, to the same target (or where moved puts it)
#   adrp                     one word, to the same 4 KiB page (moved code never: a page holding moved code is refused, which of the two is meant cannot be told)
#   adr                      two words, adrp + add of the same register, to the same target (or where moved puts it); adr xzr refused (add would write sp)
#   b.cond, cbz/cbnz, tbz/tbnz  two words: the inverted condition skipping the next word, then b to the target (or where moved puts it); b.al / b.nv refused (no
#                            inverse)
# The expansion is by class, never by distance, so an instruction's size is known before any address is (reloc_width): a block lays out in one pass, a forward
# branch to a word placed later included, and the same rows give the same layout wherever the patch area is. Everything else that reads the PC is refused
# (RelocError), never guessed: loads and prefetches from a literal (ldr, ldrsw, prfm, the SIMD ldr), bc.cond, the compare-and-branch extension (CB<cc>, CBB, CBH).
# Any other instruction is one word and moves as it is. A target out of reach after the move (b: ±128 MiB, adrp: ±4 GiB) is refused.
# A block (reloc_layout, reloc_check) is a list of (old address, word) placed back to back in its order: a word whose next one in the list is not its old
# address + 4 (and the last word) must not fall through (b, br or ret), since the word after it is no longer the one it ran into.
class RelocError(ValueError):
    pass


def _sx(n, bits): return n - (1 << bits) if n & (1 << (bits - 1)) else n


def reloc_class(w):
    """How relocate moves an instruction word: 'b', 'bl', 'adrp', 'adr', 'b.cond', 'cbz' (cbz, cbnz), 'tbz' (tbz, tbnz), or None (it does not read the PC).
    Raises RelocError for one that reads the PC and that relocate does not move"""
    w &= 0xFFFFFFFF
    if w & 0x7C000000 == 0x14000000: return 'bl' if w >> 31 else 'b'
    if w & 0x9F000000 == 0x90000000: return 'adrp'
    if w & 0x9F000000 == 0x10000000:
        if w & 31 == 31: raise RelocError(f'{w:08x}: adr xzr (adrp + add would write sp)')
        return 'adr'
    if w & 0xFF000000 == 0x54000000:
        if w & 0x10: raise RelocError(f'{w:08x}: bc.cond is not moved')
        if w & 0xF >= 0xE: raise RelocError(f'{w:08x}: b.al / b.nv has no inverse condition')
        return 'b.cond'
    if w & 0x7E000000 == 0x34000000: return 'cbz'
    if w & 0x7E000000 == 0x36000000: return 'tbz'
    if w & 0x3B000000 == 0x18000000: raise RelocError(f'{w:08x}: a load or prefetch from a literal is not moved')
    if w & 0x7E000000 == 0x74000000: raise RelocError(f'{w:08x}: a compare-and-branch extension instruction is not moved')
    return None


def reloc_width(w):
    """The number of words relocate gives for w (by its class alone, whatever the addresses)"""
    return 2 if reloc_class(w) in ('adr', 'b.cond', 'cbz', 'tbz') else 1


def reloc_target(w, old):
    """The address an instruction at old branches to or takes (adrp: its page), or None"""
    k = reloc_class(w)
    if k in ('b', 'bl'): return old + _sx(w & 0x3FFFFFF, 26) * 4
    if k == 'adrp': return (old & ~0xFFF) + (_sx(((w >> 5 & 0x7FFFF) << 2) | (w >> 29 & 3), 21) << 12)
    if k == 'adr': return old + _sx(((w >> 5 & 0x7FFFF) << 2) | (w >> 29 & 3), 21)
    if k in ('b.cond', 'cbz'): return old + _sx(w >> 5 & 0x7FFFF, 19) * 4
    if k == 'tbz': return old + _sx(w >> 5 & 0x3FFF, 14) * 4
    return None


def relocate(w, old, new, moved=None):
    """[words] that do at new what the instruction word w did at old. moved: {old address: new address} of code that moved (a block's words, aliases): a branch
    or adr target there goes to its new address; any other target stays where it is. Raises RelocError (above)"""
    w &= 0xFFFFFFFF; moved = moved or {}
    k = reloc_class(w)
    if k is None: return [w]
    t = reloc_target(w, old)
    try:
        if k == 'adrp':
            if any(t <= a < t + 0x1000 for a in moved): raise RelocError(f'{old:#x}: adrp of page {t:#x}, which holds moved code')
            return [ADRP(w & 31, new, t)]
        t = moved.get(t, t)
        if k in ('b', 'bl'): return [B(new, t) | (w & 0x80000000)]
        if k == 'adr': return [ADRP(w & 31, new, t), ADDI(w & 31, w & 31, t & 0xFFF)]
        bits = 14 if k == 'tbz' else 19
        inverse = w ^ (1 if k == 'b.cond' else 0x01000000)
        return [(inverse & ~(((1 << bits) - 1) << 5)) | (2 << 5), B(new + 4, t)]
    except AssertionError:
        raise RelocError(f'{old:#x}: {w:08x} at {new:#x} cannot reach {t:#x}') from None


def reloc_check(words):
    """Refuses (RelocError) a block [(old address, word)] relocate cannot move exactly: an old address not a multiple of 4 or repeated, a word it refuses, a word
    that falls through to one that is not next in the block"""
    seen = set()
    for i, (old, w) in enumerate(words):
        if old % 4: raise RelocError(f'{old:#x}: not a multiple of 4')
        if old in seen: raise RelocError(f'{old:#x}: repeated')
        seen.add(old); reloc_class(w)
        if (i + 1 == len(words) or words[i + 1][0] != old + 4) and not (w & 0xFC000000 == 0x14000000 or w & 0xFFFFFC1F in (0xD61F0000, 0xD65F0000)):
            raise RelocError(f'{old:#x}: {w:08x} can fall through, and the word after it in the block is not the one at {old + 4:#x}')


def reloc_layout(words, start):
    """{old address: new address} of a block [(old address, word)] placed from start in its order (reloc_width words each)"""
    out = {}
    for old, w in words: out[old] = start; start += 4 * reloc_width(w)
    return out
