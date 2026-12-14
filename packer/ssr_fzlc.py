# REDengine 3's static shader cache (fzlc_shaders: The Witcher 3).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'FZLC'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    found += ss.fzlc_shaders(path, '/' + rel)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
