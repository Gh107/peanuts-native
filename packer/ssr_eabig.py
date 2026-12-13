# An EA BIG4 archive (ea_big_shaders): its table and the members that can hold shaders, not the whole file; a file that only starts with BIG4 goes on, and so does one that
# cannot be read, with what it gave before the error.
# A reader of shader_split.py: shader_readers.py has the contract and the order
import struct, zlib

MAGICS = ((0, b'BIG4'),)
JOB = None


def scan(ss, path, rel, head, args, found, trees):
    if (ea_t := ss.ea_big4_table(path)) is None: return None
    import eabig
    try: ss.ea_big_shaders(path, rel, found, ea_t)
    except (eabig.Error, ImportError, zlib.error, struct.error) as e:   # one unreadable archive (or no zstd module) must not stop the split of the other files
        print(f'[RED] /{rel}: the EA BIG4 archive cannot be read ({e}); the rest of its shaders are left out', flush=True)   # what it gave before the error stays
        return None
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
