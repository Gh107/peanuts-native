# Entries of a CRI CPK (cpk_jobs, cpk_shaders: Bayonetta 2, NieR:Automata, Persona 5 Royal).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'CPK '),)
JOB = '*'   # any archive job


def scan(ss, path, rel, head, args, found, trees):
    ss.cpk_shaders(path, rel, args[2], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
