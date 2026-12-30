# SPDX-License-Identifier: GPL-3.0-only
"""A movie's Vorbis sound through the host's movie::Decoder with the real stb_vorbis (tests/native/t_movie_vorbis.c): what a Flush, a change of window size and headers of
any length do. The rest of the decoder has its tests beside it (crates/rt-horizon/src/host_os/movie/tests.rs)."""

import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, c_host_lib
else:
    from native_tools import HOST_CC, ROOT, c_host_lib


@unittest.skipUnless(HOST_CC, "no host C compiler installed")
class MovieStreams(unittest.TestCase):
    def test_vorbis(self) -> None:
        lib = c_host_lib("rt-horizon", "c-media")
        with tempfile.TemporaryDirectory() as t:
            exe = Path(t) / "vorbis"
            defines = [f"-DSTB_VORBIS_NO_{part}" for part in ("STDIO", "PULLDATA_API", "INTEGER_CONVERSION")]  # as app/host/CMakeLists.txt
            # the other decoders' libraries are not linked: nothing here reaches them
            subprocess.run([HOST_CC, "-std=gnu11", "-w", "-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined", *defines,
                            ROOT / "tests/native/t_movie_vorbis.c", ROOT / "third_party/stb_vorbis/stb_vorbis.c", lib, "-o", exe,
                            "-Wl,--unresolved-symbols=ignore-all", "-no-pie", "-lpthread", "-ldl", "-lm"], check=True)
            r = subprocess.run([exe], capture_output=True, text=True, errors="replace", timeout=120)
        self.assertEqual(r.returncode, 0, r.stdout[-3000:] + r.stderr[-3000:])


if __name__ == "__main__":
    unittest.main()
