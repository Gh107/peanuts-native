# SPDX-License-Identifier: GPL-3.0-only
"""The flat index of a dump's RomFS (crates/archives/src/nx/flat_raw.rs and table_raw.rs, through the C functions they had) against the C it was ported from."""

import tempfile
import unittest

if __package__:
    from .native_tools import run_native
    from .old_importer import C_SIDE, HOST, IMPORT, needs_c, rust_object
else:
    from native_tools import run_native
    from old_importer import C_SIDE, HOST, IMPORT, needs_c, rust_object


class TestNxFlatOldC(unittest.TestCase):
    def test_same_index_and_lookups_as_the_old_c(self) -> None:
        needs_c()
        with tempfile.TemporaryDirectory() as tmp:
            run_native(str(HOST / "tests/nx_flat/compare.c"), "-O2", "-I", IMPORT, C_SIDE, rust_object(tmp))


if __name__ == "__main__":
    unittest.main()
