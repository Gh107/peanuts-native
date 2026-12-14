# Koei Tecmo's KTGL RDB data: GLSLC outputs in IDRK entries (Hyrule Warriors: Age of Calamity), and the PDRK .fdata files (idrk_shaders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'IDRK0000'), (0, b'PDRK0000'))
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    ss.idrk_shaders(path, '/' + rel, found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
