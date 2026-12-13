# PEANUTS: Yacht Club Games' YCD containers, for shader_split.py (Mina the Hollower's shaders). Whole file Peanuts' own.
#
# Every RomFS file of the engine is a YCD container (little-endian): 'YCD\0', u32 version 8, u32 header length (0xc0 at the top level, 0x100 / 0x140 / 0x180 nested), u32 0,
# u64 type hash (+0x10: 0x00dabfa453c79641 for a .pak.yc), u32 0, u32 type (+0x24: 2 .pak.yc and .cmap.yc, 8 .tlb.yc, 9 / 14 .sndbnk.yc), u64 body offset (+0x28, = the header length),
# u64 body end (+0x30; in a .pak.yc the first member's offset), u64 container length (+0x38), u64 decoded length (+0x40, equal to +0x38 in every file of Mina: nothing is compressed), u64 8 (+0x48),
# 0x20 bytes of 0xff, a 0x20-byte digest at +0x80. Offsets inside the body are self-relative: a reference is {u32 tag, u32 offset} and points at
# (the reference's own address) + offset; the tag is 0x10 for every reference but the last one of a run, which has 0xffffffff.
# A .pak.yc's body is a member table: u32 count * 0x10, u32 count * 4, a reference to the entries; then per entry (0x20 bytes) u32 0, u32 name length,
# a reference to the name (NUL-terminated, in the string block after the entries), u32 member length, u32 alignment (0x40), a reference to the member bytes.
# Members are stored as they are (a member may itself be a YCD: .tlb.yc, .pal.yc ...).
# Shader members (shaders.pak.yc, 'shaders/<name>.vert.bin' / '.frag.bin'): u32 control length (0x880), u32 code length, the NVN control section, then the code area.
# 'shaders/shader.db' names the programs: u32 magic 0xa03e942e, u32 group count, u32 variant count, u32 group table offset (0x20), u32 variant table offset,
# u32 string block offset, u32 string block end, u32 length; a variant is 16 bytes {u32 name offset in the string block (u8 length, then the name, NUL),
# u32 vertex group hash (0 = a variant the game does not ship), u32 name hash, u16 vertex variant index, u16 pixel variant index}; a program's shaders are
# 'shaders/<name of its vertex variant>.vert.bin' and 'shaders/<name of its pixel variant>.frag.bin' (Mina: 120 programs over 20 vertex and 94 pixel shaders;
# font_OVERRIDE_COLOR_CLIP takes font_OVERRIDE_COLOR_CLIP_INVERSE.vert, so the names alone do not give the pairs).
import struct

YCD = b'YCD\0'
DB_MAGIC = 0xa03e942e


class Error(ValueError): pass


def header(h, size):
    """(body offset, body end) of a YCD container whose first bytes are h (at least 0x48) and whose length is size; Error when they do not fit"""
    if h[:4] != YCD or len(h) < 0x48: raise Error('not a YCD container')
    ver, hl = struct.unpack_from('<II', h, 4)
    body, bend, clen, ulen = struct.unpack_from('<4Q', h, 0x28)
    if ver != 8 or hl < 0x48 or body < hl or not body <= bend <= size or clen != size: raise Error(f'YCD header (version {ver}, header {hl:#x}, body {body:#x}..{bend:#x}, length {clen:#x}) does not fit the {size:#x}-byte file')
    if ulen != clen: raise Error(f'YCD container of {clen:#x} bytes decodes to {ulen:#x}: compressed containers are not read')
    return body, bend


def ref(t, at):
    """The target of the self-relative reference at at"""
    return at + struct.unpack_from('<I', t, at + 4)[0]


def pak_entries(t, size):
    """[(name, offset, length)] of a .pak.yc member table; t = the file's bytes up to the body's end at least, size = the file's length. Error when the body is not a member table"""
    body, end = header(t, size)
    if len(t) < end or end - body < 0x10: raise Error('YCD body shorter than a member table')
    a, b = struct.unpack_from('<II', t, body)
    n = b >> 2
    if b & 3 or a != n * 0x10: raise Error('YCD body is not a member table')
    tab = ref(t, body + 8)
    if not body + 0x10 <= tab or tab + n * 0x20 > end: raise Error('YCD member table runs past the body')
    out = []
    for i in range(n):
        e = tab + i * 0x20
        nl = struct.unpack_from('<I', t, e + 4)[0]; at = ref(t, e + 8)
        ln, al = struct.unpack_from('<II', t, e + 16); off = ref(t, e + 24)
        if not tab + n * 0x20 <= at <= end - nl - 1 or t[at + nl] != 0: raise Error(f'YCD member {i}: name outside the string block')
        if off + ln > size or al & (al - 1) or al and off % al: raise Error(f'YCD member {i}: {ln:#x} bytes at {off:#x} do not fit the file')
        out.append((bytes(t[at:at + nl]).decode('utf-8', 'replace'), off, ln))
    return out


def shader_member(m):
    """(control section, code area) of a shader member: u32 control length, u32 code length, then both; None when m is not one"""
    if len(m) < 8: return None
    cl, kl = struct.unpack_from('<II', m, 0)
    if cl < 0x24 or 8 + cl + kl != len(m): return None
    return bytes(m[8:8 + cl]), bytes(m[8 + cl:])


def db_programs(d):
    """[(program, vertex variant, pixel variant)] of a shader.db; Error when d is not one"""
    if len(d) < 0x20: raise Error('shader.db too short')
    magic, ng, nv, go, vo, so, se, ln = struct.unpack_from('<8I', d, 0)
    if magic != DB_MAGIC or ln != len(d) or not go <= vo and vo + nv * 16 <= so <= se <= ln: raise Error('not a shader.db')
    def name(o):
        if o >= se - so: raise Error(f'shader.db name offset {o:#x} outside the string block')
        n = d[so + o]; return bytes(d[so + o + 1:so + o + 1 + n]).decode('utf-8', 'replace')
    recs = [struct.unpack_from('<IIIHH', d, vo + 16 * i) for i in range(nv)]
    out = []
    for o, vh, _, vi, pi in recs:
        if not vh or o == 0xffffffff or vi >= nv or pi >= nv: continue   # a variant the game does not ship
        out.append((name(o), name(recs[vi][0]), name(recs[pi][0])))
    return out
