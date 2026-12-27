"""vk_android_spv.py's module and post-passes from the Rust post-pass library (crates/spv-passes, its spvn_* C ABI) through ctypes, for vk_android_build.py
finish(): the module is parsed once into the library, every pass runs there, and its words come back once per module the library stores. The functions have
vk_android_spv.py's names and results, so finish() runs the same code with either (vk_android_build.py spv_of). The library writes every module byte for byte as the
Python does (android/SHADERS.md, Native post-passes); a pass it does not have, or a shape the Python would raise on, raises Fallback, and finish() then makes that
shader again with vk_android_spv.py.

Which library (DMSH_VK_SPVN): unset, on Android the APK's libpeanuts_pack.so; elsewhere crates/spv-passes' own build (crates/target/release, or CARGO_TARGET_DIR),
which cargo makes the first time it is missing or stale; 0 = none (the Python passes); a path = that library. The library must carry RUST_SOURCE (the SHA-256 of
crates/spv-passes/src that build.rs embeds), so one built from other sources is not used; RUST_SOURCE is written here so that a change of those passes moves the
tools digest (vk_android_build.py VK_FILES). Without a library the Python runs: same output."""
import ctypes, hashlib, os, subprocess, sys
import vk_android_spv as spv

HERE = os.path.dirname(os.path.abspath(__file__))
RUST_SOURCE = '6f572494ee5693964d038021785fb806bbcd186252c3d78cd2a6495865d7d0f3'   # crates/spv-passes/src (packer/tests/test_vk_android_spvn_rust.py checks it)
CRATES = os.path.join(HERE, '..', 'crates')
RUST_SRC = os.path.join(CRATES, 'spv-passes', 'src')


class Fallback(Exception):
    """The library does not make this module (a pass it does not have, or a shape the Python would raise on): make the shader with vk_android_spv.py"""


def rust_source_sha(src=RUST_SRC):
    """The SHA-256 crates/spv-passes/build.rs embeds: every src/*.rs by file name, as name, NUL, bytes, NUL"""
    h = hashlib.sha256()
    for n in sorted(f for f in os.listdir(src) if f.endswith('.rs')):
        with open(os.path.join(src, n), 'rb') as f: h.update(n.encode() + b'\0' + f.read() + b'\0')
    return h.hexdigest()


def rust_lib_path():
    """Where `cargo build --release -p spv-passes` puts the library on this computer"""
    name = {'win32': 'spv_passes.dll', 'darwin': 'libspv_passes.dylib'}.get(sys.platform, 'libspv_passes.so')
    return os.path.join(os.environ.get('CARGO_TARGET_DIR') or os.path.join(CRATES, 'target'), 'release', name)


def _current(path):
    try:
        with open(path, 'rb') as f: return RUST_SOURCE.encode() in f.read()
    except OSError: return False


def _find():
    """→ (paths, why): the libraries to try in order, none for the Python passes"""
    want = os.environ.get('DMSH_VK_SPVN')
    if want == '0': return [], 'DMSH_VK_SPVN=0'
    if want: return [want], ''
    if sys.platform == 'android': return ['libpeanuts_pack.so'], ''
    if not os.path.isdir(RUST_SRC): return [], 'no crates/spv-passes'
    path = rust_lib_path()
    if not _current(path):
        try: subprocess.run(['cargo', 'build', '--release', '-q', '-p', 'spv-passes', '--manifest-path', os.path.join(CRATES, 'Cargo.toml')], check=True, capture_output=True)
        except (OSError, subprocess.CalledProcessError) as e: return [], f'no cargo build of crates/spv-passes ({type(e).__name__})'
    return [path], ''


LIB, WHY = None, ''


def _open(path):
    """→ (the library, '') or (None, why it is not used)"""
    try: L = ctypes.CDLL(path)
    except OSError as e: return None, f'{path}: {e}'
    try: L.spvn_source.restype = ctypes.c_char_p; src = (L.spvn_source() or b'').decode('ascii', 'replace')
    except AttributeError: return None, f'{path} has no spvn ABI'
    if src != RUST_SOURCE: return None, f'{path} was built from other sources than crates/spv-passes'
    return L, ''


