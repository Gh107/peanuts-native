# A Next Level Games shader index, whatever the file's name. scan_file_in skips its companion files.
# A reader of shader_split.py: shader_readers.py has the contract and the order.
import struct
from array import array
from bisect import bisect_right
from collections import OrderedDict
from contextlib import ExitStack

MAGICS = ((0, bytes.fromhex('5824f3a9')),)
JOB = None
DICT_V4 = MAGICS[0][1] + bytes.fromhex('04040300')
PATCH_V4 = MAGICS[0][1] + bytes.fromhex('04050300')
COMPANIONS = {1: '.data', 2: '.nxpc', 3: '.debug'}
ENTRY = struct.Struct('<III')
ENTRY_LIST = 0x00800000
REMOVED = 0xffffffff

# Bound the stored bytes, decoded bytes and decoder window for each archive part.
DICT_LIMIT = 64 << 20
PATCH_LIMIT = 256 << 20
FRAME_LIMIT = 64 << 20
RESOURCE_LIMIT = 64 << 20
FRAME_CACHE_LIMIT = 64 << 20
FRAME_CACHE_ENTRIES = 1024
TABLE_COUNT_LIMIT = 1 << 20
CHUNK_COUNT_LIMIT = 256


def inflate(ss, zstd, raw, size, limit, where):
    try:
        decoder = zstd.ZstdDecompressor(options={zstd.DecompressionParameter.window_log_max: limit.bit_length() - 1})
        data = decoder.decompress(raw, max_length=size + 1)
    except zstd.ZstdError as e:
        ss.red(f'{where}: invalid zstd frame ({e})')
    if len(data) != size or not decoder.eof or decoder.unused_data:
        ss.red(f'{where}: expected one complete zstd frame inflating to {size:#x} bytes')
    return data


def dict_v4(ss, zstd, src, label):
    head = src.read(0x40)
    stored, ntop, nentry, nframe = ss.field(head, '<4I', 0x28, f'{label} v4 header')
    nchunk = ss.field(head, '<B3x', 0x3c, f'{label} v4 header')[0]
    entry_off = 28 * nchunk
    frame_off = entry_off + ENTRY.size * nentry + 8 * ntop
    size = frame_off + 8 * nframe + 16
    if max(ntop, nentry, nframe) > TABLE_COUNT_LIMIT or max(stored, size) > DICT_LIMIT:
        ss.red(f'{label} v4 header: index exceeds the metadata budget')
    if stored != src.seek(0, 2) - 0x40:
        ss.red(f'{label} v4 header: stored frame length does not match the file')
    src.seek(0x40)
    data = memoryview(inflate(ss, zstd, src.read(stored), size, DICT_LIMIT, f'{label} v4 index'))
    # Share packed prefix sums across chunks, including overlapping frame ranges.
    packed, decoded = array('Q', [0]), array('Q', [0])
    for i, (a, b) in enumerate(struct.iter_unpack('<II', data[frame_off:frame_off + 8 * nframe])):
        if max(a, b) > FRAME_LIMIT:
            ss.red(f'{label} v4 frame {i}: frame exceeds the memory budget')
        packed.append(packed[-1] + a)
        decoded.append(decoded[-1] + b)
    chunks = []
    for ci, (off, stored, size, first, count, _, flags) in enumerate(struct.iter_unpack('<7I', data[:entry_off])):
        file_id = (flags >> 8) & 0xff
        where = f'{label} v4 chunk {ci}'
        if file_id not in COMPANIONS:
            ss.red(f'{where}: unknown companion file ID {file_id}')
        if first + count > nframe:
            ss.red(f'{where}: frame range lies outside the frame table')
        end = first + count
        if packed[end] - packed[first] != stored or decoded[end] - decoded[first] != size:
            ss.red(f'{where}: frame sizes do not match the chunk totals')
        chunks.append((file_id, off, stored, size, first, end))
    return data[entry_off:entry_off + ENTRY.size * nentry], chunks, packed, decoded


def patch_v4(ss, zstd, stem, label, entries):
    path = stem + '.patch'
    if not ss.os.path.exists(path):
        return entries, None
    with ss.open(path, 'rb') as src:
        signature = src.read(8)
        if not signature.startswith(MAGICS[0][1]):
            return entries, None
        where = f'{label} v4 patch'
        if signature != PATCH_V4:
            ss.red(f'{where}: truncated or invalid header signature')
        size, ntop, nentry, nchunk = ss.field(src.read(16), '<4I', 0, f'{where} header')
        stored = src.seek(0, 2) - 24
        if (max(stored, size) > PATCH_LIMIT or max(ntop, nentry) > TABLE_COUNT_LIMIT
                or nchunk > CHUNK_COUNT_LIMIT):
            ss.red(f'{where}: patch exceeds the memory budget')
        end = ENTRY.size * nentry
        payload_off = end + 8 * ntop + 20 * nchunk
        if payload_off > size:
            ss.red(f'{where}: entry, identity and chunk tables exceed the inflated body size')
        src.seek(24)
        data = memoryview(inflate(ss, zstd, src.read(stored), size, PATCH_LIMIT, where))
    return data[:end], data[payload_off:]


