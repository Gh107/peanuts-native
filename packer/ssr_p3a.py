# A PH3ARCV archive: only its indexed NVN shader members (p3a_shaders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'PH3ARCV\0'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    ss.p3a_shaders(path, rel, found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