def _load():
    global LIB, WHY
    paths, WHY = _find()
    L, why = None, []
    for path in paths:
        L, w = _open(path)
        if L: break
        why.append(w)
    if sys.platform == 'android':   # which passes a phone's build ran, for its log (and why the APK's library was not used)
        print(f"post-pass library: {path if L else 'none (the Python passes)'}{' after ' + '; '.join(why) if why else ''}{'' if L or why or not WHY else ': ' + WHY}", file=sys.stderr, flush=True)
    if L is None:
        if why: WHY = '; '.join(why)
        return
    _bind(L)
    LIB = L


def _bind(L):
    L.spvn_new.argtypes, L.spvn_new.restype = [ctypes.c_char_p, ctypes.c_size_t], ctypes.c_void_p
    L.spvn_free.argtypes, L.spvn_free.restype = [ctypes.c_void_p], None
    L.spvn_copy.argtypes, L.spvn_copy.restype = [ctypes.c_void_p], ctypes.c_void_p
    L.spvn_data.argtypes, L.spvn_data.restype = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_size_t)], ctypes.c_void_p
    L.spvn_res.argtypes, L.spvn_res.restype = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_size_t)], ctypes.POINTER(ctypes.c_int64)
    L.spvn_call.argtypes, L.spvn_call.restype = [ctypes.c_void_p, ctypes.c_int, ctypes.POINTER(ctypes.c_int64), ctypes.c_size_t], ctypes.c_int64
    L.spvn_why.argtypes, L.spvn_why.restype = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_int)], ctypes.c_char_p


_load()
available = LIB is not None

(P_STRIP_UNUSED_CAPS, P_FORMATLESS_STORAGE_CAPS, P_EXTENDED_FORMAT_CAPS, P_WORKGROUP_PLAIN_ARRAYS, P_PRECISE_MINMAX, P_TXQ_EXTRA_COMPONENTS, P_HMMA_USED,
 P_PROMOTE_LOCALS, P_LOOP_POOL_SEARCH, P_BUFFER_TEXTURES_SPLIT, P_NONUNIFORM_ARRAYS, P_RESOURCES, P_SET_BINDING, P_IMAGE_ATOMIC, P_IMAGE_WRITES, P_CACHE_RAW_LOADS,
 P_INIT_OUTPUTS, P_IO, P_PER_PRIMITIVE_INPUTS, P_GL_DEPTH, P_HAS_SPEC_ID, P_ALPHA_TEST, P_INT_OUTPUTS, P_CONST_WRITTEN_OUTPUTS, P_RETYPE_OUTPUTS, P_SHUFFLE_PRECHECK,
 P_INTEGER_ONLY_INPUTS, P_PRIVATE_VIEWPORT_MASK, P_CAPS, P_EXTS, P_INT_TYPE, P_SCALAR_OF, P_BLOCK_ROWS, P_FUNCTIONS_NAMED, P_SUBGROUP_USED, P_TESS_MODES_SET,
 P_INS_WORDS, P_NINS, P_IO_LOCATIONS) = range(1, 40)
NONE = 0xFFFFFFFF


