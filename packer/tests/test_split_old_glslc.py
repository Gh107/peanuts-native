"""SDK 1.6's GLSLC (17.10 and 17.12, Nights of Azure 2): a compute output whose control section stores a length (+0x20) shorter than it is. The output's section header
says where the code is; the bytes after the short length are constants of the control section. Synthetic outputs; no game files."""
import struct
import unittest

from test_unity_text_glslc import GLSLC_MAGIC, ss

SHORT, REAL, NCODE = 0x148c, 0x1554, 0x400   # HBAO.g1s's output at 0x90178: a short length that is a multiple of 4, which the +0x20 rule takes
C = 0x360                                    # the GPU code section's data: the control section first, the code area right after it
CODE = struct.pack('<Q', 0x001fc000e22007f0) + b'\x5a' * (NCODE - 8)   # headerless Maxwell code: a scheduling word first


def output(version, short=SHORT):
    d = bytearray(C + REAL) + CODE
    d[:4] = GLSLC_MAGIC
    struct.pack_into('<2I', d, 0x10, *version)
    struct.pack_into('<I', d, 0x44, len(d)); struct.pack_into('<I', d, 0x4c, 1)
    struct.pack_into('<3I', d, 0x90, REAL + NCODE, C, 0)                  # one section: size, data offset, GPU code
    struct.pack_into('<4I', d, 0xc0, 0, REAL, NCODE, REAL)                # control offset, code offset, code length, control length
    d[C:C + 4] = ss.CTL_MAGIC
    struct.pack_into('<I', d, C + 0x20, short); struct.pack_into('<I', d, C + 0x704, NCODE)
    struct.pack_into('<3I', d, C + 0x748, 8, 8, 1)                        # the thread group: a compute shader
    struct.pack_into('<3I', d, C + SHORT, 0xc8, 5, 1)                     # the constants after the short length
    return bytes(d)


def split(d):
    (_, st, ctl, code), = ss.glslc_shaders(d, 'x')
    return st, len(ctl), bytes(code)


class OldGlslc(unittest.TestCase):
    def test_the_section_header_wins_over_a_short_length(self):
        for version in (17, 10), (17, 12):
            with self.subTest(version): self.assertEqual(split(output(version)), ('cs', REAL, CODE))

    def test_a_right_length_gives_the_same_shader(self):
        self.assertEqual(split(output((17, 10), REAL)), ('cs', REAL, CODE))

    def test_another_glslc_keeps_its_reading(self):   # a released game's shader keys must not change
        st, nctl, code = split(output((17, 13)))
        self.assertEqual((st, nctl), ('cs', SHORT)); self.assertNotEqual(code, CODE)


if __name__ == '__main__': unittest.main()
