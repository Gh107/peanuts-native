# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Golden parity verification for games/0100AE00096EA000/patches.tsv (declarative step_limit_only port)."""

from pathlib import Path
import sys
import unittest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'packer'))

import docs_patches  # noqa: E402
import nso_match  # noqa: E402

GAME_DIR = REPO / 'games' / '0100AE00096EA000'
PATCHES_PY = GAME_DIR / 'patches.py'
PATCHES_TSV = GAME_DIR / 'patches.tsv'
MAIN_BUILD = '815a2c19d176789688ff33ea875c26c5'

EXPECTED_BINDING = [
    {
        'what': 'Hyrule Warriors: Definitive Edition menu timing',
        'now': 'build',
        'goal': 'build',
        'purpose': 'frame rate',
        'why': 'the UI routines are specific to the reviewed 1.0.1 executable',
    }
]

EXPECTED_SITES = [
    (0x33e680, 'f30300aa'),
    (0x33e70c, '686a68b8'),
    (0x33ee3c, '68d668b9'),
    (0x33ed0c, '090140b9'),
    (0x5d5b30, 'e80f1dfc'),
    (0x2a0dd8, '08050011'),
    (0x2a3b0c, '64ca42bd'),
    (0x2a3f90, '64ca42bd'),
]

EXPECTED_EMIT_COUNTS = (0, 4, 47, 56, 71, 103, 126, 131)

# Captured from games/0100AE00096EA000/patches.py at (0x2000000, 0x2020000) before deletion.
EXPECTED_PUTS_NORMAL = [
    (0x33e680, (0x14730660,), 'pause menu: initialize the opening scheduler scratch'),
    (0x33e70c, (0x14730641,), 'pause menu: schedule opening events on a 60 Hz timeline'),
    (0x33ee3c, (0x147304a0,), 'pause menu: dispatch every due opening event in order'),
    (0x33ed0c, (0x147304f5,), 'pause menu: carry the fractional opening time across updates'),
    (0x5d5b30, (0x1468a97b,), 'shared layout animation: normalize the one-frame step'),
    (0x2a0dd8, (0x14757cf1,), 'Adventure map: advance the cursor by fractional 60 Hz ticks'),
    (0x2a3b0c, (0x147571bb,), 'Adventure map: compare elapsed and duration in the same units'),
    (0x2a3f90, (0x1475709f,), 'Adventure map: compare elapsed and duration in the same units'),
]

EXPECTED_WORDS_NORMAL = [
    0xaa0003f3, 0x12800010, 0xb90003f0, 0x178cf99e,
    0xb8686a68, 0x7100011f, 0x5400004a, 0x178cf9bd,
    0x90000110, 0xb9400210, 0x7100521f, 0x54000061,
    0x52800250, 0x1400000e, 0x71007a1f, 0x54000061,
    0x52800190, 0x1400000a, 0x7100a21f, 0x54000061,
    0x52800130, 0x14000006, 0x7100b61f, 0x54000061,
    0x52800110, 0x14000002, 0x528000d0, 0xb9000ff0,
    0x35000048, 0x52a00188, 0xb90003e8, 0x53107d11,
    0x7100323f, 0x5400004a, 0x178cfb12, 0x53003d08,
    0xb968d670, 0x6b10051f, 0x5400004a, 0x14000003,
    0xb90003e8, 0x178cfb0b, 0x11000910, 0x51003231,
    0x2a114210, 0xb90003f0, 0x178cf996, 0xb968d668,
    0x7100051f, 0x5400004c, 0x178cfb5e, 0xb94003e8,
    0x7100011f, 0x5400004a, 0x178cfafe, 0x17ffffe7,
    0xb9400109, 0xb94003f1, 0x7100023f, 0x5400004a,
    0x178cfb08, 0xb968ce70, 0x7100061f, 0x54000040,
    0x14000004, 0xb9400ff0, 0x0b104229, 0x178cfb06,
    0x53003e29, 0x51000929, 0x178cfafe, 0x1e260010,
    0x52a7f011, 0x6b11021f, 0x54000361, 0x90000110,
    0xb9400210, 0x7100521f, 0x540000a1, 0x52800011,
    0x72a80811, 0x1e270220, 0x14000013, 0x71007a1f,
    0x540000a1, 0x52800011, 0x72a80011, 0x1e270220,
    0x1400000d, 0x7100a21f, 0x540000a1, 0x52800011,
    0x72a7f811, 0x1e270220, 0x14000007, 0x7100b61f,
    0x540000a1, 0x52955571, 0x72a7f551, 0x1e270220,
    0x14000001, 0xfc1d0fe8, 0x17975667, 0x90000110,
    0xb9400210, 0x7100521f, 0x54000061, 0x52800250,
    0x1400000e, 0x71007a1f, 0x54000061, 0x52800190,
    0x1400000a, 0x7100a21f, 0x54000061, 0x52800130,
    0x14000006, 0x7100b61f, 0x54000061, 0x52800110,
    0x14000002, 0x528000d0, 0x0b100108, 0x0b090529,
    0x531f7929, 0x178a82fa, 0xb942ca70, 0x0b100610,
    0x531f7a10, 0x1e270204, 0x178a8e42, 0xb942ca70,
    0x0b100610, 0x531f7a10, 0x1e270204, 0x178a8f5e,
]

