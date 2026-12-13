# A Level-5 VFS3 archive (vfs3_members): its shader members, each checked against its extension.
# A reader of shader_split.py: shader_readers.py has the contract and the order

MAGICS = ((0, b'VFS3\x10\0\0\0\x01\0\0\0'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    with ss.open(path, 'rb') as f:
        for name, data in ss.vfs3_members(f, rel):
            label = f'/{rel}/{name}'; shaders = ss.glslc_shaders(data, label)
            if len(shaders) != 1 or shaders[0][1] != ss.VFS3_STAGES[ss.os.path.splitext(name)[1].lower()]: ss.red(f'{label}: VFS3 shader stage mismatch')
            found.extend(shaders)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
