# Members of a zip archive (zip_jobs, zip_shaders: Portal's game.zip; Star Fox's VZIP data.zip).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'PK\x03\x04'), (0, b'VZIP'))
JOB = b'PK\x03\x04'


def scan(ss, path, rel, head, args, found, trees):
    ss.zip_shaders(path, rel, args[2][1], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
