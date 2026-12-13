# A range of LINKDATA entries (linkdata_jobs, linkdata_shaders: Fire Emblem: Three Houses' DATA0.bin / DATA1.bin). The catch-all of archive jobs: every job no reader before it took.
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ()
JOB = '*'   # any archive job


def scan(ss, path, rel, head, args, found, trees):
    ss.linkdata_shaders(path, rel, args[2], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
