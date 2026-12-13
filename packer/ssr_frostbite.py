# CompiledBytecode resources of a Frostbite cas file (frostbite_jobs, frostbite_shaders: EA SPORTS FC 27).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ()
JOB = 'Frostbite cas'


def scan(ss, path, rel, head, args, found, trees):
    ss.frostbite_shaders(path, rel, args[2][1], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
