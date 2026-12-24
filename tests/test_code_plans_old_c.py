# SPDX-License-Identifier: GPL-3.0-only
"""The loader's code plans in rt-memory against the C they were (crates/rt-memory/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native

OLD_C = ROOT / "crates/rt-memory/tests/old_c"


class TestCodePlansOldC(unittest.TestCase):
    def test_same_rows_answers_and_bytes_as_the_old_c(self) -> None:
        # compare_code_plans.c by its full path: run_native looks in tests/native
        run_native(str(OLD_C / "compare_code_plans.c"), "-O2", "-D_GNU_SOURCE", "-I", ROOT / "engine/include",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
