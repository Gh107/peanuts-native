# A Criterion Bundle 2 of version 2 as Burnout Paradise Remastered writes it (its SHADERS.BNDL and 2,881 other bundles): three blocks and 0x40-byte entries,
# where ssr_bnd2 (bnd2_resources) reads version 3's four blocks and 0x50-byte entries (Need for Speed: Hot Pursuit Remastered).
# Header: +0x04 version (2), +0x08 platform, +0x10 entry count, +0x14 entry table offset, +0x18 three block data offsets (u32), +0x24 flags (bit 0: resources
# zlib-compressed). An entry: +0x00 resource ID u64, +0x08 import hash u64, +0x10 three uncompressed sizes, +0x1C three sizes on disk (each with the alignment
# in the top nibble), +0x28 three offsets (from that block's data offset), +0x34 import offset, +0x38 type ID, +0x3C import count u16, flags u8, stream index u8.
# The game keeps one whole GLSLC output in block 1 of each type 0x12 resource. A bundle that does not hold together in this layout is given back (ssr_bnd2 next).
# A reader of shader_split.py: shader_readers.py has the contract and the order
import struct
import zlib

MAGICS = ((4, struct.pack('<I', 2)),)   # the version after the tag (the tag itself is ssr_bnd2's claim; takes checks it)
JOB = None
BLOCKS, ENTRY = 3, 0x40


def takes(ss, path, rel, head, args):
    return head[:4] == b'bnd2' and struct.unpack_from('<I', head, 4)[0] == 2


def resources(d):
    """→ [(resource ID, type, block, data)], or None when the bundle does not hold together in version 2's layout"""
    if len(d) < 0x28: return None
    cnt, eoff, *datoff = struct.unpack_from('<5I', d, 0x10)
    flags, = struct.unpack_from('<I', d, 0x24)
    end = eoff + cnt * ENTRY
    if eoff < 0x28 or end > len(d): return None
    out = []
    for i in range(cnt):
        e = eoff + i * ENTRY
        rid, = struct.unpack_from('<Q', d, e)
        unpacked, stored, offs = (struct.unpack_from('<3I', d, e + o) for o in (0x10, 0x1C, 0x28))
        typ, = struct.unpack_from('<I', d, e + 0x38)
        for k in range(BLOCKS):
            n, expected = stored[k] & 0x0FFFFFFF, unpacked[k] & 0x0FFFFFFF
            if not n:
                if expected: return None
                continue
            start = datoff[k] + offs[k]
            if start < end or start + n > len(d): return None
            raw = d[start:start + n]
            if flags & 1:
                dec = zlib.decompressobj()
                try: raw = dec.decompress(raw, expected + 1)
                except zlib.error: return None
                if not dec.eof or len(raw) != expected: return None
            elif len(raw) != expected: return None
            out.append((rid, typ, k, raw))
    return out


def scan(ss, path, rel, head, args, found, trees):
    with ss.open(path, 'rb') as f: d = f.read()
    res = resources(d)
    if res is None: return None
    for rid, typ, k, r in res:
        if b'\x91\x68\x86\x19' in r: found += ss.glslc_shaders(r, f'/{rel}/{rid:016x}.{typ:x}.{k}', need=False)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
