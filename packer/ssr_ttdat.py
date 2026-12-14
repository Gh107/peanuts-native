# Files of a TT Games DAT archive (ttdat_jobs, ttdat_shaders: LEGO CITY UNDERCOVER).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ()
JOB = 'TT Games DAT'


def scan(ss, path, rel, head, args, found, trees):
    ss.ttdat_shaders(path, rel, args[2][1], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
