# SPDX-License-Identifier: GPL-3.0-only
"""The layouts crates/rt-horizon has of dav1d and libvpx, against their headers in third_party (tests/native/t_media_abi.c)."""

import subprocess
import unittest

if __package__:
    from .native_tools import HOST_CC, ROOT
else:
    from native_tools import HOST_CC, ROOT


@unittest.skipUnless(HOST_CC, "no host C compiler installed")
class MediaAbi(unittest.TestCase):
    def test_layouts(self) -> None:
        include = [f"-I{ROOT / 'third_party' / d}" for d in ("dav1d/include", "libvpx", "libvpx/config")]
        subprocess.run([HOST_CC, "-std=gnu11", "-fsyntax-only", "-Wall", "-Werror", *include, ROOT / "tests/native/t_media_abi.c"], check=True)


if __name__ == "__main__":
    unittest.main()
