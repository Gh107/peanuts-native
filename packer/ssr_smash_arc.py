# Files of Super Smash Bros. Ultimate's data.arc (smash_arc_jobs, smash_arc_shaders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, bytes.fromhex('1032547698efcdab')),)
JOB = '*'   # any archive job


def scan(ss, path, rel, head, args, found, trees):
    ss.smash_arc_shaders(path, rel, args[2], found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