# Captured from games/0100AE00096EA000/patches.py at (0x3000000, 0x0010000) before deletion (negative ADRP delta).
EXPECTED_PUTS_NEG_ADRP = [
    (0x33e680, (0x14b30660,), 'pause menu: initialize the opening scheduler scratch'),
    (0x33e70c, (0x14b30641,), 'pause menu: schedule opening events on a 60 Hz timeline'),
    (0x33ee3c, (0x14b304a0,), 'pause menu: dispatch every due opening event in order'),
    (0x33ed0c, (0x14b304f5,), 'pause menu: carry the fractional opening time across updates'),
    (0x5d5b30, (0x14a8a97b,), 'shared layout animation: normalize the one-frame step'),
    (0x2a0dd8, (0x14b57cf1,), 'Adventure map: advance the cursor by fractional 60 Hz ticks'),
    (0x2a3b0c, (0x14b571bb,), 'Adventure map: compare elapsed and duration in the same units'),
    (0x2a3f90, (0x14b5709f,), 'Adventure map: compare elapsed and duration in the same units'),
]

EXPECTED_WORDS_NEG_ADRP = [
    0xaa0003f3, 0x12800010, 0xb90003f0, 0x174cf99e,
    0xb8686a68, 0x7100011f, 0x5400004a, 0x174cf9bd,
    0x90fe8090, 0xb9400210, 0x7100521f, 0x54000061,
    0x52800250, 0x1400000e, 0x71007a1f, 0x54000061,
    0x52800190, 0x1400000a, 0x7100a21f, 0x54000061,
    0x52800130, 0x14000006, 0x7100b61f, 0x54000061,
    0x52800110, 0x14000002, 0x528000d0, 0xb9000ff0,
    0x35000048, 0x52a00188, 0xb90003e8, 0x53107d11,
    0x7100323f, 0x5400004a, 0x174cfb12, 0x53003d08,
    0xb968d670, 0x6b10051f, 0x5400004a, 0x14000003,
    0xb90003e8, 0x174cfb0b, 0x11000910, 0x51003231,
    0x2a114210, 0xb90003f0, 0x174cf996, 0xb968d668,
    0x7100051f, 0x5400004c, 0x174cfb5e, 0xb94003e8,
    0x7100011f, 0x5400004a, 0x174cfafe, 0x17ffffe7,
    0xb9400109, 0xb94003f1, 0x7100023f, 0x5400004a,
    0x174cfb08, 0xb968ce70, 0x7100061f, 0x54000040,
    0x14000004, 0xb9400ff0, 0x0b104229, 0x174cfb06,
    0x53003e29, 0x51000929, 0x174cfafe, 0x1e260010,
    0x52a7f011, 0x6b11021f, 0x54000361, 0x90fe8090,
    0xb9400210, 0x7100521f, 0x540000a1, 0x52800011,
    0x72a80811, 0x1e270220, 0x14000013, 0x71007a1f,
    0x540000a1, 0x52800011, 0x72a80011, 0x1e270220,
    0x1400000d, 0x7100a21f, 0x540000a1, 0x52800011,
    0x72a7f811, 0x1e270220, 0x14000007, 0x7100b61f,
    0x540000a1, 0x52955571, 0x72a7f551, 0x1e270220,
    0x14000001, 0xfc1d0fe8, 0x17575667, 0x90fe8090,
    0xb9400210, 0x7100521f, 0x54000061, 0x52800250,
    0x1400000e, 0x71007a1f, 0x54000061, 0x52800190,
    0x1400000a, 0x7100a21f, 0x54000061, 0x52800130,
    0x14000006, 0x7100b61f, 0x54000061, 0x52800110,
    0x14000002, 0x528000d0, 0x0b100108, 0x0b090529,
    0x531f7929, 0x174a82fa, 0xb942ca70, 0x0b100610,
    0x531f7a10, 0x1e270204, 0x174a8e42, 0xb942ca70,
    0x0b100610, 0x531f7a10, 0x1e270204, 0x174a8f5e,
]


