# Entries of a PlatinumGames PKZ (pkz_jobs, pkz_shaders: Bayonetta 3).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'pkzl'),)
JOB = '*'   # any archive job


def scan(ss, path, rel, head, args, found, trees):
    ss.pkz_shaders(path, rel, args[2], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
