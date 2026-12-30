"""zstd v0.4 frames (November 2015, magic 24 b5 2f fd), which today's zstd reads only when built with ZSTD_LEGACY_SUPPORT=4. decompress(frame, limit) gives a
frame's bytes, no dictionary. Written from the format as zstd's own lib/legacy/zstd_v04.c decodes it (BSD-3-Clause: the notice is in
app/NOTICE.md). Anything that does not hold together raises Error. Standard library only: this runs in the phone's Prepare.

A frame: the magic, a byte (window log - 11), then blocks: 3 bytes {type in the top 2 bits, size in the low 19, big-endian}, type 0 compressed, 1 raw,
3 the end. A compressed block: the literals (Huffman in 4 streams, raw or one byte repeated), then the sequences (literal length, offset, match length),
each of the three codes in an FSE table of its own. Bit streams are read from their end back."""
import struct

MAGIC = b'\x24\xb5\x2f\xfd'
BLOCK_MAX = 128 << 10
MAX_LL, MAX_ML, MAX_OFF = 63, 127, 31
RLE_WEIGHTS = (1, 2, 3, 4, 7, 8, 15, 16, 31, 32, 63, 64, 127, 128)   # how many symbols a Huffman header of 242 and more gives weight 1
MASK = [(1 << n) - 1 for n in range(64)]
_u64 = struct.Struct('<Q').unpack_from
PAD = bytes(8)   # before every bit stream, so an 8-byte read never starts before it: bit 64 is the stream's first


class Error(ValueError):
    pass


def _need(ok, what):
    if not ok: raise Error(f'zstd v0.4: {what}')


def _stream(b):
    """(the padded stream, the position after its last bit): the last byte's highest set bit only marks the end"""
    _need(b and b[-1], 'a bit stream without its end mark')
    return PAD + b, 64 + 8 * (len(b) - 1) + b[-1].bit_length() - 1


def _ncount(b, max_symbol):
    """an FSE table's normalized counts → (counts, table log, bytes read)"""
    _need(len(b) >= 4, 'a short FSE header')
    v, total, at = int.from_bytes(b[:512], 'little'), 8 * min(len(b), 512), 4
    log = (v & 15) + 5
    _need(log <= 12, 'an FSE table log over 12')
    remaining, threshold, bits, counts, zero = (1 << log) + 1, 1 << log, log + 1, [], False
    while remaining > 1 and len(counts) <= max_symbol:
        if zero:   # after a zero count: how many more zeros
            while (v >> at) & 0xFFFF == 0xFFFF and at < total: counts += [0] * 24; at += 16
            while (v >> at) & 3 == 3 and at < total: counts += [0] * 3; at += 2
            counts += [0] * (v >> at & 3); at += 2
            _need(len(counts) <= max_symbol, 'an FSE symbol out of range')
        most = 2 * threshold - 1 - remaining
        c = v >> at & (threshold - 1)
        if c < most: at += bits - 1
        else:
            c = v >> at & (2 * threshold - 1); at += bits
            if c >= threshold: c -= most
        c -= 1
        remaining -= abs(c); counts.append(c); zero = c == 0
        while remaining < threshold: bits -= 1; threshold >>= 1
        _need(remaining >= 1, 'FSE counts over the table size')
    _need(remaining == 1 and at <= total, 'FSE counts that do not fill the table')
    return counts, log, (at + 7) >> 3


def _fse(counts, log):
    """the decoding table: a list of (symbol, bits to read, base of the next state)"""
    size = 1 << log; high = size - 1; sym = [0] * size; nxt = []
    for s, c in enumerate(counts):
        if c == -1: _need(high >= 0, 'FSE counts'); sym[high] = s; high -= 1; nxt.append(1)
        else: nxt.append(c)
    pos, step = 0, (size >> 1) + (size >> 3) + 3
    for s, c in enumerate(counts):
        for _ in range(c):
            sym[pos] = s; pos = pos + step & size - 1
            while pos > high: pos = pos + step & size - 1
    _need(pos == 0, 'FSE counts that do not spread')
    out = []
    for s in sym:
        n = nxt[s]; nxt[s] = n + 1
        nb = log + 1 - n.bit_length()
        out.append((s, nb, (n << nb) - size))
    return out


