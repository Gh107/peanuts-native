# A byte range of a phx PDAT archive (pdat_jobs, pdat_shaders: Kirby Air Riders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'PDAT'),)
JOB = '*'   # any archive job


def scan(ss, path, rel, head, args, found, trees):
    ss.pdat_shaders(path, rel, args[2][1], args[2][2], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
