# nxnative ARH2 and mixed HCPS regressions, aa9e0ff71d93.
"""Monolith archive boundaries and multi-stage programs, without game data."""
from pathlib import Path
import os
import struct
import sys
import tempfile
import unittest
import zlib

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
_had = os.environ.get('DM_GAME'); os.environ['DM_GAME'] = '010015100B514000'   # shader_split loads a profile at import; other tests expect no default game
import shader_split as split
if _had is None: del os.environ['DM_GAME']
else: os.environ['DM_GAME'] = _had


# synthesize both Maxwell and NVN2 program layouts.
def program(stages, extra=0, nvn2=False):
    controls, codes = [], []
    for stage in stages:
        ctl, code = bytearray(0xd8 if nvn2 else 0x880 + extra), bytearray(0x100)
        ctl[:4] = split.CTL_MAGIC
        struct.pack_into('<I', ctl, 0x30 if nvn2 else 0x20, len(ctl))
        struct.pack_into('<I', ctl, 0x44 if nvn2 else 0x704, len(code))
        if nvn2: struct.pack_into('<I', ctl, 4, 0xc9)
        else: code[:4] = split.GFX_MAGIC
        struct.pack_into('<I', code, 0 if nvn2 else 0x30, (split.STAGES.index(stage) + 1) << 10 | 1)
        controls.append(bytes(ctl)); codes.append(bytes(code))
    # One SLCT, two identical variants; each vertex bundle includes geometry.
    slct = bytearray(72 + 16 + 2 * 52)
    slct[:4] = b'SLCT'
    struct.pack_into('<2I', slct, 16, 2, 72)
    stored = [(len(c) + 7) & ~7 for c in controls]
    struct.pack_into('<4I', slct, 40, 0, sum(stored) * 2, 0, sum(map(len, codes)) * 2)
    for i in range(2):
        p = 88 + 52 * i
        struct.pack_into('<2I', slct, 72 + 8 * i, p, 52)
        struct.pack_into('<2I', slct, p + 24, 32, 1)
        vs = sum(len(c) for s, c in zip(stages, codes) if s != 'ps')
        vc = sum(n for s, n in zip(stages, stored) if s != 'ps')
        struct.pack_into('<5I', slct, p + 32, 1, vs, len(codes[-1]), vc, stored[-1])
    head = bytearray(80); head[:4] = b'HCPS'
    struct.pack_into('<I', head, 4, 1010)
    struct.pack_into('<2I', head, 8, 72, 1)
    ctl = b''.join(c.ljust(n, b'\0') for c, n in zip(controls, stored)) * 2; code = b''.join(codes) * 2
    struct.pack_into('<6I', head, 24, 80, len(slct), 80 + len(slct) + len(ctl), len(code), 80 + len(slct), len(ctl))
    return bytes(head) + slct + ctl + code, controls, codes


