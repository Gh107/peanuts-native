"""app/build.gradle takes the program lists the host reads (crates/rt-pso/src/programs.rs, whose tests have the format)."""
from pathlib import Path
import struct
import unittest

ROOT = Path(__file__).resolve().parents[1]


def gradle_accepts(data: bytes) -> bool:
    """Mirror app/build.gradle vk_programs.bin validation."""
    n = len(data)
    has_v3_magic = n >= 8 and data[:8] == b'PNTPGRP3'
    is_v3 = has_v3_magic and n >= 16 and struct.unpack('<Q', data[8:16])[0] == 144 and (n - 16) % 144 == 0
    is_v2 = (not has_v3_magic) and (n % 64 == 0)
    return is_v3 or is_v2


class PsoLearnFormatTests(unittest.TestCase):
    def test_build_gradle_vk_programs_validation(self):
        gradle = (ROOT / 'app/build.gradle').read_text()
        self.assertIn("PNTPGRP3", gradle)
        self.assertIn("144L", gradle)
        self.assertTrue(gradle_accepts(b'\0' * 64))
        self.assertTrue(gradle_accepts(b'PNTPGRP3' + struct.pack('<Q', 144)))
        self.assertTrue(gradle_accepts(b'PNTPGRP3' + struct.pack('<Q', 144) + b'\0' * 144))
        self.assertTrue(gradle_accepts(b'PNTPGRP3' + struct.pack('<Q', 144) + b'\0' * (3 * 144)))
        self.assertTrue(gradle_accepts(b'PNTPGRP3' + struct.pack('<Q', 144) + b'\0' * (89 * 144)))
        self.assertFalse(gradle_accepts(b'PNTPGRP3' + b'\0' * 56))
        self.assertFalse(gradle_accepts(b'PNTPGRP3' + struct.pack('<Q', 64) + b'\0' * 48))
        self.assertFalse(gradle_accepts(b'\0' * 100))


if __name__ == '__main__':
    unittest.main()
