# PEANUTS: the .hvp archives of Blobfish's Godot 3.6 builds, for shader_split.py (Brotato's shaders). Whole file Peanuts' own.
#
# Brotato's RomFS holds two of them, boot.hvp (2 MB) and data.hvp (382 MB). Little-endian: u32 version (0x60000), u32 0, u32 entry count, u32 (a hash), u32 names length;
# the names (NUL-terminated, each entry points at its own) from +0x14, 4 zero bytes, then one 28-byte entry per index:
# {u32 kind, u32 name hash, u32 size, u32 name offset, u32 a, u32 b, u32 checksum (not CRC32 of either form)}.
#   kind 0: a file stored as it is: a = offset, b = size (equal to the size before it)
#   kind 1: a file in one LZO1X stream: a = offset, b = stream length; size = the decoded length
#   kind 4: a directory: a = child count, b = first child's index (children are consecutive). Entry 0 is the root, whose name is not used.
# Brotato keeps its shaders in boot.hvp as compiled packages, zoe/<platform>/<name>.zfx (desktop, nx, ounce, ps4, ps5, xbs, xone and _shaders); shader_split.py reads the nx ones (zfx_shaders).
import struct

VERSION = 0x60000
ENTRY = 28
STORED, LZO, DIR = 0, 1, 4


class Error(ValueError): pass


def entries(d):
    """[(path, kind, size, offset, stored length)] of every file of an .hvp whose bytes are d; Error when d is not one"""
    if len(d) < 0x14: raise Error('shorter than an .hvp header')
    ver, zero, n, _, nl = struct.unpack_from('<5I', d)
    if ver != VERSION or zero or not n: raise Error('not an .hvp archive')
    nb, tb = 0x14, 0x14 + nl + 4
    if tb + ENTRY * n > len(d): raise Error('the entry table runs past the end of the file')
    es = [struct.unpack_from('<7I', d, tb + ENTRY * i) for i in range(n)]
    if es[0][0] != DIR: raise Error('entry 0 is not the root directory')

    def name(off):
        if off >= nl: raise Error(f'a name offset {off:#x} past the names')
        e = d.find(b'\0', nb + off, nb + nl)
        return d[nb + off:e if e >= 0 else nb + nl].decode('utf-8', 'replace')
    out, todo, seen = [], [(0, '')], set()
    while todo:
        i, base = todo.pop()
        if i in seen: raise Error(f'directory {i} reached twice')
        seen.add(i)
        _, _, _, _, cnt, first, _ = es[i]
        if first + cnt > n: raise Error(f'directory {i} has children past the table')
        for k in range(first, first + cnt):
            kind, _, size, noff, a, b, _ = es[k]
            p = f'{base}/{name(noff)}' if base else name(noff)
            if kind == DIR: todo.append((k, p))
            elif kind in (STORED, LZO):
                if a + b > len(d) or kind == STORED and b != size: raise Error(f'{p}: its bytes run past the file')
                out.append((p, kind, size, a, b))
            else: raise Error(f'{p}: unknown entry kind {kind}')
    return out


def read(d, e):
    """The decoded bytes of entry e (one of entries(d))"""
    p, kind, size, off, n = e
    return bytes(d[off:off + n]) if kind == STORED else lzo1x(d[off:off + n], size, p)


def lzo1x(src, size, label='LZO1X'):
    """An LZO1X stream (as lzo1x_decompress_safe decodes it); Error unless it ends on its end marker, uses all of src and decodes to size bytes"""
    out, ip, n = bytearray(), 0, len(src)

    def byte():
        nonlocal ip
        if ip >= n: raise Error(f'{label}: the stream ends early')
        ip += 1
        return src[ip - 1]

    def run(base):   # a length past its field: 0 bytes add 255 each, then the last byte
        ln = 0
        while (c := byte()) == 0: ln += 255
        return ln + base + c

    def lit(k):
        nonlocal ip
        if ip + k > n: raise Error(f'{label}: literals run past the stream')
        out.extend(src[ip:ip + k]); ip += k

    def copy(dist, ln):
        s = len(out) - dist
        if s < 0: raise Error(f'{label}: a match reaches before the output')
        if dist >= ln: out.extend(out[s:s + ln])
        else:
            for k in range(ln): out.append(out[s + k])

    state, t = 0, byte()
    if t > 17:   # the stream opens with a literal run
        lit(t - 17); state = 4 if t - 17 >= 4 else t - 17; t = byte()
    while True:
        if t >= 64:
            dist = ((t >> 2) & 7) + (byte() << 3) + 1; copy(dist, (t >> 5) + 1); state = t & 3
        elif t >= 32:
            ln = (t & 31 or run(31)) + 2; v = byte() | byte() << 8
            copy((v >> 2) + 1, ln); state = v & 3
        elif t >= 16:
            ln = (t & 7 or run(7)) + 2; v = byte() | byte() << 8
            dist = ((t & 8) << 11) + (v >> 2)
            if dist == 0: break   # the end marker
            copy(dist + 0x4000, ln); state = v & 3
        elif state == 0:
            lit((t or run(15)) + 3); state = 4; t = byte(); continue
        else:
            dist = (t >> 2) + (byte() << 2) + (1 if state < 4 else 0x801)
            copy(dist, 2 if state < 4 else 3); state = t & 3
        if state: lit(state)
        t = byte()
    if ip != n or len(out) != size: raise Error(f'{label}: decoded {len(out)} of {size} bytes, used {ip} of {n} stream bytes')
    return bytes(out)