class MonolithTests(unittest.TestCase):
    # an asset can mix the two program control layouts.
    def test_asset_with_maxwell_and_nvn2_programs(self):
        maxwell, mc, mk = program(['vs', 'ps'], extra=-0x30)
        nvn2, nc, nk = program(['vs', 'ps'], nvn2=True)
        found = []; split.monolith_shaders(maxwell + nvn2, '/mixed', found)
        self.assertEqual({split.skey(c, k) for _, _, c, k in found}, {split.skey(c, k) for c, k in zip(mc + nc, mk + nk)})
        self.assertEqual(len(split.var_pairs(found)), 2)

    def test_loose_containers_reach_the_archive_decoder(self):
        data, controls, codes = program(['vs', 'ps'])
        packed = zlib.compress(data, level=0)
        xbc = struct.pack('<4s4I28s', b'xbc1', 1, len(data), len(packed), 0, b'loose') + packed
        cmp = struct.pack('<8s2I', b'cmp\0zlib', len(packed), len(data)) + packed
        expected = {split.skey(c, k) for c, k in zip(controls, codes)}
        with tempfile.TemporaryDirectory() as tmp:
            for body in (data, xbc, b'DRSM' + bytes(60) + xbc + xbc, cmp):
                with self.subTest(magic=body[:4]):
                    path = Path(tmp) / 'resource.bin'   # detection uses the header, not the suffix
                    path.write_bytes(body)
                    _, keys, pairs, extra = split.scan_file((str(path), 'resource.bin'))
                    self.assertEqual(set(keys), expected)
                    self.assertEqual(pairs, {(split.skey(controls[0], codes[0]), split.skey(controls[1], codes[1]))})
                    self.assertEqual(extra, {})

    def test_text_controls_advance_at_eight_byte_alignment(self):
        data, ctls, codes = program(['vs', 'ps'], extra=13)
        out = split.hcps_shaders(data, 0, '/test')
        self.assertEqual([(s, c, k) for _, s, c, k in out], list(zip(['vs', 'ps'], ctls, codes)) * 2)

    def test_embedded_geometry_and_variant_pairs(self):
        data, ctls, codes = program(['vs', 'gs', 'ps'])
        out = split.hcps_shaders(data, 0, '/test')
        self.assertEqual([(s, c, k) for _, s, c, k in out], list(zip(['vs', 'gs', 'ps'], ctls, codes)) * 2)
        self.assertEqual(split.var_pairs(out), {(split.skey(ctls[0], codes[0]), split.skey(ctls[2], codes[2]))})

    def test_xbc_payload_is_scanned_only_after_decoding(self):
        data = program(['vs', 'ps'])[0]
        # A stored deflate block leaves HCPS visible inside the compressed stream.
        packed = zlib.compress(data, level=0)
        wrapper = struct.pack('<4s4I28s', b'xbc1', 1, len(data), len(packed), 0, b'test') + packed
        self.assertIn(b'HCPS', packed)
        out = []; split.monolith_shaders(wrapper, '/test', out)
        self.assertEqual(len(out), 4)

    def test_standalone_slct_uses_its_own_relative_offsets(self):
        data, ctls, codes = program(['vs', 'ps'])
        body = bytearray(data[80:])
        struct.pack_into('<I', body, 4, 0x1003)
        c = len(data[80:80 + 192])
        # The synthetic fixture's SLCT occupies 192 bytes; control and code
        # sections now use offsets from that SLCT rather than separate bases.
        struct.pack_into('<I', body, 40, c)
        struct.pack_into('<I', body, 48, c + sum(map(len, ctls)) * 2)
        out = []; split.scan_blob(bytes(body), 'main', out)
        self.assertEqual([(s, ctl, code) for _, s, ctl, code in out], list(zip(['vs', 'ps'], ctls, codes)) * 2)

    def test_bigant_reader_leaves_slct_blobs_and_main_alone(self):
        # #1381: Big Ant's reader paired one more shader in Xenoblade DE's main beside its SLCT, so the table differed from the profile's
        data, ctls, codes = program(['vs', 'ps'])
        body = bytearray(data[80:])
        struct.pack_into('<I', body, 4, 0x1003)
        struct.pack_into('<I', body, 40, 192)
        struct.pack_into('<I', body, 48, 192 + sum(map(len, ctls)) * 2)
        calls = []
        real = split.bigant_shaders
        split.bigant_shaders = lambda d, label: calls.append(label) or []
        try:
            for label in ('main', '/chr/obj/oj030002.wimdo'):   # an SLCT read: no second reader
                out = []; split.scan_blob(bytes(body), label, out)
                self.assertEqual(len(out), 4)
            loose = bytes(16) + split.CTL_MAGIC + bytes(12) + split.GFX_MAGIC   # loose control and code: no other reader finds a shader
            split.scan_blob(loose, 'main', [])
            self.assertEqual(calls, [])
            split.scan_blob(loose, '/data/e4/blob', [])   # Tiebreak's RomFS blob still reaches it
            self.assertEqual(calls, ['/data/e4/blob'])
        finally:
            split.bigant_shaders = real

    def test_embedded_hcps_slct_is_not_read_as_standalone_or_bigant(self):
        # #2644: Monolith .wimdo files wrap multi-SLCT HCPS containers inside DMXM/DMPA headers.
        # Their second SLCT has offsets relative to the enclosing HCPS (>= 72), not to itself, so
        # scan_blob must neither pass HCPS-owned SLCTs to slct_shaders nor pass the blob to bigant_shaders.
        data, ctls, codes = program(['vs', 'ps'])
        # Build a 2-SLCT HCPS where SLCT #1 has non-zero (>= 72) control/code offsets relative to HCPS.
        # Wrap it in a DMXM prefix so scan_blob does not take the d[:4] == b'HCPS' branch.
        slct0_len = 72 + 16 + 2 * 52
        slct0 = bytearray(data[80:80 + slct0_len])
        struct.pack_into('<I', slct0, 4, 0x1003)
        slct1 = bytearray(slct0)
        ctl_unit = sum((len(c) + 7) & ~7 for c in ctls) * 2
        code_unit = sum(map(len, codes)) * 2
        struct.pack_into('<4I', slct1, 40, ctl_unit, ctl_unit, code_unit, code_unit)
        table = struct.pack('<4I', 0, slct0_len, slct0_len, slct0_len)
        slcts = bytes(slct0) + bytes(slct1)
        ctl_all = data[80 + slct0_len:80 + slct0_len + ctl_unit] * 2
        code_all = data[80 + slct0_len + ctl_unit:] * 2
        head = bytearray(80); head[:4] = b'HCPS'
        struct.pack_into('<I', head, 4, 1010)
        struct.pack_into('<2I', head, 8, 80, 2)
        so = 80 + len(table); co = so + len(slcts); ko = co + len(ctl_all)
        struct.pack_into('<6I', head, 24, so, len(slcts), ko, len(code_all), co, len(ctl_all))
        # Pad tail so SLCT #1's relative-to-HCPS offsets fit inside len(d) - base (the exact #2644 trigger).
        wimdo = b'DMXM' + bytes(60) + bytes(head) + table + slcts + ctl_all + code_all + bytes(0x4000)
        calls = []
        real = split.bigant_shaders
        split.bigant_shaders = lambda d, label: calls.append(label) or []
        try:
            out = []
            split.scan_blob(wimdo, '/monolib/shader/mirror_ball.wimdo', out)
            self.assertEqual(out, [])
            self.assertEqual(calls, [])
        finally:
            split.bigant_shaders = real

    def test_effect_glslc_output_inside_xbc(self):
        _, controls, codes = program(['vs', 'ps'])
        data = bytearray(0x70) + controls[0] + codes[0]
        data[:4] = bytes.fromhex('91688619')
        struct.pack_into('<I', data, 0x44, len(data))
        packed = zlib.compress(data, level=0)
        wrapper = struct.pack('<4s4I28s', b'xbc1', 1, len(data), len(packed), 0, b'effect') + packed
        out = []; split.monolith_shaders(wrapper, '/effect', out)
        self.assertEqual([(s, c, k) for _, s, c, k in out], [('vs', controls[0], codes[0])])

    def test_effect_cmp_zlib_nested_inside_xbc(self):
        data, controls, codes = program(['vs', 'ps'])
        packed = zlib.compress(data, level=0)
        cmp = struct.pack('<8s2I', b'cmp\0zlib', len(packed), len(data)) + packed
        packed = zlib.compress(cmp, level=0)
        xbc = struct.pack('<4s4I28s', b'xbc1', 1, len(cmp), len(packed), 0, b'effect') + packed
        out = []; split.monolith_shaders(xbc, '/effect', out)
        self.assertEqual([(s, c, k) for _, s, c, k in out], list(zip(['vs', 'ps'], controls, codes)) * 2)

    def test_effect_cmp_zlib_checks_both_sizes(self):
        packed = zlib.compress(b'test')
        with self.assertRaisesRegex(SystemExit, 'stored/raw sizes'):
            split.monolith_cmp_data(struct.pack('<8s2I', b'cmp\0zlib', len(packed), 5) + packed, 0)

    def test_source_only_hcps_has_no_nvn_binaries(self):
        data = bytearray(program(['vs', 'ps'])[0])
        struct.pack_into('<4I', data, 32, 0, 0, 0, 0)
        self.assertEqual(split.hcps_shaders(data, 0, '/source'), [])

    def test_truncated_glslc_magic_is_not_a_program(self):
        out = []; split.monolith_shaders(bytes.fromhex('91688619'), '/truncated', out)
        self.assertEqual(out, [])

    def test_bad_section_bounds_are_rejected(self):
        data = bytearray(program(['vs', 'ps'])[0])
        struct.pack_into('<I', data, 36, len(data))
        with self.assertRaisesRegex(SystemExit, 'out of bounds'):
            split.hcps_shaders(data, 0, '/test')

    def test_arh_wrapper_is_outside_stored_size(self):
        strings = b'\0.bin\0' + struct.pack('<I', 0)
        nodes = [(-1, -1)] * 98; nodes[0] = (0, -1); nodes[97] = (-1, 0)
        trie = b''.join(struct.pack('<ii', *n) for n in nodes)
        so, no = 48, 48 + len(strings)
        fo = no + len(trie)
        # A non-word-aligned suffix table leaves the last two ID bytes plain.
        mask = bytes.fromhex('12345678')
        enc = lambda b: bytes(x ^ mask[i & 3] for i, x in enumerate(b[:len(b) & ~3])) + b[len(b) & ~3:]
        header = struct.pack('<4s9I8x', b'arh1', len(strings), len(nodes), so, len(strings), no, len(trie), fo, 1, int.from_bytes(mask, 'little') ^ 0xf3f35353)
        data = header + enc(strings) + enc(trie) + struct.pack('<Q4I', 32, 100, 200, 2, 0)
        self.assertEqual(split.arh_entries(data), [('a.bin', 32, 148)])

    # ARH2 index alignment, empty entries and bounded decoding.
    def test_arh2_reads_aligned_bounded_members(self):
        shader, controls, codes = program(['vs', 'ps'])
        packed = zlib.compress(shader)
        wrapped = struct.pack('<4s3I32x', b'xbc1', 1, len(shader), len(packed)) + packed
        # A stored member can still carry XBC1 (expanded size zero). Its
        # compressed bytes are included in disk size, unlike ARH1's wrapper.
        index = struct.pack('<4s3I', b'arh2', 3, 16, 0)
        index += struct.pack('<Q2I', 0x123, 3, 0)
        index += struct.pack('<Q2I', 0x456, 0, 0)
        index += struct.pack('<Q2I', 0x789, len(wrapped), 0)
        with tempfile.TemporaryDirectory() as td:
            arh, ard = Path(td) / 'test.arh', Path(td) / 'test.ard'
            arh.write_bytes(index); ard.write_bytes(b'abc'.ljust(16, b'\0') + wrapped)
            jobs, used = split.arh_jobs([(str(arh), 'test.arh'), (str(ard), 'test.ard')], parts=1)
            self.assertEqual(used, {str(arh), str(ard)})
            self.assertEqual(jobs[0][2][1], [('/#0000000000000123', 0, 3), ('/#0000000000000789', 16, len(wrapped))])
            _, keys, pairs, _ = split.scan_file(jobs[0])
        self.assertEqual(set(keys), {split.skey(c, k) for c, k in zip(controls, codes)})
        self.assertEqual(pairs, {(split.skey(controls[0], codes[0]), split.skey(controls[1], codes[1]))})

    def test_arh2_rejects_bad_index_and_member_bounds(self):
        for data, why in [(b'arh2', 'truncated header'),
                          (struct.pack('<4s3I', b'arh2', 0, 0, 0), 'file alignment'),
                          (struct.pack('<4s3I', b'arh2', 0, 3, 0), 'file alignment'),
                          (struct.pack('<4s3I', b'arh2', 1, 16, 0), 'table out of bounds')]:
            with self.subTest(why=why), self.assertRaisesRegex(SystemExit, why):
                split.arh_entries(data)
        with tempfile.TemporaryDirectory() as td:
            arh, ard = Path(td) / 'test.arh', Path(td) / 'test.ard'
            arh.write_bytes(struct.pack('<4s3IQ2I', b'arh2', 1, 16, 0, 1, 20, 0))
            ard.write_bytes(b'123')
            with self.assertRaisesRegex(SystemExit, 'ARD entry out of bounds'):
                split.arh_jobs([(str(arh), 'test.arh')])


if __name__ == '__main__':
    unittest.main()