class _MockFsCtx:
    def __init__(self, base, state_off):
        self._base = base
        self._state_off = state_off
        self.events = []
        self.words = []
        self.sites = []
        self.puts = []
        self.render_scale = 0
        self.oot_patches = 0
        self.limit_only = 0
        self.used_state = 0

    def here(self):
        return self._base + 4 * len(self.words)

    def emit(self, word):
        w = word & 0xffffffff
        self.events.append(('emit', len(self.words), w))
        self.words.append(w)

    def site(self, off, orig):
        self.events.append(('site', off, orig))
        self.sites.append((off, orig))

    def put(self, off, words, why):
        ws = tuple(w & 0xffffffff for w in words)
        self.events.append(('put', off, ws, why))
        self.puts.append((off, ws, why))

    @property
    def state(self):
        self.used_state = 1
        return self._state_off


class HwdeDeclarativeParity(unittest.TestCase):
    def test_patches_py_removed_and_tsv_lf_only(self):
        self.assertFalse(PATCHES_PY.exists(), 'games/0100AE00096EA000/patches.py must be removed')
        raw = PATCHES_TSV.read_bytes()
        self.assertNotIn(b'\r', raw)
        self.assertTrue(raw.endswith(b'\n'))

    def test_golden_stream_and_event_order(self):
        tbl = nso_match.read_patch_table(str(PATCHES_TSV))
        self.assertEqual(list(tbl['FRAME_STEP']), [MAIN_BUILD])

        fn = tbl['FRAME_STEP'][MAIN_BUILD]
        self.assertTrue(fn.reads_state)

        for base, state_off, expected_puts, expected_words in (
            (0x2000000, 0x2020000, EXPECTED_PUTS_NORMAL, EXPECTED_WORDS_NORMAL),
            (0x3000000, 0x0010000, EXPECTED_PUTS_NEG_ADRP, EXPECTED_WORDS_NEG_ADRP),
        ):
            with self.subTest(base=hex(base), state_off=hex(state_off)):
                ctx = _MockFsCtx(base, state_off)
                fn(ctx)

                self.assertEqual(ctx.limit_only, 1)
                self.assertEqual(ctx.render_scale, 0)
                self.assertEqual(ctx.used_state, 1)
                self.assertEqual(ctx.sites, EXPECTED_SITES)
                self.assertEqual(ctx.puts, expected_puts)
                self.assertEqual(ctx.words, expected_words)
                self.assertEqual(len(ctx.words), 136)

                expected_positions = [2 * k + emit_idx for k, emit_idx in enumerate(EXPECTED_EMIT_COUNTS)]
                site_positions = [i for i, ev in enumerate(ctx.events) if ev[0] == 'site']
                self.assertEqual(site_positions, expected_positions)
                for idx in site_positions:
                    self.assertEqual(ctx.events[idx + 1][0], 'put')
                    self.assertEqual(ctx.events[idx + 1][1], ctx.events[idx][1])

    def test_binding_matches_golden_and_ledger(self):
        tbl = nso_match.read_patch_table(str(PATCHES_TSV))
        ledger_keys = {(t, w) for t, w, _ in docs_patches.PATCH_LEDGER}
        self.assertEqual(tbl['BINDING'], EXPECTED_BINDING)
        for entry in tbl['BINDING']:
            self.assertIsNone(docs_patches.binding_error(entry, own=True))
            self.assertIn(('0100AE00096EA000', entry['what']), ledger_keys)


if __name__ == '__main__':
    unittest.main()
