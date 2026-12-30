# SPDX-License-Identifier: GPL-3.0-only
"""An import killed while it writes the .nup goes on where it was, and the .nup is the same (tests/native/import/t_import_resume.c)."""

import tempfile
import unittest
from pathlib import Path

if __package__:
    from . import old_importer as importer
else:
    import old_importer as importer


class TestImportResume(unittest.TestCase):
    def test_a_killed_import_goes_on_where_it_was(self) -> None:
        importer.needs_c()
        with tempfile.TemporaryDirectory() as t:
            _, lib = importer.new_build()
            exe = importer.c_test(Path(t), "t_import_resume", importer.old_objects(t))
            importer.run_c_test(exe, lib, t)


if __name__ == "__main__":
    unittest.main()
