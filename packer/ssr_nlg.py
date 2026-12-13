# A Next Level Games shader index (nlg_shaders), whatever the file's name; its .data / .patch / .debug / .nxpc files are read through it (scan_file_in skips them).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, bytes.fromhex('5824f3a9')),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    ss.nlg_shaders(path, '/' + rel, found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