class Module:
    """A module held by the library (vk_android_spv.Module's interface as finish() uses it)"""
    __slots__ = ('h', 'why')

    def __init__(self, data):
        self.h = LIB.spvn_new(data, len(data)); self.why = ''
        if not self.h: raise Fallback('the library did not read the module')

    def __del__(self):
        if getattr(self, 'h', None): LIB.spvn_free(self.h); self.h = None

    def _reload(self, data):   # the module becomes data (a pass of vk_android_spv.py ran on a fresh copy)
        h = LIB.spvn_new(data, len(data))
        if not h: raise Fallback('the library did not read the module')
        LIB.spvn_free(self.h); self.h = h

    def call(self, p, *args):
        a = (ctypes.c_int64 * max(1, len(args)))(*args)
        r = LIB.spvn_call(self.h, p, a, len(args))
        if r < 0:
            line = ctypes.c_int(); fn = LIB.spvn_why(self.h, ctypes.byref(line)).decode()
            raise Fallback(f'{fn}:{line.value}')
        return r

    def res(self):
        n = ctypes.c_size_t(); p = LIB.spvn_res(self.h, ctypes.byref(n))
        return p[:n.value] if n.value else []

    def data(self):
        n = ctypes.c_size_t(); p = LIB.spvn_data(self.h, ctypes.byref(n))
        if not p: raise Fallback('data')
        return ctypes.string_at(p, n.value)

    def copy(self): return Module(self.data())

    @property
    def caps(self): self.call(P_CAPS); return self.res()

    @property
    def exts(self):
        self.call(P_EXTS); r = self.res(); out, i = [], 0
        while i < len(r): n = r[i]; out.append(spv.string_at(r[i + 1:i + 1 + n], 1)[0]); i += 1 + n
        return out

    def io(self, sc):
        n = self.call(P_IO, sc); r = self.res()
        return {r[3 * i]: (r[3 * i + 1], r[3 * i + 2]) for i in range(n)}

    def int_type(self, t):
        if t is None or not 0 <= t < NONE: return None
        return tuple(self.res()) if self.call(P_INT_TYPE, t) else None

    def scalar_of(self, t): return self.call(P_SCALAR_OF, t)

    def resources(self):
        n = self.call(P_RESOURCES); r = self.res(); out, i = [], 0
        for _ in range(n):
            vid, st, b, count, desc, has_dim, dim, depth, arr, ms, has_t, iw, isg, nw = r[i:i + 14]; i += 14
            name = spv.string_at(r[i:i + nw], 2)[0] if nw >= 0 else ''
            if nw > 0: i += nw
            e = {'id': vid, 'name': name, 'set': st, 'binding': b, 'count': count, 'dim': None}
            if has_dim: e['dim'] = {'dim': dim, 'depth': depth == 1, 'array': bool(arr), 'ms': bool(ms), 'type': (iw, isg) if has_t else None}
            e['desc'] = desc
            out.append(e)
        return out

    def set_binding(self, vid, s, b): self.call(P_SET_BINDING, vid, s, b)

    def tess_modes_set(self, modes): return tess_modes_set(self, modes)   # (vk_android_build.py tess_modes_set)
    def image_atomic(self, vid): return image_atomic(self, vid)   # (vk_android_build.py m_atomic)
    def image_writes(self, vid): return image_writes(self, vid)   # (m_writes)


def _caps_names(m): return sorted(spv.CAPS.get(c, str(c)) for c in m.res())


# ---- vk_android_spv.py's functions, as finish() calls them
def strip_unused_caps(m): m.call(P_STRIP_UNUSED_CAPS); return _caps_names(m)
def formatless_storage_caps(m): m.call(P_FORMATLESS_STORAGE_CAPS); return sorted(spv.CAPS[c] for c in m.res())
def extended_format_caps(m): m.call(P_EXTENDED_FORMAT_CAPS); return [spv.CAPS[c] for c in m.res()]
def workgroup_plain_arrays(m): return m.call(P_WORKGROUP_PLAIN_ARRAYS)
def precise_minmax(m): return m.call(P_PRECISE_MINMAX)
def txq_extra_components(m): return m.call(P_TXQ_EXTRA_COMPONENTS)
def promote_locals(m): m.call(P_PROMOTE_LOCALS)
def loop_pool_search(m): return m.call(P_LOOP_POOL_SEARCH)
def buffer_textures_split(m): return m.call(P_BUFFER_TEXTURES_SPLIT)
def nonuniform_arrays(m): return m.call(P_NONUNIFORM_ARRAYS)
def rawload_mode():
    v = os.environ.get('DM_VK_RAWLOAD')
    if v is None or v == '': return 1
    try: m = int(v, 0)
    except ValueError: return 1
    return 0 if m == 0 else 1
def cache_raw_loads(m, tables):
    mode = rawload_mode()
    if mode == 0 or not tables: return 0
    return m.call(P_CACHE_RAW_LOADS, len(tables), mode, *sorted(tables))
