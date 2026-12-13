# A byte range of a Diablo III package (d3cpk_jobs, d3cpk_shaders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ()
JOB = b'D3CPK'


def scan(ss, path, rel, head, args, found, trees):
    ss.d3cpk_shaders(path, rel, args[2][1], args[2][2], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
