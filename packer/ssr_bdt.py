# Entries of a FromSoftware dvdbnd archive (bdt_jobs, bdt_shaders: Dark Souls Remastered).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'BDF3'),)
JOB = '*'   # any archive job


def scan(ss, path, rel, head, args, found, trees):
    ss.bdt_shaders(path, rel, args[2], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
