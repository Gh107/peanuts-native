# A Criterion Bundle 2 (Need for Speed: Hot Pursuit Remastered's SHADERS.BNDL): GLSLC outputs in its zlib resources (bnd2_shaders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'bnd2'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    found += ss.bnd2_shaders(ss.open(path, 'rb').read(), '/' + rel)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
