# Files of Camelot's CRA archive (cra_jobs, cra_shaders: Mario Tennis Fever).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'CRA.'),)
JOB = '*'   # any archive job


def scan(ss, path, rel, head, args, found, trees):
    ss.cra_shaders(path, rel, args[2], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
