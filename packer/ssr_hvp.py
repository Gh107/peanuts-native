# A Blobfish .hvp archive (hvp_shaders: Brotato): its members, the .zfx packages' variants as #ZFX#var labels; a file whose table does not read goes on.
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'\0\0\6\0\0\0\0\0'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    if (hv_t := ss.hvp_table(path)) is None: return None
    ss.hvp_shaders(rel, found, hv_t)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