def _weights(b):
    """FSE-coded Huffman weights: two states take turns until the bits run out"""
    counts, log, used = _ncount(b, 255)
    table = _fse(counts, log); fast = all(c < 1 << log - 1 for c in counts)
    data, pos = _stream(b[used:])
    def read(n):
        nonlocal pos
        pos -= n
        _need(pos >= 64, 'Huffman weights past their stream')
        return _u64(data, (pos >> 3) - (pos >> 3 > len(data) - 8) * ((pos >> 3) - (len(data) - 8)))[0] >> (pos - 8 * min(pos >> 3, len(data) - 8)) & MASK[n]
    state = [read(log), read(log)]; out = bytearray(); k = 0
    while pos > 64 or not (fast or state[k] == 0):
        _need(len(out) < 255, 'too many Huffman weights')
        s, nb, base = table[state[k]]; out.append(s)
        if nb > pos - 64: raise Error('zstd v0.4: Huffman weights past their stream')
        state[k] = base + read(nb); k ^= 1
    _need(state == [0, 0], 'Huffman weights that do not end')
    return out


def _huffman(b):
    """the Huffman table at the start of b → (table of (byte, bits), table log, bytes read)"""
    _need(b, 'no Huffman header')
    n = b[0]
    if n >= 242: w, used = bytearray([1]) * RLE_WEIGHTS[n - 242], 1
    elif n >= 128:
        count = n - 127; used = 1 + (count + 1 >> 1)
        _need(used <= len(b), 'a short Huffman header')
        w = bytearray(x for c in b[1:used] for x in (c >> 4, c & 15))[:count]
    else:
        used = n + 1
        _need(used <= len(b), 'a short Huffman header')
        w = _weights(b[1:used])
    total = sum(1 << x >> 1 for x in w)
    _need(total, 'empty Huffman weights')
    log = total.bit_length(); rest = (1 << log) - total   # the last symbol's weight fills the table
    _need(log <= 12 and rest & rest - 1 == 0, 'Huffman weights that do not fill the table')
    w.append(rest.bit_length())
    _need(len(w) <= 256 and w.count(1) >= 2 and not w.count(1) & 1, 'a Huffman tree that cannot be')
    table = []
    for k in range(1, log + 1):   # by weight, each weight's symbols in order
        for s, x in enumerate(w):
            if x == k: table += [(s, log + 1 - k)] * (1 << k - 1)
    return table, log, used


def _huffman_stream(b, n, table, log, out):
    """n bytes from one Huffman stream onto out"""
    data, pos = _stream(b); mask = MASK[log]; last = len(data) - 8
    put = out.append
    top = 56 - log
    while n:
        at = pos + 7 >> 3   # 8 bytes that end at the current position
        w = _u64(data, at - 8)[0] if at >= 8 else 0
        have = pos - 8 * (at - 8)
        k = have // log
        if k > n: k = n
        for _ in range(k):
            s, nb = table[w >> have - log & mask]
            put(s); have -= nb
        n -= k; pos = 8 * (at - 8) + have
        _need(pos >= 64, 'literals past their stream')
    _need(pos == 64, 'literals that end before their stream')


def _literals(b):
    """a block's literals → (bytes, bytes read)"""
    kind = b[0] & 3
    if kind == 1:
        n = (int.from_bytes(b[:3], 'little')) >> 2
        _need(n <= BLOCK_MAX and 3 + n <= len(b), 'raw literals past the block')
        return b[3:3 + n], 3 + n
    if kind == 2:
        n = (int.from_bytes(b[:3], 'little')) >> 2
        _need(n <= BLOCK_MAX, 'too many literals')
        return b[3:4] * n, 4
    _need(kind == 0, 'a literals type that is not defined')
    n, stored = (int.from_bytes(b[:3], 'little') & 0x1FFFFF) >> 2, int.from_bytes(b[2:5], 'little') >> 5
    end = 5 + stored; c = b[5:end]
    _need(0 < n <= BLOCK_MAX and end <= len(b) and 0 < stored <= n, 'literals past the block')
    if stored == n: return c, end
    if stored == 1: return c * n, end
    table, log, used = _huffman(c); c = c[used:]
    _need(len(c) >= 10, 'short Huffman streams')
    ends = struct.unpack_from('<3H', c); at, part, out = 6, (n + 3) // 4, bytearray()
    _need(6 + sum(ends) < len(c) and 3 * part < n, 'Huffman streams past the literals')
    for k in range(4):
        stop = at + ends[k] if k < 3 else len(c)
        _huffman_stream(c[at:stop], part if k < 3 else n - 3 * part, table, log, out); at = stop
    return out, end


def _codes(kind, b, at, max_symbol, max_log, raw_bits):
    """one of the three code tables → (table, table log, position after it)"""
    if kind == 2:
        _need(at < len(b), 'a short table'); return [(b[at] & max_symbol, 0, 0)], 0, at + 1
    if kind == 1: return [(s, raw_bits, 0) for s in range(1 << raw_bits)], raw_bits, at
    counts, log, used = _ncount(b[at:], max_symbol)
    _need(log <= max_log, 'a code table that is too large')
    return _fse(counts, log), log, at + used


