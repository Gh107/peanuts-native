# SPDX-License-Identifier: GPL-3.0-only
"""The section maps of an NCA (crates/archives/src/nx/maps_raw.rs, through the C functions they had) against the C they were ported from."""

import tempfile
import unittest

if __package__:
    from .native_tools import run_native
    from .old_importer import C_SIDE, HOST, needs_c, rust_object
else:
    from native_tools import run_native
    from old_importer import C_SIDE, HOST, needs_c, rust_object


class TestNxMapsOldC(unittest.TestCase):
    def test_same_entries_and_pieces_as_the_old_c(self) -> None:
        needs_c()
        with tempfile.TemporaryDirectory() as tmp:
            run_native(str(HOST / "tests/nx_maps/compare.c"), "-O2", C_SIDE, rust_object(tmp))


if __name__ == "__main__":
    unittest.main()
