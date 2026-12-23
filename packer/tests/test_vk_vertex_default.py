"""Vertex shader inputs that no enabled attribute feeds read (0, 0, 0, 1) on the Android replay, as Maxwell gives an unfetched generic attribute: the
bytes they read (engine/gfx/vk_android/vka_draw.c g_vdef_words). Which inputs read them is crates/rt-vk-backend/src/vertex.rs with its test
an_input_no_attribute_feeds_reads_the_default. Kirby and the Forgotten Land's overworld trees multiply their albedo by attribute 7's w, which the game
leaves disabled; with zeros they were drawn black. Reference: "Vertex inputs no attribute feeds" in peanuts-docs/reference/rendering.md."""
from pathlib import Path
import struct
import unittest

REPO = Path(__file__).resolve().parents[2]
DRAW = REPO / 'engine/gfx/vk_android/vka_draw.c'


class VertexDefault(unittest.TestCase):
    def test_words_are_float_one_in_w(self):
        src = DRAW.read_text()
        line = src[src.index('static const uint32_t g_vdef_words[4]'):]
        vals = [int(v.strip().rstrip('u'), 0) for v in line[line.index('{') + 1:line.index('}')].split(',')]
        self.assertEqual(vals[:3], [0, 0, 0])
        self.assertEqual(struct.unpack('<f', struct.pack('<I', vals[3]))[0], 1.0)


if __name__ == '__main__':
    unittest.main()
