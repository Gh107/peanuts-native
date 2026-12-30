# SPDX-License-Identifier: GPL-3.0-only
"""The audio renderer's work buffer, command list and mix rules of rt-horizon, and its renderer for an SDK with none, against the C they were ported from
(crates/rt-horizon/tests/old_c)."""

import unittest

if __package__:
    from .native_tools import ROOT, host_hal_lib, run_native
else:
    from native_tools import ROOT, host_hal_lib, run_native


class TestAudrenOldC(unittest.TestCase):
    def compare(self, name: str, *flags: str) -> None:
        # by its full path: run_native looks in tests/native
        run_native(str(ROOT / "crates/rt-horizon/tests/old_c" / name), *(flags or ("-O2",)), f"-I{ROOT / 'engine/include'}",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")

    def test_same_answers_state_and_log_as_the_old_c(self) -> None:
        self.compare("compare_audren.c")

    def test_same_samples_as_the_old_c(self) -> None:
        self.compare("compare_audren_mix.c")

    def test_the_service_answers_and_sounds_as_the_old_c(self) -> None:
        self.compare("compare_audren_svc.c", "-O2", "-fwrapv")   # the old ADPCM sum passes 32 bits

    def test_the_service_under_the_sanitizers(self) -> None:
        # not float-cast-overflow: the old C cast a volume that is not a number to an int16_t
        self.compare("compare_audren_svc.c", "-O1", "-g", "-fwrapv", "-fsanitize=address,undefined", "-fno-sanitize=float-cast-overflow", "-fno-sanitize-recover=undefined")

    def test_the_requests_threads_and_log_as_the_old_c(self) -> None:
        self.compare("compare_audren_service.c")

    def test_the_requests_and_threads_under_the_sanitizers(self) -> None:
        self.compare("compare_audren_service.c", "-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined")


if __name__ == "__main__":
    unittest.main()
