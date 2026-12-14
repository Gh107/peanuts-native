# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Regression tests for packer/romfs.py importing engine/peanuts/nsp_romfs.py."""

import os
import sys
import unittest
from pathlib import Path
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
PACKER = REPO / 'packer'
if str(PACKER) not in sys.path:
    sys.path.insert(0, str(PACKER))

import romfs


class RomfsNspImportTests(unittest.TestCase):
    def test_nsp_resolve_imports_engine_peanuts_nsp_romfs(self) -> None:
        peanuts_dir = str((REPO / 'engine' / 'peanuts').resolve())
        expected_file = (REPO / 'engine' / 'peanuts' / 'nsp_romfs.py').resolve()
        orig_path = list(sys.path)
        orig_mod = sys.modules.pop('nsp_romfs', None)
        try:
            sys.path[:] = [p for p in sys.path if os.path.abspath(p) != peanuts_dir]
            self.assertIsNone(romfs._nsp_resolve('/nonexistent/plain/path'))
            self.assertIn('nsp_romfs', sys.modules)
            mod_file = Path(sys.modules['nsp_romfs'].__file__).resolve()
            self.assertEqual(mod_file, expected_file)
        finally:
            sys.path[:] = orig_path
            if orig_mod is not None:
                sys.modules['nsp_romfs'] = orig_mod

    def test_resolve_routes_nsp_direct_manifest(self) -> None:
        self.assertIsNone(romfs._nsp_resolve('/nonexistent/plain/path'))
        nsp_mod = sys.modules['nsp_romfs']
        sentinel = (object(), 'Data/test.bin')
        with mock.patch.object(nsp_mod, 'resolve', return_value=sentinel) as m_resolve:
            target = '/dummy/dir/nsp-direct.tsv:romfs/Data/test.bin'
            got = romfs._resolve(target)
        self.assertIs(got, sentinel)
        m_resolve.assert_called_once_with(os.path.abspath(target), romfs._fd_ranges)


if __name__ == '__main__':
    unittest.main()
