# A Heaps PAK archive (Dead Cells): only its shader cache is read, not its 2 GB of other files (heaps_pak_files, heaps_shaders); a file that only starts with PAK goes on.
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'PAK'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    with ss.open(path, 'rb') as f:
        members = ss.heaps_pak_files(f)
        if members is not None:
            for nm, off, n in members:
                if nm.endswith('/' + ss.HEAPS_CACHE):
                    f.seek(off); found += ss.heaps_shaders(f.read(n), f'/{rel}{nm}')
            return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
    return None