def init_outputs(m, extra_locations=()): m.call(P_INIT_OUTPUTS, *sorted(set(extra_locations))); return m.res()
def gl_depth(m, spec_id): return bool(m.call(P_GL_DEPTH, spec_id))
def alpha_test(m, spec_id): return bool(m.call(P_ALPHA_TEST, spec_id))
def int_outputs(m): m.call(P_INT_OUTPUTS); return set(m.res())
def const_written_outputs(m): m.call(P_CONST_WRITTEN_OUTPUTS); return set(m.res())
def retype_outputs(m, locs): m.call(P_RETYPE_OUTPUTS, *sorted(locs)); return m.res()
def integer_only_inputs(m): m.call(P_INTEGER_ONLY_INPUTS); return {str(loc): 'uint' for loc in m.res()}
def private_viewport_mask(m): return bool(m.call(P_PRIVATE_VIEWPORT_MASK))
def subgroup_used(m): return bool(m.call(P_SUBGROUP_USED))
def has_spec_id(m, spec_id): return bool(m.call(P_HAS_SPEC_ID, spec_id))
def image_atomic(m, vid): return bool(m.call(P_IMAGE_ATOMIC, vid))
def image_writes(m, vid): return bool(m.call(P_IMAGE_WRITES, vid))


def hmma_lds(m, keep=None):
    m.call(P_HMMA_USED)   # (raises Fallback when the module has the helper: the lowering is the Python's)
    return 0


def per_primitive_inputs(m, locs): m.call(P_PER_PRIMITIVE_INPUTS, *sorted(locs)); return []


def block_rows(m, vid):
    dyn = m.call(P_BLOCK_ROWS, vid)
    return m.res(), bool(dyn)


def functions_named(m):
    n = m.call(P_FUNCTIONS_NAMED); r = m.res(); out, i = {}, 0
    for _ in range(n):
        f, nw = r[i], r[i + 1]; i += 2
        out[spv.string_at(r[i:i + nw], 2)[0] if nw >= 0 else ''] = f
        if nw > 0: i += nw
    return out


def tess_modes_set(m, modes): return m.call(P_TESS_MODES_SET, *[-1 if v is None else v for v in modes])


def shuffle_lds(m, shared_max):
    """On a fresh copy (finish's), as vk_android_spv.py does it: the library checks whether it applies, the Python rewrites"""
    if not m.call(P_SHUFFLE_PRECHECK): return 0
    py = spv.Module(m.data()); n = spv.shuffle_lds(py, shared_max)
    if n: m._reload(py.data())
    return n


def io_locations(m, sc):
    n = m.call(P_IO_LOCATIONS, sc); r = m.res()
    return {r[1 + 2 * i]: r[2 + 2 * i] for i in range(n)}


def geometry_viewport_cap(m):
    data = m.data()
    lib = LIB
    if lib is not None:
        h = lib.spvn_new(data, len(data))
        if h:
            try:
                added = lib.spvn_call(h, 40, None, 0)
                if added == 0: return []
                if added == 1:
                    size = ctypes.c_size_t()
                    p = lib.spvn_data(h, ctypes.byref(size))
                    if p:
                        m._reload(ctypes.string_at(p, size.value))
                        return ['MultiViewport']
            finally:
                lib.spvn_free(h)
    # A library without pass 40 reports an unknown pass.
    py = spv.Module(data)
    added = spv.geometry_viewport_cap(py)
    if added: m._reload(py.data())
    return added


def split_input_arrays(m):
    """By vk_android_spv.py on a fresh copy, as dual_source, for a module with an Input array (the library counts them: list_io_locations)"""
    m.call(P_IO_LOCATIONS, spv.SC_INPUT)
    if not m.res()[0]: return []
    py = spv.Module(m.data()); done = spv.split_input_arrays(py)
    if done: m._reload(py.data())
    return done

def dual_source(m):
    """On a fresh copy (ps_variants'), by vk_android_spv.py"""
    py = spv.Module(m.data()); done = spv.dual_source(py)
    if done: m._reload(py.data())
    return done
