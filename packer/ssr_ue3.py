# An Unreal Engine 3 global shader cache (BMSG) or package (ue3_body, ue3_shaders: Batman: Arkham Knight).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'BMSG'), (0, bytes.fromhex('c1832a9e')))
JOB = None


def takes(ss, path, rel, head, args):
    return head[:4] == b'BMSG' or ss.ue3_package(head)   # a package: the tag and a positive file version (UE3)


def scan(ss, path, rel, head, args, found, trees):
    with ss.open(path, 'rb') as f: d = f.read()
    found += ss.ue3_shaders(ss.ue3_body(d, '/' + rel) if d[:4] == ss.UE3_TAG else d, '/' + rel)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
