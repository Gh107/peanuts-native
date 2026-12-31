# A 'kit!' archive (PhyreEngine, Unravel Two): an index Data.kit and its parts Data.kit.0, .1, ... beside it. The Phyre effects in it hold NVN programs.
# A reader of shader_split.py: shader_readers.py has the contract and the order
#
# Index (LE): 'kit!', ..., +0x10 u64 length of the hash table that follows the header, +0x18 u32 file count, +0x1c u32 part count; the file records are its last bytes, before the closing
# '!tik'. A record is 0x38 bytes: {u32 name hash, u32 flags, u16 part, u32 offset, u16, u64 stored length, u64 length, SHA-1, u32}. Flag 8: the file is a chain of
# {u32 length, LZ4 block}, each of 64 KB decoded but the last, and each decoded with the 64 KB before it. Without the flag it is stored as it is.
import re, struct

KIT = b'kit!'
MAGICS = ((0, KIT),)
JOB = None
LZ4, BLOCK = 8, 0x10000
RECORD = struct.Struct('<IIHI2xQQ20sI')
EFFECT = b'PVertexShaderProgramBindingNVN'   # a Phyre file with NVN programs names this class in its header; models and textures do not
PART = re.compile(r'(.*)\.[0-9]+')


def takes(ss, path, rel, head, args):
    """The index, and its parts: they have no magic of their own, and are read through the index"""
    if head[:4] == KIT: return True
    m = PART.fullmatch(path)
    if not m or not ss.os.path.exists(m.group(1)): return False
    with ss.open(m.group(1), 'rb') as f: return f.read(4) == KIT


def records(index):
    """[(part, offset, name hash, flags, stored length, length)] of an index, in file order"""
    if len(index) < 0x24 or index[:4] != KIT or index[-4:] != b'!tik': raise ValueError('not a kit! index')
    count, parts = struct.unpack_from('<II', index, 0x18)
    start = len(index) - 4 - count * RECORD.size
    if start < 0x20: raise ValueError('invalid kit! index')
    out = []
    for name, flags, part, offset, stored, size, _, _ in RECORD.iter_unpack(index[start:-4]):
        if part >= parts: raise ValueError(f'kit! file {name:08x} is in part {part} of {parts}')
        if not flags & LZ4 and stored != size: raise ValueError(f'kit! file {name:08x} is stored in {stored} of {size} bytes')
        out.append((part, offset, name, flags, stored, size))
    return sorted(out)


def blocks(f, offset, flags, stored, size):
    """The decoded blocks of one file"""
    import lz4.block
    f.seek(offset)
    if not flags & LZ4:
        data = f.read(size)
        if len(data) != size: raise ValueError('truncated kit! file')
        yield data
        return
    end, left, before = offset + stored, size, b''
    while left:
        head = f.read(4)
        n = struct.unpack('<I', head)[0] if len(head) == 4 else 0
        if not n or f.tell() + n > end: raise ValueError('invalid kit! block')
        data = f.read(n)
        if len(data) != n: raise ValueError('truncated kit! file')
        data = lz4.block.decompress(data, uncompressed_size=min(BLOCK, left), dict=before)
        if len(data) != min(BLOCK, left): raise ValueError('short kit! block')
        left -= len(data); before = data
        yield data


def scan(ss, path, rel, head, args, found, trees):
    if head[:4] == KIT:
        with ss.open(path, 'rb') as f: files = records(f.read())
        at, f = None, None
        try:
            for part, offset, name, flags, stored, size in files:
                if part != at:
                    if f is not None: f.close()
                    at, f = part, ss.open(f'{path}.{part}', 'rb')
                data = blocks(f, offset, flags, stored, size)
                first = next(data, b'')
                if first[:4] != b'RYHP' or EFFECT not in first: continue
                d, label = first + b''.join(data), f'/{rel}#KIT@{name:08x}'
                found += ss.phyre_shaders(d, label)
                found += ss.phyre_compute(d, label)
        finally:
            if f is not None: f.close()
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
