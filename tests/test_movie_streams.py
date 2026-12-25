# SPDX-License-Identifier: GPL-3.0-only
"""A movie's packets through the host as it is: picture sizes, Vorbis headers of any length, the AV1 sequence header (tests/native/t_movie_streams.c, with engine/host/hle_movie.c and hle_movie_av1.c)."""

import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, host_hal_lib

# hle_movie.c's color conversions, NEON code no x86_64 compiler takes: the test has its own
FROM, TO = "// I420 → NV12 (", "// decode one packet into output slot slot"


@unittest.skipUnless(HOST_CC, "no host C compiler installed")
class MovieStreams(unittest.TestCase):
    def test_sizes_pages_and_records(self) -> None:
        lib = host_hal_lib()
        movie = (ROOT / "engine/host/hle_movie.c").read_text(encoding="utf-8")
        at = movie.index("\n" + FROM) + 1
        with tempfile.TemporaryDirectory() as t:
            tmp = Path(t)
            (tmp / "engine/host").mkdir(parents=True)
            (tmp / "engine/host/hle_movie.c").write_text(movie[:at] + movie[movie.index("\n" + TO, at) + 1:], encoding="utf-8")
            (tmp / "arm_neon.h").write_text("", encoding="utf-8")
            shutil.copy(ROOT / "engine/peanuts/profile/game_profile_generic.h", tmp / "game_profile.h")
            include = [tmp, ROOT, *(ROOT / d for d in (
                "engine/host/tests/stub_media", "engine/host", "crates/desktop-host/include", "engine/peanuts/profile", "engine/include", "third_party/libvpx",
                "third_party/libvpx/config", "third_party/stb_vorbis", "third_party/dav1d/include"))]
            subprocess.run([HOST_CC, "-std=gnu11", "-w", "-O1", "-g", "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined", "-D__ANDROID__=1", "-D__aarch64__=1",
                            "-D_GNU_SOURCE", "-include", ROOT / "crates/desktop-host/include/desktop_compat.h", *(f"-I{d}" for d in include),
                            ROOT / "tests/native/t_movie_streams.c", lib, "-o", tmp / "streams", "-lpthread", "-ldl", "-lm"], check=True)
            r = subprocess.run([tmp / "streams"], capture_output=True, text=True, errors="replace", timeout=120)
        self.assertEqual(r.returncode, 0, r.stdout[-3000:] + r.stderr[-3000:])


if __name__ == "__main__":
    unittest.main()