def _block(b, out, limit):
    """one compressed block onto out"""
    _need(11 <= len(b) <= BLOCK_MAX, 'a compressed block of a size that cannot be')
    lit, at = _literals(b)
    b = b[at:]
    _need(len(b) >= 5, 'no sequences')
    count, f = b[0] | b[1] << 8, b[2]
    if f & 2: extra, at = b[3] << 8 | b[4], 5
    else: extra, at = (f & 1) << 8 | b[3], 4
    more, more_at = b[at:at + extra], 0   # the lengths too long for their code
    at += extra
    _need(at + 3 <= len(b), 'sequences past the block')
    ll_t, ll_log, at = _codes(f >> 6, b, at, MAX_LL, 10, 6)
    of_t, of_log, at = _codes(f >> 4 & 3, b, at, MAX_OFF, 9, 5)
    ml_t, ml_log, at = _codes(f >> 2 & 3, b, at, MAX_ML, 10, 7)
    data, pos = _stream(b[at:])
    lp, offset, before = 0, 4, 4
    w = int.from_bytes(data[max(0, (pos >> 3) - 7):(pos >> 3) + 1], 'little'); have = 56 + (pos & 7)   # the first states: at most 29 bits
    have -= ll_log; ll_s = w >> have & MASK[ll_log]
    have -= of_log; of_s = w >> have & MASK[of_log]
    have -= ml_log; ml_s = w >> have & MASK[ml_log]
    pos -= ll_log + of_log + ml_log
    _need(pos >= 64, 'sequences past their stream')
    mask = MASK; size = len(out); n_lit = len(lit)
    data += bytes(1)   # an 8-byte read at the very end
    for _ in range(count):
        k = (pos >> 3) - 7
        w = _u64(data, k)[0]; start = have = 56 + (pos & 7)   # at least 56 bits: 10 + 9 + 26 + 10 is the most one sequence takes
        ll, nb, base = ll_t[ll_s]
        have -= nb; ll_s = base + (w >> have & mask[nb])
        old = offset if ll else before
        if ll == MAX_LL:
            _need(more_at < extra, 'a length that is not there')
            x = more[more_at]; more_at += 1
            if x < 255: ll += x
            else:
                _need(more_at + 3 <= extra, 'a length that is not there')
                ll = int.from_bytes(more[more_at:more_at + 3], 'little'); more_at += 3
        code, nb, base = of_t[of_s]
        have -= nb; of_s = base + (w >> have & mask[nb])
        if code:
            _need(code <= 26, 'an offset that is too large')
            have -= code - 1; new = (1 << code - 1) + (w >> have & mask[code - 1])
            before = offset
        else:
            new = old
            if not ll: before = offset
        offset = new
        ml, nb, base = ml_t[ml_s]
        have -= nb; ml_s = base + (w >> have & mask[nb])
        if ml == MAX_ML:
            _need(more_at < extra, 'a length that is not there')
            x = more[more_at]; more_at += 1
            if x < 255: ml += x
            else:
                _need(more_at + 3 <= extra, 'a length that is not there')
                ml = int.from_bytes(more[more_at:more_at + 3], 'little'); more_at += 3
        ml += 4
        pos -= start - have
        if ll:
            out += lit[lp:lp + ll]; lp += ll; size += ll
        size += ml
        if pos < 64 or lp > n_lit or offset > size - ml or size > limit: raise Error('zstd v0.4: a sequence that does not fit')
        at = size - ml - offset
        if offset >= ml: out += out[at:at + ml]
        else:   # the match runs into itself: its first bytes repeat
            s = out[at:]; out += (s * (ml // offset + 1))[:ml]
    _need(pos == 64, 'sequences that end before their stream')
    out += lit[lp:]
    _need(len(out) <= limit, 'more than the frame should give')


def decompress(frame, limit=1 << 30):
    """the bytes of one whole frame; Error when it is damaged, is followed by something, or gives more than limit bytes"""
    b = bytes(frame)
    _need(b[:4] == MAGIC and len(b) >= 8 and not b[4] >> 4, 'not a frame')
    out, at = bytearray(), 5
    while True:
        _need(at + 3 <= len(b), 'a frame without its end')
        kind, n = b[at] >> 6, (b[at] & 7) << 16 | b[at + 1] << 8 | b[at + 2]; at += 3
        if kind == 3: break
        _need(kind < 2 and at + n <= len(b), 'a block past the frame')
        if kind == 1:
            out += b[at:at + n]; _need(len(out) <= limit, 'more than the frame should give')
        else: _block(b[at:at + n], out, limit)
        at += n
    _need(at == len(b), 'bytes after the frame')
    return bytes(out)
