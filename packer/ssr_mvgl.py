# 'shad' entries of a 64-bit MVGL archive (mvgl_jobs, mvgl_shaders: Digimon Story Time Stranger).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'MDB1'),)
JOB = b'MDB1'


def scan(ss, path, rel, head, args, found, trees):
    ss.mvgl_shaders(path, rel, args[2][1], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
