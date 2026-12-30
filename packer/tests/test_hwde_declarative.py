# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Byte-identical parity proof between games/0100AE00096EA000/patches.py and its declarative port."""

import importlib.util
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'packer'))

import docs_patches  # noqa: E402
import nso_match  # noqa: E402

GAME_DIR = REPO / 'games' / '0100AE00096EA000'
PATCHES_PY = GAME_DIR / 'patches.py'
STAGED_TSV = Path(__file__).resolve().parent / 'hwde_patches.tsv'
MAIN_BUILD = '815a2c19d176789688ff33ea875c26c5'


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
        ws = [w & 0xffffffff for w in words]
        self.events.append(('put', off, tuple(ws), why))
        self.puts.append((off, tuple(ws), why))

    @property
    def state(self):
        self.used_state = 1
        return self._state_off


def _load_patches_py():
    spec = importlib.util.spec_from_file_location('hwde_patches_py', PATCHES_PY)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _load_staged_tsv():
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        shutil.copyfile(GAME_DIR / 'game.tsv', tmp / 'game.tsv')
        shutil.copyfile(STAGED_TSV, tmp / 'patches.tsv')
        return nso_match.read_patch_table(str(tmp / 'patches.tsv'))


class HwdeDeclarativeParity(unittest.TestCase):
    def test_staged_tsv_is_lf_only(self):
        raw = STAGED_TSV.read_bytes()
        self.assertNotIn(b'\r', raw)
        self.assertTrue(raw.endswith(b'\n'))

    def test_byte_identical_across_layouts(self):
        py_mod = _load_patches_py()
        tsv_tbl = _load_staged_tsv()

        self.assertEqual(list(py_mod.FRAME_STEP), [MAIN_BUILD])
        self.assertEqual(list(tsv_tbl['FRAME_STEP']), [MAIN_BUILD])

        py_fn = py_mod.FRAME_STEP[MAIN_BUILD]
        tsv_fn = tsv_tbl['FRAME_STEP'][MAIN_BUILD]
        self.assertTrue(tsv_fn.reads_state)

        for base, state_off in (
            (0x2000000, 0x2020000),
            (0x1500000, 0x1520000),
            (0x3000000, 0x0010000),
        ):
            with self.subTest(base=hex(base), state_off=hex(state_off)):
                py_ctx = _MockFsCtx(base, state_off)
                tsv_ctx = _MockFsCtx(base, state_off)
                py_fn(py_ctx)
                tsv_fn(tsv_ctx)

                self.assertEqual(py_ctx.limit_only, 1)
                self.assertEqual(tsv_ctx.limit_only, 1)
                self.assertEqual(tsv_ctx.render_scale, py_ctx.render_scale)
                self.assertEqual(tsv_ctx.used_state, py_ctx.used_state)
                self.assertEqual(tsv_ctx.sites, py_ctx.sites)
                self.assertEqual(tsv_ctx.puts, py_ctx.puts)
                self.assertEqual(tsv_ctx.words, py_ctx.words)
                self.assertEqual(tsv_ctx.events, py_ctx.events)
                self.assertEqual(len(tsv_ctx.words), 136)

    def test_binding_matches_patches_py_and_ledger(self):
        py_mod = _load_patches_py()
        tsv_tbl = _load_staged_tsv()
        ledger_keys = {(t, w) for t, w, _ in docs_patches.PATCH_LEDGER}
        self.assertEqual(tsv_tbl['BINDING'], py_mod.BINDING)
        for entry in tsv_tbl['BINDING']:
            self.assertIsNone(docs_patches.binding_error(entry, own=True))
            self.assertIn(('0100AE00096EA000', entry['what']), ledger_keys)


if __name__ == '__main__':
    unittest.main()
