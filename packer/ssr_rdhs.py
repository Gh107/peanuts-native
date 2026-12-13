# REDengine 3's shader caches (rdhs_shaders: The Witcher 3): the 'RDHS' footer 8 bytes before the end; a file whose first record flag is 1, or named shadernx.cache,
# is checked for it (the footer is required even under the engine's file name, which also lets a damaged first flag be told apart), and goes on without it.
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((-8, b'RDHS'),)
JOB = None


def takes(ss, path, rel, head, args):
    return head[8:9] == b'\x01' or ss.os.path.basename(rel) == 'shadernx.cache'


def scan(ss, path, rel, head, args, found, trees):
    with ss.open(path, 'rb') as f:
        size = f.seek(0, 2)
        if size >= 16: f.seek(size - 8)
        tail = f.read(4) if size >= 16 else b''
    if tail != ss.RDHS: return None
    found += ss.rdhs_shaders(path, '/' + rel)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
