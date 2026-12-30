# SPDX-License-Identifier: GPL-3.0-only
"""The game code taken out of a dump replaces an earlier version's only as a whole, whatever fails on the way (tests/native/import/t_extract_exefs.c)."""

import tempfile
import unittest
from pathlib import Path

if __package__:
    from . import old_importer as importer
else:
    import old_importer as importer


class TestExtractExefs(unittest.TestCase):
    def test_the_earlier_version_stays_until_the_new_one_is_in_place(self) -> None:
        importer.needs_c()
        with tempfile.TemporaryDirectory() as t:
            _, lib = importer.new_build()
            exe = importer.c_test(Path(t), "t_extract_exefs", importer.old_objects(t))
            importer.run_c_test(exe, lib, t)


if __name__ == "__main__":
    unittest.main()
