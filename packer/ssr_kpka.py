# Entries of an RE Engine PAK (kpka_jobs, kpka_shaders: Monster Hunter Rise).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'KPKA'),)
JOB = '*'   # any archive job


def scan(ss, path, rel, head, args, found, trees):
    ss.kpka_shaders(path, rel, args[2], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
