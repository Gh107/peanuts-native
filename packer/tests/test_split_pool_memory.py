"""Translation pipe lifetime, ordering and recovery using synthetic package records."""
import gc
import sys
import unittest
import weakref
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import split_pool


class Record:
    def __init__(self, data):
        self.data = data


previous = None


def translate(data):
    global previous
    if data is None:
        return previous() is None
    if data == b'bad':
        return lambda: None
    if data == b'error':
        raise ValueError('worker error')
    result = Record(data)
    previous = weakref.ref(result)
    return result


class TestShaderPipes(unittest.TestCase):
    def pool(self):
        return split_pool.PipePool([sys.executable, '-I'], 1, __file__)

    def test_no_previous_reply_at_start_of_next_batch(self):
        with self.pool() as pool:
            data = bytearray(b'x' * (2 << 20))
            result = pool.submit(translate, data).result(timeout=15)
            self.assertEqual(result.data, data)
            self.assertIsInstance(result.data, bytearray)
            self.assertTrue(pool.submit(translate, None).result(timeout=15))

    def test_map_does_not_hold_consumed_replies(self):
        with self.pool() as pool:
            results = pool.map(translate, [b'a', b'b', b'c'])
            first = next(results)
            ref = weakref.ref(first)
            del first
            self.assertEqual(next(results).data, b'b')
            gc.collect()
            self.assertIsNone(ref())
            self.assertEqual(next(results).data, b'c')

    def test_bad_reply_does_not_corrupt_the_stream(self):
        with self.pool() as pool:
            with self.assertRaisesRegex(RuntimeError, 'does not pickle'):
                pool.submit(translate, b'bad').result(timeout=15)
            with self.assertRaisesRegex(ValueError, 'worker error'):
                pool.submit(translate, b'error').result(timeout=15)
            self.assertEqual(pool.submit(translate, b'ok').result(timeout=15).data, b'ok')
