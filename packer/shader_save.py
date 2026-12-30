"""Bounded Android library writes and per-thread Zstandard frames."""
import ctypes
import json
import mmap
import os
import struct
import sys
import threading
import time

_local = threading.local()


def compress(zstd, data, level):
    # A complete independent frame per module, with the same input size
    # and level as zstd.compress. Do not share a context across workers.
    cls = getattr(zstd, 'ZstdCompressor', None)
    if not hasattr(cls, 'set_pledged_input_size'):
        return zstd.compress(data, level=level)
    if getattr(_local, 'config', None) != (cls, level):
        _local.ctx = cls(level=level)
        _local.config = (cls, level)
    ctx = _local.ctx
    try:
        ctx.set_pledged_input_size(len(data))
        return ctx.compress(data, ctx.FLUSH_FRAME)
    except BaseException:
        _local.config = None
        raise


def native():
    if sys.platform != 'android':
        return None
    try:
        return Writer('libpeanuts_pack.so')
    except (AttributeError, OSError) as e:
        print(f'shader save: native writer unavailable ({e}), using Python', flush=True)
        return None


class Writer:
    """One binary span record per module, in batches, no borrowed handles."""
    span = struct.Struct('<QQII')

    def __init__(self, path):
        lib = ctypes.CDLL(path)
        self.index = lib.peanuts_vk_index
        self.index.argtypes = [ctypes.c_char_p, ctypes.c_size_t]
        self.index.restype = ctypes.c_bool
        self.append = lib.peanuts_vk_append
        self.append.argtypes = [ctypes.c_char_p, ctypes.c_size_t, ctypes.c_uint64, ctypes.c_void_p, ctypes.c_size_t]
        self.append.restype = ctypes.c_uint64
        self.validate = lib.peanuts_vk_validate
        self.validate.argtypes = [ctypes.c_void_p, ctypes.c_size_t]
        self.validate.restype = ctypes.c_bool

    def write(self, tmp, header, pieces, stored_type, expected, stage):
        name = os.fsencode(tmp)
        try:
            with open(tmp, 'wb') as f:
                f.write(header)
            start = end = len(header)
            plan = bytearray()

            def flush():
                nonlocal start
                if not plan:
                    return
                buf = (ctypes.c_ubyte * len(plan)).from_buffer(plan)
                if self.append(name, len(name), start, buf, len(plan)) != end:
                    raise OSError('[RED] native shader save failed, check result shards and free space')
                del buf
                plan.clear()
                start = end
                stage(f'saving the shaders: {(end - len(header)) >> 20:,} of {expected >> 20:,} MB', 0.5)

            for off, piece in pieces:
                at = len(header) + off
                if isinstance(piece, stored_type):
                    path = os.fsencode(piece.path)
                    if not path:
                        raise ValueError('empty shader result path')
                    plan += self.span.pack(at, piece.off, len(piece), len(path))
                    plan += path
                else:
                    plan += self.span.pack(at, 0, len(piece), 0)
                    plan += piece
                end = at + len(piece)
                if len(plan) >= 256 * 1024 or end - start >= 32 << 20:
                    flush()
            flush()
            if end != len(header) + expected:
                raise ValueError('[RED] native shader save length mismatch')
            stage('writing the shaders to the phone\'s storage')
            with open(tmp, 'r+b') as f:
                os.fsync(f.fileno())
                # A private mapping lets ctypes borrow the address without copying.
                # Rust checks every table and referenced range using replay's reader.
                with mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_COPY) as view:
                    ptr = ctypes.c_ubyte.from_buffer(view)
                    try:
                        if not self.validate(ctypes.byref(ptr), len(view)):
                            raise ValueError('[RED] replay rejected the saved shader library')
                    finally:
                        del ptr
        except BaseException:
            _unlink_quiet(tmp)
            raise


    def indexes(self, folder, metadata, results, shards, kinds, limit=4 * 1024 * 1024):
        # Batch original JSON heads. No per-shader FFI call or JSON roundtrip.
        # Loose results and failed shaders may pass raw JSON bytes or decoded values.
        rows, size, first, has_shader = [], 0, True, False
        seen = False

        def flush(last):
            nonlocal size, first, has_shader
            prefix = json.dumps(dict(folder=os.fspath(folder), meta=metadata, kinds=kinds,
                                     first=first, last=last, has_shader=has_shader),
                                separators=(',', ':')).encode()
            plan = prefix[:-1] + b',"rows":[' + b','.join(rows) + b']}'
            if not self.index(plan, len(plan)):
                return False
            first = False
            rows.clear()
            size = 0
            return True

        def cleanup():
            for name in ('index.json', '_vk_build.json'):
                _unlink_quiet(os.path.join(folder, name + '.tmp'))

        try:
            for key, status, err, result in results:
                if shards is not None and key in shards:
                    row = shards[key][2]['encoded']
                elif isinstance(result, (bytes, bytearray)):
                    row = bytes(result)
                else:
                    row = json.dumps(dict(key=key, st=status, err=err, refl=result[0] if result else None),
                                     separators=(',', ':')).encode()
                if rows and size + len(row) > limit:
                    if not flush(False):
                        cleanup()
                        return False
                    has_shader |= seen
                if not rows:
                    seen = False
                seen |= status == 'ok'
                rows.append(row)
                size += len(row)
            if not flush(True):
                cleanup()
                return False
            for name in ('index.json', '_vk_build.json'):
                target = os.path.join(folder, name)
                os.replace(target + '.tmp', target)
            return True
        except BaseException:
            cleanup()
            raise


