# An MT Framework archive (mtarc_members): its shader package (mtarc_shaders: The Great Ace Attorney Chronicles).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'ARC\0'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    ss.mtarc_shaders(ss.open(path, 'rb').read(), '/' + rel, found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
