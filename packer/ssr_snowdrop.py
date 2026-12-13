# Snowdrop's SDF data slices: shader objects in individual compressed records (snowdrop_shaders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'BERG'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    with ss.open(path, 'rb') as f: found += ss.snowdrop_shaders(f.read(), '/' + rel)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
