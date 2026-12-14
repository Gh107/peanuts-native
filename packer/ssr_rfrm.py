# A Retro Studios form or pack (rfrm_shaders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'RFRM'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    from romfs import mmap   # mapped, not read: Metroid Prime 4's packs reach 3.9 GB and only their MTRL resources are looked at
    with ss.open(path, 'rb') as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as d: found += ss.rfrm_shaders(d, '/' + rel)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
