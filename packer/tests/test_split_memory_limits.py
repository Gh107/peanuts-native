"""shader_split's memory limits: a zstd or LZ4 stream decodes to at most its budget (unzs and chained: max(GZIP_FLOOR, NEST times the bytes), unsized: the size
prefix), so a small file that says 1 GiB is refused before it is held; and the pipe workers of the phone's split (DM_SPLIT_WORKER) share LARGE_LOCK as a lock
file, so two of them never hold two large files at once. Synthetic bytes only."""
import contextlib
import io
import os
import struct
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

try: import resource   # the child measures with it
except ImportError: resource = None

PACKER = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PACKER))
GAME = '01007BB017812000'   # shader_split loads a profile at import; any game's will do
_had = os.environ.get('DM_GAME'); os.environ['DM_GAME'] = GAME
import shader_split as ss  # noqa: E402
if _had is None: del os.environ['DM_GAME']
else: os.environ['DM_GAME'] = _had

MiB = 1 << 20


def zeros_frame(n, size_flag=True):
    """One zstd frame of n zero bytes, made a MiB at a time (never held whole); size_flag False leaves the decoded size out of the header"""
    z = ss.zstd_mod()
    c = z.ZstdCompressor(options={z.CompressionParameter.content_size_flag: int(size_flag)})
    out = [c.compress(bytes(MiB)) for _ in range(n // MiB)]
    return b''.join(out) + c.compress(bytes(n % MiB)) + c.flush()


def lz4_zeros_frame(n):
    import lz4.frame
    c = lz4.frame.LZ4FrameCompressor(); out = [c.begin()]
    out += [c.compress(bytes(MiB)) for _ in range(n // MiB)]
    return b''.join(out) + c.flush()


# a child Python: decodes one file through shader_split with a 1 MiB GZIP_FLOOR, prints the result's length (or the red line) and how far its peak RSS grew
CHILD = r'''
import resource, struct, sys
sys.path.insert(0, sys.argv[1]); import shader_split as ss
ss.GZIP_FLOOR = 1 << 20
kind, path = sys.argv[2], sys.argv[3]
d = open(path, 'rb').read()
before = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
try:
    r = ss.unzs(path) if kind == 'unzs' else ss.unsized(d, '/bomb.cmp')
    res = f'len {len(r)} same {r is d}'
except SystemExit as e: res = str(e.code)
after = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
print('RESULT', res)
print('GROWTH', (after - before) // (1 << 20 if sys.platform == 'darwin' else 1024))   # bytes on macOS, KiB elsewhere
'''


def child(kind, data):
    with tempfile.TemporaryDirectory() as t:
        p = Path(t) / 'bomb'; p.write_bytes(data)
        r = subprocess.run([sys.executable, '-c', CHILD, str(PACKER), kind, str(p)], capture_output=True, text=True, env=dict(os.environ, DM_GAME=GAME))
    lines = dict(line.split(' ', 1) for line in r.stdout.splitlines() if line.startswith(('RESULT', 'GROWTH')))
    if r.returncode or len(lines) != 2: raise AssertionError(f'the child ended with {r.returncode} and measured nothing:\n{r.stdout}{r.stderr}')
    return lines['RESULT'], int(lines['GROWTH']), r.stdout


class Bombs(unittest.TestCase):
    BOMB = 256 * MiB

    @unittest.skipUnless(resource, 'no peak RSS here (the resource module)')
    def test_zstd_bomb_refused_by_unzs(self):
        data = zeros_frame(self.BOMB); self.assertLess(len(data), 64 << 10)
        res, growth, _ = child('unzs', data)
        self.assertLess(growth, 64, 'peak RSS grew by MiB')
        self.assertIn('/bomb: zstd stream expands beyond its 0x100000 byte budget', res)

    @unittest.skipUnless(resource, 'no peak RSS here (the resource module)')
    def test_zstd_bomb_refused_by_unsized(self):
        data = struct.pack('<I', 1000) + zeros_frame(self.BOMB, size_flag=False)
        res, growth, out = child('unsized', data)
        self.assertLess(growth, 64, 'peak RSS grew by MiB')
        self.assertEqual(res, 'len %d same True' % len(data))
        self.assertIn('the size prefix says 1000 bytes, the frame holds more', out)

    @unittest.skipUnless(resource, 'no peak RSS here (the resource module)')
    def test_lz4_bomb_refused_by_unsized(self):
        data = struct.pack('<I', 1000) + lz4_zeros_frame(self.BOMB)
        self.assertIsNone(ss.frame_size(data[4:]))
        res, growth, out = child('unsized', data)
        self.assertLess(growth, 64, 'peak RSS grew by MiB')
        self.assertEqual(res, 'len %d same True' % len(data))
        self.assertIn('the size prefix says 1000 bytes, the frame holds more', out)

    def test_a_child_that_fails_is_no_measurement(self):
        with mock.patch.dict(globals(), CHILD='raise SystemExit("broken")'), self.assertRaisesRegex(AssertionError, 'broken'): child('unzs', b'')

    def test_chain_over_its_budget_is_not_read(self):
        def chunk(c): return struct.pack('<I', len(c) + 4) + c
        within = chunk(zeros_frame(512 << 10)) + chunk(b'stored bytes')
        over = within + chunk(zeros_frame(768 << 10))
        with mock.patch.object(ss, 'GZIP_FLOOR', MiB):
            self.assertEqual(ss.chained(within), bytes(512 << 10) + b'stored bytes')
            r = ss.chained(over); self.assertTrue(r is None, f'{len(r or b"")} bytes decoded')
        self.assertEqual(len(ss.chained(over) or b''), (1280 << 10) + 12)


class LegalStreams(unittest.TestCase):
    def unzs(self, data):
        with tempfile.TemporaryDirectory() as t:
            p = Path(t) / 'f.zs'; p.write_bytes(data)
            return ss.unzs(str(p))

    def test_multi_frame_and_skippable_frames(self):
        z = ss.zstd_mod(); skip = struct.pack('<II', 0x184D2A50, 5) + b'hello'
        data = skip + z.compress(b'BNSH' * 1000) + skip + z.compress(bytes(range(256)) * 300) + z.compress(b'')
        self.assertEqual(self.unzs(data), z.decompress(data))
        self.assertEqual(self.unzs(data), b'BNSH' * 1000 + bytes(range(256)) * 300)

    def test_many_frames_across_input_slices(self):
        # zstd_bounded feeds the decoder ZSTD_STEP bytes at a time and starts each frame where the last one ended: 64 frames, with slices that end inside frames
        z = ss.zstd_mod(); bodies = [bytes([i]) * (i * 997 + 1) + bytes(range(256)) * (i % 5) for i in range(64)]
        data = b''.join(z.compress(b, level=i % 4 + 1) for i, b in enumerate(bodies))
        for step in (ss.ZSTD_STEP, 1, 7, 1000, len(data) - 1, len(data)):
            with self.subTest(step=step), mock.patch.object(ss, 'ZSTD_STEP', step):
                self.assertEqual(self.unzs(data), b''.join(bodies))
                with self.assertRaises(z.ZstdError): self.unzs(data[:-1])
                self.assertEqual(ss.zstd_bounded(data, len(b''.join(bodies)) - 1, None), b''.join(bodies))   # one byte over: limit + 1 bytes back

    def test_exact_budget_and_one_byte_more(self):
        with mock.patch.object(ss, 'GZIP_FLOOR', MiB):
            self.assertEqual(self.unzs(zeros_frame(MiB)), bytes(MiB))
            with self.assertRaises(SystemExit) as e: self.unzs(zeros_frame(MiB - 10) + zeros_frame(11))
            self.assertIn('expands beyond its 0x100000 byte budget', str(e.exception.code))

    def test_truncated_frame_raises(self):
        z = ss.zstd_mod(); data = z.compress(bytes(range(256)) * 300)
        with self.assertRaises(z.ZstdError): self.unzs(data[:-5])
        with self.assertRaises(z.ZstdError): self.unzs(data + data[:-5])

    def test_dictionary_frames(self):
        z = ss.zstd_mod()
        samples = [b'shader %d: BNSH program %d with uniforms %s' % (i, i * 7, b'x' * (i % 13)) for i in range(2000)]
        zd = z.train_dict(samples, 4096); body = b''.join(samples[:50])
        data = z.compress(body, zstd_dict=zd) + z.compress(body[::-1], zstd_dict=zd)
        self.assertEqual(ss.zs_dict_id(data), zd.dict_id)
        with mock.patch.object(ss, 'ZDICTS', {zd.dict_id: zd.dict_content}), mock.patch.object(ss, '_ZD', {}):
            self.assertEqual(self.unzs(data), body + body[::-1])
            sized = struct.pack('<I', len(body)) + z.compress(body, zstd_dict=zd)
            with contextlib.redirect_stdout(io.StringIO()) as log: self.assertEqual(ss.unsized(sized, '/d.cmp'), body)
            self.assertEqual(log.getvalue(), '')


# run in the pool workers: scan_file_in with scan_whole replaced by a 0.4 s wait that writes when it started and ended
def timed_scan(path, rel, log):
    import shader_split as ss
    def scan_whole(*a):
        t0 = time.monotonic(); time.sleep(0.4)
        with open(log, 'a') as f: f.write(f'{rel} {t0} {time.monotonic()} {type(ss.LARGE_LOCK).__name__}\n')
        return rel, {}, set(), {}
    ss.scan_whole = scan_whole
    return ss.scan_file_in((path, rel))


class PipeWorkersLargeLock(unittest.TestCase):
    def run_pool(self, size):
        with tempfile.TemporaryDirectory() as t:
            t = Path(t); log = t / 'log'; files = []
            for i in range(2):
                files.append(t / f'f{i}'); files[-1].write_bytes(b'\x01\x02\x03\x04' * (size // 4))
            env = {'DM_SPLIT_WORKER': f'{sys.executable} -I', 'DM_SPLIT_LARGE': '4096', 'DM_GAME': GAME, 'TMPDIR': str(t)}
            with mock.patch.dict(os.environ, env), mock.patch('tempfile.tempdir', None), contextlib.redirect_stdout(io.StringIO()):
                lock = Path(t) / f'split-large-{os.getpid()}.lock'
                with ss.pool(2, None, {}, {}) as ex:
                    self.assertEqual([f.result()[0] for f in [ex.submit(timed_scan, str(p), p.name, str(log)) for p in files]], ['f0', 'f1'])
                    made = lock.exists()   # by the first worker that takes the lock
                self.assertFalse(lock.exists(), 'the lock file outlives the pool')
            rows = sorted(line.split() for line in log.read_text().splitlines())
        self.assertEqual(len(rows), 2)
        return [(float(a), float(b)) for _, a, b, _ in rows], {k for *_, k in rows}, made

    def test_large_files_one_at_a_time(self):
        spans, kinds, made = self.run_pool(8192)
        (a0, a1), (b0, b1) = sorted(spans)
        self.assertGreaterEqual(b0, a1, 'two workers held large files at once')
        self.assertEqual((kinds, made), ({'_FileLock'}, True))

    def test_small_files_at_the_same_time(self):
        spans, kinds, made = self.run_pool(1024)
        (a0, a1), (b0, b1) = sorted(spans)
        self.assertLess(b0, a1)   # the check above can see two at once
        self.assertEqual((kinds, made), ({'_FileLock'}, False))


class NoFcntl(unittest.TestCase):
    def setUp(self):
        saved = (ss.COMMON, ss.TREES, ss.ZDICTS, ss.DIRECT, ss.LARGE_LOCK)
        self.addCleanup(lambda: ss._pool_init(*saved))

    def test_file_lock_where_fcntl_is(self):
        with tempfile.TemporaryDirectory() as t:
            ss._pool_init(None, {}, {}, None, os.path.join(t, 'x.lock'))
            lock = ss.LARGE_LOCK; assert isinstance(lock, ss._FileLock)
            lock.acquire(); lock.release()
            self.assertTrue(os.path.exists(os.path.join(t, 'x.lock')))
            if lock.fd is not None: os.close(lock.fd)

    def test_lock_file_that_does_not_open(self):
        # the temporary folder emptied under the split: one red line, and the large file is still read
        with tempfile.TemporaryDirectory() as t:
            ss._pool_init(None, {}, {}, None, os.path.join(t, 'gone', 'x.lock'))
            self.assertIsInstance(ss.LARGE_LOCK, ss._FileLock)
            p = Path(t) / 'big'; p.write_bytes(b'\x01\x02\x03\x04' * 4096)
            with mock.patch.object(ss, 'LARGE_FILE', 4096), contextlib.redirect_stdout(io.StringIO()) as log:
                self.assertEqual(ss.scan_file_in((str(p), 'big')), ('big', {}, set(), {}))
                self.assertEqual(ss.scan_file_in((str(p), 'big')), ('big', {}, set(), {}))
            self.assertEqual(log.getvalue().count('[RED] split: the large-file lock'), 1)

    def test_no_fcntl_no_lock(self):
        with tempfile.TemporaryDirectory() as t, mock.patch.dict(sys.modules, {'fcntl': None}):
            ss._pool_init(None, {}, {}, None, os.path.join(t, 'x.lock'))
            self.assertIsNone(ss.LARGE_LOCK)
            p = Path(t) / 'big'; p.write_bytes(b'\x01\x02\x03\x04' * 4096)
            with mock.patch.object(ss, 'LARGE_FILE', 4096), contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(ss.scan_file_in((str(p), 'big'))[0], 'big')
            self.assertFalse(os.path.exists(os.path.join(t, 'x.lock')))


if __name__ == '__main__': unittest.main()
