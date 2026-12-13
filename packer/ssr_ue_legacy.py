# Files of a legacy Unreal pak (ue_legacy_jobs, ue_legacy_shaders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ()
JOB = 'UE legacy pak'


def scan(ss, path, rel, head, args, found, trees):
    lost = ss.ue_legacy_shaders(path, rel, args[2][1], found, *args[2][2:])
    return rel, ss.uniq_keys(found), ss.var_pairs(found), lost or trees
