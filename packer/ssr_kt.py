# Fire Emblem: Three Houses' loose shader packages (SPKG) and its chunked zlib files named .gz (kt_shaders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'SPKG'),)
JOB = None


def takes(ss, path, rel, head, args):
    return head[:4] == b'SPKG' or head[:4] == b'\0\0\1\0' and path.endswith('.gz')


def scan(ss, path, rel, head, args, found, trees):
    ss.kt_shaders(ss.open(path, 'rb').read(), '/' + rel, found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