def _unlink_quiet(path):
    try:
        os.unlink(path)
    except OSError:
        pass


def _write_indexes_python(folder, metadata, shaders, results, shards=None, kinds=None):
    # json.dump walks every nested dictionary in Python. Use the C encoder
    # for each row and bound temporary memory to one shader's reflection.
    compact = (',', ':')
    idx_tmp = os.path.join(folder, 'index.json.tmp')
    log_tmp = os.path.join(folder, '_vk_build.json.tmp')
    try:
        if shaders is not None:
            if kinds is not None:
                for v in shaders.values():
                    for b in v.get('bindings', ()):
                        b['kind_num'] = kinds[b['kind']]
            with open(idx_tmp, 'w', buffering=128 * 1024) as f:
                f.write(json.dumps(metadata, separators=compact)[:-1] + ',"shaders":{')
                for i, (key, value) in enumerate(shaders.items()):
                    if i:
                        f.write(',')
                    f.write(json.dumps(key) + ':' + json.dumps(value, separators=compact))
                f.write('}}')
            with open(log_tmp, 'w', buffering=128 * 1024) as f:
                f.write('[')
                for i, (key, status, err, _) in enumerate(results):
                    if i:
                        f.write(', ')
                    f.write(json.dumps({'key': key, 'st': status, 'err': err}))
                f.write(']')
        else:
            with open(idx_tmp, 'w', buffering=128 * 1024) as fi, open(log_tmp, 'w', buffering=128 * 1024) as fl:
                fi.write(json.dumps(metadata, separators=compact)[:-1] + ',"shaders":{')
                fl.write('[')
                first_ok = True
                for i, (key, status, err, result) in enumerate(results):
                    if status == 'ok':
                        if shards is not None and key in shards:
                            refl = json.loads(shards[key][2]['encoded'])['refl']
                        elif isinstance(result, (bytes, bytearray)):
                            refl = json.loads(result)['refl']
                        else:
                            refl = result[0] if result else None
                        if kinds is not None and refl is not None:
                            for b in refl.get('bindings', ()):
                                b['kind_num'] = kinds[b['kind']]
                        if not first_ok:
                            fi.write(',')
                        first_ok = False
                        fi.write(json.dumps(key) + ':' + json.dumps(refl, separators=compact))
                        del refl
                    if i:
                        fl.write(', ')
                    fl.write(json.dumps({'key': key, 'st': status, 'err': err}))
                fi.write('}}')
                fl.write(']')
        os.replace(idx_tmp, os.path.join(folder, 'index.json'))
        os.replace(log_tmp, os.path.join(folder, '_vk_build.json'))
    except BaseException:
        _unlink_quiet(idx_tmp)
        _unlink_quiet(log_tmp)
        raise


def write_indexes(folder, metadata, shaders, results, shards=None, kinds=None):
    writer = native() if shards is not None else None
    if writer:
        if writer.indexes(folder, metadata, results, shards, kinds):
            print('shader save: Rust indexes', flush=True)
            return
        print('shader save: unsupported native index batch or write error, using Python', flush=True)
    _write_indexes_python(folder, metadata, shaders, results, shards=shards, kinds=kinds)


def write_indexes_stream(folder, metadata, make_rows, shards, kinds, limit=4 * 1024 * 1024):
    """Stream index.json and _vk_build.json in two-pass finalization without materializing all reflections."""
    writer = native() if shards is not None else None
    if writer:
        if writer.indexes(folder, metadata, make_rows(), shards, kinds, limit=limit):
            print('shader save: Rust indexes', flush=True)
            return
        print('shader save: unsupported native index batch or write error, using Python', flush=True)
    _write_indexes_python(folder, metadata, None, make_rows(), shards=shards, kinds=kinds)


def timing(phase, start):
    print(f'shader save: {phase} {1000 * (time.monotonic() - start):.0f} ms', flush=True)
    return time.monotonic()
