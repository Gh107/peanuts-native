# A Yacht Club Games .pak.yc (ycd_shaders: Mina the Hollower): its members, and the pairs its shader.db names; a file whose table does not read goes on.
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'YCD\0'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    if (yc_t := ss.ycd_pak_table(path)) is None: return None
    pr = ss.ycd_shaders(path, rel, found, yc_t)
    return rel, ss.uniq_keys(found), ss.var_pairs(found) | pr, trees
