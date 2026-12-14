# A VBF archive (vbf.py): its compiled effects and loose GPU programs, read as Phyre programs (phyre_shaders).
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'SRYK'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    import vbf
    with ss.open(path, 'rb') as f:
        for entry in vbf.entries(path):
            # Compiled effects and loose GPU programs; texture and sound members carry no shader programs.
            if '.fx' in entry[0] or '/shaders/' in entry[0] or entry[0].endswith(('.vs.bin', '.ps.bin', '.fs.bin')):
                found += ss.phyre_shaders(vbf.read(f, entry), f'/{rel}/{entry[0]}')
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
