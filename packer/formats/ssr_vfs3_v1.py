# A Level-5 VFS3 archive of version 1 (Ni no Kuni: Wrath of the White Witch Remastered, data.vfs): not the layout ssr_vfs3 reads (version 0x10, Ni no Kuni II).
# Header: +0x04 version (1), +0x08 directory count, +0x10 the directories, 20 bytes each: id, parent, first child, first file, file end. Then the files, 24 bytes
# each: name ID, id, codec, directory, offset, stored size. Then a u32, where the list of names starts (after the members), and the members from there. A name ID
# is the low 30 bits of h = h * 33 + byte, from 5381 over '/' and the path in lower case, with 1 in the two bits above (2 in the game's two files whose own ID
# is taken). Codec 3: the raw size (u32), then one zstd v0.4 frame (zstd04.py).
# The game loads its shaders from data/shader/mgfx_pack<n>.<version>.pac (main names them), 'PACK' files of whole GLSLC outputs. The version is part of the
# name, so the folder is found by one known name and every file in it is read.
# A reader of shader_split.py: shader_readers.py has the contract and the order
import struct

import zstd04

MAGICS = ((0, b'VFS3\x01\0\0\0'),)
JOB = None
KNOWN = ('data/shader/mgfx_pack2.0.38g.pac', 'data/shader/mgfx_pack1.0.37m.pac', 'data/shader/mgfx_pack2.pac', 'data/shader/mgfx_pack1.pac')
RAW_MAX = 256 << 20     # one member, unpacked
TOTAL_MAX = 512 << 20   # all members together, stored and unpacked: many rows may name one member (the game reads two, 77 MB unpacked)
FILES_MAX = 1 << 20     # the game has 60,160
ROWS = 4096             # of the file table, read at a time: the table is never held whole


def name_id(path):
    h = 5381
    for c in ('/' + path.lower()).encode(): h = h * 33 + c & 0x3FFFFFFF
    return h | 0x40000000


def members(ss, f, rel, known=KNOWN):
    """(file id, data) of each file in the folders that hold a known name"""
    size = f.seek(0, 2); f.seek(0)
    def take(n, what):
        b = f.read(n)
        if len(b) != n: ss.red(f'{rel}: truncated VFS3 {what}')
        return b
    nd, = struct.unpack_from('<I', take(16, 'header'), 8)
    if not 0 < nd <= 1 << 20: ss.red(f'{rel}: VFS3 version 1 with {nd} directories')
    f.seek(12 + 20 * nd); nf, = struct.unpack('<I', take(4, 'directories'))   # the last directory's file end
    if not 0 < nf <= FILES_MAX: ss.red(f'{rel}: VFS3 version 1 with {nf} files')
    table = f.tell(); base = table + 24 * nf + 4
    def rows():
        for k in range(0, nf, ROWS):
            f.seek(table + 24 * k)
            yield from struct.iter_unpack('<6I', take(24 * min(ROWS, nf - k), 'file table'))
    ids = {name_id(p) for p in known}; folders = set()
    for r in rows():
        if r[0] in ids: folders.add(r[3])
        if len(folders) > len(ids): ss.red(f'{rel}: a VFS3 file name in several directories')
    if not folders: return
    left = TOTAL_MAX
    for _, fid, codec, parent, off, stored in rows():
        if parent not in folders or not stored: continue
        if codec != 3 or stored < 12 or base + off + stored > size: ss.red(f'{rel}: invalid VFS3 member {fid}')
        f.seek(base + off); n, = struct.unpack('<I', take(4, f'member {fid}'))
        if n > RAW_MAX: ss.red(f'{rel}: oversized VFS3 member {fid}')
        left -= stored + n
        if left < 0: ss.red(f'{rel}: VFS3 members of over {TOTAL_MAX >> 20} MiB together, at member {fid}')
        try: data = zstd04.decompress(take(stored - 4, f'member {fid}'), n)
        except zstd04.Error as e: ss.red(f'{rel}: VFS3 member {fid}: {e}')
        if len(data) != n: ss.red(f'{rel}: VFS3 member {fid} gives {len(data)} of {n} bytes')
        yield fid, data


def scan(ss, path, rel, head, args, found, trees):
    mine = False
    with ss.open(path, 'rb') as f:
        for fid, data in members(ss, f, rel):
            mine = True
            shaders = ss.glslc_shaders(data, f'/{rel}/{fid}', need=False)
            if len(shaders) != (n := data.count(b'\x91\x68\x86\x19')): print(f'[RED] /{rel}/{fid}: {len(shaders)} shaders read of {n} GLSLC outputs', flush=True)
            found.extend(shaders)
    if not mine: return None   # no known shader folder (another game's archive, other pack names): given back, and the file is scanned whole
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
