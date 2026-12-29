"""Thin bindings to nx-romfs. All format handling and integrity checks live in Rust."""
import ctypes as c
import functools
import io
import os
import sys
import tempfile
import weakref
from pathlib import Path


@functools.lru_cache(maxsize=1)
def library():
    name = 'nx_romfs.dll' if os.name == 'nt' else 'libnx_romfs.dylib' if sys.platform == 'darwin' else 'libnx_romfs.so'
    path = os.getenv('DM_NXIMPORT_LIB')
    if not path and not (hasattr(sys, 'getandroidapilevel') or sys.platform == 'android'):
        target = Path(__file__).resolve().parents[1] / 'crates' / 'target'
        path = next((p for p in (target / 'release' / name, target / 'debug' / name) if p.is_file()), None)
        if not path:
            raise OSError('Build the NX reader with cargo build --manifest-path crates/Cargo.toml -p nx-romfs --release')
    lib = c.CDLL(str(path or name))
    lib.pn_nx_open.argtypes = (c.c_char_p, c.POINTER(c.c_uint64), c.c_char_p, c.c_size_t)
    lib.pn_nx_open.restype = c.c_void_p
    lib.pn_nx_close.argtypes = (c.c_void_p,)
    lib.pn_nx_close.restype = None
    lib.pn_nx_read.argtypes = (c.c_void_p, c.c_uint64, c.c_void_p, c.c_size_t)
    lib.pn_nx_read.restype = c.c_int
    return lib


class View:
    def __init__(self, path, fd):
        lib = library()
        size, why = c.c_uint64(), c.create_string_buffer(512)
        source = f'/proc/self/fd/{fd}' if os.path.isdir('/proc/self/fd') else path
        self.handle = lib.pn_nx_open(source.encode(), c.byref(size), why, len(why))
        if not self.handle:
            raise OSError(why.value.decode(errors='replace'))
        weakref.finalize(self, lib.pn_nx_close, self.handle)
        self.size = size.value
        self._read = lib.pn_nx_read

    def read(self, n, off):
        if n < 0 or off < 0 or n > self.size - off:
            raise OSError('NX read outside the package')
        data = c.create_string_buffer(n)
        if self._read(self.handle, off, data, n) != 1:
            raise OSError('NX read or block integrity check failed')
        return data.raw


class Stream(io.RawIOBase):
    copies_on_fileno = True

    def __init__(self, view, start, length):
        self.view, self.start, self.length = view, start, length
        self.pos, self.tmp = 0, None

    def readable(self): return True
    def seekable(self): return True
    def tell(self): return self.pos

    def seek(self, offset, whence=0):
        self._checkClosed()
        pos = offset + (self.pos if whence == 1 else self.length if whence == 2 else 0)
        if whence not in (0, 1, 2) or pos < 0: raise ValueError('invalid seek')
        self.pos = pos
        return pos

    def readinto(self, buf):
        self._checkClosed()
        n = min(len(buf), max(0, self.length - self.pos))
        if n:
            buf[:n] = self.view.read(n, self.start + self.pos)
            self.pos += n
        return n

    def fileno(self):
        self._checkClosed()
        # Only for consumers requiring a real mmap. Range readers use readinto.
        if self.tmp is None:
            tmp = tempfile.TemporaryFile()
            try:
                for i in range(0, self.length, 1 << 20):
                    tmp.write(self.view.read(min(1 << 20, self.length - i), self.start + i))
                tmp.flush()
            except BaseException:
                tmp.close()
                raise
            self.tmp = tmp
        return self.tmp.fileno()

    def close(self):
        if self.tmp is not None: self.tmp.close()
        self.view = None
        super().close()
