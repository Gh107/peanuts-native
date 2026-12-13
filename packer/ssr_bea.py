# A Bezel Engine archive (bea_members): each entry scanned as a file of its own (the shaders are BNSH in its .bfsha entries).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'SCNE'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    for nm, m in ss.bea_members(ss.open(path, 'rb').read(), '/' + rel): ss.scan_blob(m, f'/{rel}/{nm}', found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
