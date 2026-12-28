# SPDX-License-Identifier: GPL-3.0-only
"""Reads from compressed NUP extents stay sequential until a payload rewind."""
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import nup
import uepak


class Stream(unittest.TestCase):
    def pak(self, reader):
        p = object.__new__(uepak.Pak)
        p.path, p.key, p.f = 'stream.pak', None, reader
        p.stage_on_rewind = True
        p.data_end = 100
        self.addCleanup(reader.close)
        return p

    def test_forward_reads_and_bounds(self):
        f = io.BytesIO(bytes(range(128)))
        p = self.pak(f)
        with mock.patch.object(f, 'seek', wraps=f.seek) as seek:
            for i in range(16):
                self.assertEqual(p.read_at(i, 1, False), bytes([i]))
            self.assertEqual(seek.call_args_list.count(mock.call(0, 2)), 1)
        with self.assertRaises(ValueError): p.read_at(123, 6, False)
        f.truncate(124)
        with self.assertRaisesRegex(ValueError, 'short read'): p.read_at(123, 2, False)

    def test_scratch_failure_keeps_streaming(self):
        p = self.pak(io.BytesIO(bytes(range(128))))
        with mock.patch.object(p.f, 'fileno', side_effect=OSError('no space')) as stage:
            for i in [100, 90, 91]:
                self.assertEqual(p.read_at(i, 1, False), bytes([i]))
            stage.assert_not_called()
            for i in [30, 10]:
                self.assertEqual(p.read_at(i, 1, False), bytes([i]))
            stage.assert_called_once()

    def test_real_extent_rewinds_once(self):
        try: from compression import zstd
        except ImportError:
            try: from backports import zstd
            except ImportError: self.skipTest('zstd unavailable')
        data = bytes(range(256)) * 512
        with tempfile.TemporaryDirectory() as d, mock.patch.object(nup, 'SMALL', 1):
            path = Path(d) / 'stream'
            size = path.write_bytes(zstd.compress(data))
            raw = nup._Zstd(str(path), 0, size, len(data))
            with io.BufferedReader(raw) as f:
                p = self.pak(f)
                p.data_end = len(data) - 128
                for off in [p.data_end, 20000, 20020, 40000]:
                    self.assertEqual(p.read_at(off, 20, False), data[off:off + 20])
                    self.assertIsNone(raw.tmp)
                self.assertEqual(p.read_at(400, 20, False), data[400:420])
                self.assertIsNotNone(raw.tmp)
                self.assertEqual(p.read_at(50, 100, False), data[50:150])
            self.assertTrue(raw.closed)
