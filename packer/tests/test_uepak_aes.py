#!/usr/bin/env python3
"""uepak.py's AES off the Mac: the Rust library (crates/archives/src/aes256/worker.rs) against published vectors and what the C module before it decrypted."""
import hashlib
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'packer'))
import uepak

# (key, plain, cipher): FIPS-197 appendix C.1 and C.3, SP 800-38A F.1.1 and F.1.5 (ECB, four blocks)
FIPS = '00112233445566778899aabbccddeeff'
SP = '6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710'
VECTORS = [
    (bytes(range(16)).hex(), FIPS, '69c4e0d86a7b0430d8cdb78070b4c55a'),
    (bytes(range(32)).hex(), FIPS, '8ea2b7ca516745bfeafc49904b496089'),
    ('2b7e151628aed2a6abf7158809cf4f3c', SP,
     '3ad77bb40d7a3660a89ecaf32466ef97f5d3d58503b9699de785895a96fdbaaf43b1cd7f598ece23881b00e3ed0306887b0c785e27e8ad3f8223207104725dd4'),
    ('603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4', SP,
     'f3eed1bdb5d2a03c064b5a7e3db181f8591ccb10d410ed26dc5ba74a31362870b6ed21b99ca6f4f9f153e7b1beafed1d23304b7a39f9f3ff067d8d8f9e24ecc7'),
]


def stream(seed, n):
    return hashlib.shake_128(seed.encode()).digest(n)


@unittest.skipUnless(shutil.which('rustc'), 'rustc')
class Aes(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        tmp = tempfile.TemporaryDirectory(); cls.addClassCleanup(tmp.cleanup)
        subprocess.run(['rustc', '--edition=2021', '--crate-type=cdylib', '-O', '-o', str(Path(tmp.name) / '_nxaes_rs.so'),
                        str(REPO / 'crates/archives/src/aes256/worker.rs')], check=True)
        with mock.patch.object(sys, 'path', [tmp.name, *sys.path]): cls.decrypt = staticmethod(uepak._load_aes())

    def test_published_vectors(self):
        for key, plain, cipher in VECTORS:
            self.assertEqual(self.decrypt(bytes.fromhex(key), bytes.fromhex(cipher)).hex(), plain)

    def test_as_the_c_module(self):
        """1,000 random keys of each size over 0 to 24 blocks: the SHA-256 of all that nxaes.c gave"""
        for n, digest in (16, '5a1555843794f461f8d047a69b6b3a48e956d89b9143ce4831f93148bf6072ff'), (32, '0a0f8b4154ef945b36bc7e92395e802379d83f30121e0e28a8b52997e8d7dd4a'):
            h = hashlib.sha256()
            for i in range(1000): h.update(self.decrypt(stream(f'k{n}/{i}', n), stream(f'd{n}/{i}', i % 25 * 16)))
            self.assertEqual(h.hexdigest(), digest)

    def test_other_lengths_are_refused(self):
        for key, data in (0, 16), (15, 16), (24, 16), (33, 16), (32, 1), (32, 17):
            with self.assertRaises(ValueError): self.decrypt(bytes(key), bytes(data))

    def test_any_buffer(self):
        key, plain, cipher = (bytes.fromhex(x) for x in VECTORS[3])
        self.assertEqual(self.decrypt(bytearray(key), memoryview(cipher)), plain)

    def test_a_key_is_found_in_main(self):
        """The search of find_key through the library: main holds the key whole, the pak's index is one block, a mount point"""
        key, block = bytes(range(7, 39)), bytes.fromhex('2c9acba4e82442dfbb8c5b0bc72b1638')
        self.assertEqual(self.decrypt(key, block), struct.pack('<i', 10) + b'../../../\0\0\0')
        main = stream('main', 0x400) + key + stream('rest', 0x400)
        with tempfile.TemporaryDirectory() as d, mock.patch.object(uepak, '_cc', self.decrypt), mock.patch.object(uepak, 'code_keys', return_value=[]):
            pak = Path(d) / 'a.pak'
            pak.write_bytes(block + bytes(16) + b'\x01' + struct.pack('<IIQQ', uepak.PAK_MAGIC, 11, 0, 16) + bytes(20 + 32 * 5))
            self.assertEqual(uepak.find_key(main, 0, len(main), str(pak)), key)

    def test_no_library_is_an_import_error(self):
        """shader_split.py words it for the player"""
        with tempfile.TemporaryDirectory() as d, mock.patch.object(sys, 'path', [d]):
            with self.assertRaises(ImportError): uepak._load_aes()
            (Path(d) / '_nxaes_rs.so').write_bytes(b'not a library')
            with self.assertRaises(ImportError): uepak._load_aes()


if __name__ == '__main__':
    unittest.main()
