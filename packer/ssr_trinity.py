# A range of Game Freak's Trinity packs (trpfs_jobs, trinity_shaders); the files the decoder refused come back as the result's extra.
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'ONEPACK\0'),)
JOB = '*'   # any archive job


def scan(ss, path, rel, head, args, found, trees):
    try: lost = ss.trinity_shaders(path, rel, args[2], found)
    except ss.FbOutside as e: ss.damaged('/' + rel, e)   # PEANUTS: a pack table that points outside the file (GitHub issue #561)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), lost or trees   # PEANUTS: lost: the files the decoder refused (GitHub issue #462)
