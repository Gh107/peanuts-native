# Monolith's ARH1 / ARH2 archives (arh_jobs): one archive job's entries.
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ()
JOB = b'ARH'


def scan(ss, path, rel, head, args, found, trees):
    ss.arh_shaders(path, rel, args[2][1], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