def shaders_v4(ss, path, label, out):
    zstd = ss.zstd_mod()
    stem = ss.os.path.splitext(path)[0]
    with ss.open(path, 'rb') as src:
        entries, chunks, packed, decoded = dict_v4(ss, zstd, src, label)
    entries, payload = patch_v4(ss, zstd, stem, label, entries)

    with ExitStack() as stack:
        files = {}
        for file_id, ext in COMPANIONS.items():
            name = stem + ext
            if ss.os.path.exists(name):
                files[file_id] = (stack.enter_context(ss.open(name, 'rb')), ss.os.path.getsize(name))

        cache = OrderedDict()
        cached_bytes = 0

        def frame(ci, i, src, position, where):
            nonlocal cached_bytes
            key = (ci, i)
            if key in cache:
                cache.move_to_end(key)
                return cache[key]
            stored = packed[i + 1] - packed[i]
            size = decoded[i + 1] - decoded[i]
            while cache and (cached_bytes + size > FRAME_CACHE_LIMIT or len(cache) >= FRAME_CACHE_ENTRIES):
                _, old = cache.popitem(last=False)
                cached_bytes -= len(old)
            src.seek(position)
            data = inflate(ss, zstd, src.read(stored), size, FRAME_LIMIT, f'{where} frame {i}')
            if size <= FRAME_CACHE_LIMIT:
                cache[key] = data
                cached_bytes += size
            return data

        def resource(i, record):
            tag, length, off = record
            if tag & ENTRY_LIST or off == REMOVED:
                return None
            where = f'{label} v4 entry {i}'
            ci = tag >> 24
            if ci >= len(chunks):
                ss.red(f'{where}: chunk index {ci} lies outside the chunk table')
            if length > RESOURCE_LIMIT:
                ss.red(f'{where}: resource exceeds the memory budget')
            file_id, start, stored, size, first, end = chunks[ci]
            if payload is not None and off >= size:
                return bytes(ss.span(payload, off - size, length, f'{where} patch payload'))
            if off + length > size:
                ss.red(f'{where}: resource range lies outside chunk {ci}')
            if not length:
                return b''
            if file_id not in files:
                if file_id == 1:
                    ss.red(f'{where}: missing .data companion')
                return None
            where = f'{label} v4 chunk {ci} ({COMPANIONS[file_id]})'
            src, file_length = files[file_id]
            if start + stored > file_length:
                ss.red(f'{where}: stored range lies outside the companion file')

            pos = decoded[first] + off
            stop = pos + length
            i = bisect_right(decoded, pos, first, end) - 1
            if stop <= decoded[i + 1]:
                data = frame(ci, i, src, start + packed[i] - packed[first], where)
                return data[pos - decoded[i]:stop - decoded[i]]

            result = bytearray(length)
            written = 0
            while pos < stop:
                data = frame(ci, i, src, start + packed[i] - packed[first], where)
                next_pos = min(stop, decoded[i + 1])
                take = next_pos - pos
                result[written:written + take] = memoryview(data)[pos - decoded[i]:next_pos - decoded[i]]
                written += take
                pos = next_pos
                if pos < stop:
                    i = bisect_right(decoded, pos, i + 1, end) - 1
            return bytes(result)

        prev = None
        for i, record in enumerate(ENTRY.iter_unpack(entries)):
            data = resource(i, record)
            if not data:
                prev = None
                continue
            if data.startswith(b'BNSH'):
                # Give each resource its own variation labels so var_pairs cannot mix their stages.
                out.extend(ss.bnsh_shaders(data, 0, f'{label}#entry{i}'))
                prev = None
                continue
            if prev is not None:
                # The code and control are consecutive entries, possibly in different chunks.
                at, ctl, code = (i, data, prev) if data.startswith(ss.CTL_MAGIC) else (i - 1, prev, data)
                if ctl.startswith(ss.CTL_MAGIC) and not code.startswith(ss.CTL_MAGIC):
                    st = ss.glslc_stage(ctl, code)
                    if st and not ss.check(label, st, ctl, code):
                        out.append((f'{label}#NLG4@{at:#x}', st, ctl, code))
                        prev = None
                        continue
            prev = data


def scan(ss, path, rel, head, args, found, trees):
    if head.startswith(DICT_V4):
        shaders_v4(ss, path, '/' + rel, found)
    else:
        ss.nlg_shaders(path, '/' + rel, found)
    return rel, ss.uniq_keys(found), ss.var_pairs(found), trees
