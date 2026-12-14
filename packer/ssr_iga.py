# An Alchemy igArchive (Crash Team Racing Nitro-Fueled's .pak files): GLSLC outputs in its LZMA files (iga_shaders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'IGA\x1a'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    ss.iga_shaders(path, rel, found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
