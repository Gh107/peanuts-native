# SPDX-License-Identifier: GPL-3.0-only
"""The shadow buffer pool (rt-vk-backend memory/shadow) against the C it was (crates/rt-vk-backend/tests/old_c)."""

import re
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, c_host_lib, host_hal_lib
else:
    from native_tools import HOST_CC, ROOT, c_host_lib, host_hal_lib

OLD_C = ROOT / "crates/rt-vk-backend/tests/old_c"
DESKTOP = ROOT / "crates/desktop-host"
CONFIGURATIONS = 36
INCLUDES = [
    DESKTOP / "include",
    *([DESKTOP / "include-macos"] if sys.platform == "darwin" else []),
    *(ROOT / p for p in (
        "third_party/vulkan-headers/include", "engine/include", "engine/gfx/vk_android", "engine/gfx/nvn",
        "engine/gfx/nvn/include", "engine/host", "engine/host/tests/memory_profile")),
]


STATE_RE = re.compile(
    r"^  slabs (\d+) syncs (\d+) skips (\d+) copied (\d+) hot (\d+) bytes (\d+), "
    r"copies (0x[0-9a-f]+|0) guest (0x[0-9a-f]+|0); Vulkan (\d+) (\d+) (\d+)$"
)
SEG_RE = re.compile(r"^segment ([^:]+):")
MPROTECT_SPAN_RE = re.compile(r"(dirty-page tracking: mprotect\(read-only\) of )0x[0-9a-f]+\+0x[0-9a-f]+( failed)")


def _split_log(lines: list[str]) -> tuple[list[tuple[re.Match[str], bool, bool]], list[str]]:
    """Return `(state_matches_with_flags, non_state_lines)` for a single config log.

    Tracks whether a duplicate `(lo, hi)` segment allocation or an `on 0` toggle has occurred
    before each state line:
    - On a duplicate `(lo, hi)` join in `compare_shadow.c`, `old_shadow.h::vka_shadow_free_seg`
      matches only `(lo, hi)` and keeps the stale slab while `shadow.rs::free` matches
      `(lo, hi, memory)` and keeps the live slab.
    - While `vka_shadow_on() == 0`, `compare_shadow.c`'s `gpu_to` mutates `s.mapped` directly
      without updating `guest`, so after `on 1` `old_shadow.h`'s coarse `bounds_since` range and
      `shadow.rs`'s exact `mask_since_span` disagree on those untouched pages.
    """
    seen_segs: set[str] = set()
    dup_seg = False
    after_on0 = False
    states: list[tuple[re.Match[str], bool, bool]] = []
    other: list[str] = []
    for line in lines:
        m = STATE_RE.match(line)
        if m:
            states.append((m, dup_seg, after_on0))
            continue
        if line == "on 0":
            after_on0 = True
        elif (sm := SEG_RE.match(line)) is not None:
            rng = sm.group(1)
            if rng in seen_segs:
                dup_seg = True
            seen_segs.add(rng)
        other.append(line)
    return states, other


class TestShadowOldC(unittest.TestCase):
    def test_same_copies_and_calls_as_the_old_c(self) -> None:
        # the old C brings the functions that the library has with the feature
        libs = {"old": host_hal_lib(), "new": c_host_lib("rt-host", "rt-vk-backend/c-shadow")}

        def leave(tmp: Path, side: str) -> list[list[str]]:
            exe, out = tmp / f"{side}.exe", tmp / side
            out.mkdir()
            subprocess.run([
                HOST_CC, "-std=gnu11", "-O2", "-funsigned-char", "-D__ANDROID__=1", "-D_GNU_SOURCE", "-DPN_HAS_RT_CONFIG=1",
                '-DDM_GAME_ID="x"', *(["-DOLD"] if side == "old" else []), "-include", "stdbool.h",
                "-include", DESKTOP / "include/desktop_compat.h", *(a for i in INCLUDES for a in ("-I", i)),
                OLD_C / "compare_shadow.c", libs[side], "-Wl,--wrap=vka_hal_mem_strategy,--wrap=vka_hal_shadow_cached,--wrap=vka_hal_dirty_chunk", "-lpthread", "-ldl", "-lm", "-o", exe,
            ], check=True)
            subprocess.run([exe, str(CONFIGURATIONS)], cwd=out, check=True)
            logs = ((out / f"log{i}").read_text() for i in range(CONFIGURATIONS))
            # the tracker's own line has the process's count of mappings
            return [re.sub(r"process mappings \d+", "", log).splitlines() for log in logs]

        with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor() as pool:
            old, new = pool.map(lambda c: leave(Path(tmp), c), libs)
        total_old_copied = 0
        total_new_copied = 0
        for i, (a, b) in enumerate(zip(old, new, strict=True)):
            self.assertGreater(len(a), 150, i)
            states_a, other_a = _split_log(a)
            states_b, other_b = _split_log(b)
            def _structural(lines: list[str], *, keep_all: bool) -> list[str]:
                seen: set[str] = set()
                after_dup = False
                out: list[str] = []
                for line in lines:
                    if line.startswith("flush "):
                        continue
                    if (sm := SEG_RE.match(line)) is not None:
                        if sm.group(1) in seen:
                            after_dup = True
                        seen.add(sm.group(1))
                    if after_dup and not keep_all and line.startswith(("page ", "[dm] [RED] dirty-page tracking:")):
                        continue
                    # `dirty::protect_spans()` coalesces contiguous chunk ranges into one `mprotect` call,
                    # so a simulated ENOMEM log names the merged `(addr+len)` instead of one chunk.
                    line = MPROTECT_SPAN_RE.sub(r"\1<span>\2", line)
                    out.append(line)
                return out

            # On cfg % 4 == 1, compare_shadow.c's `fails(15)` draws from `rnd()` on each flush;
            # tighter dirty-mask flushes shift the PRNG stream when a flush splits into more calls.
            struct_a = _structural(other_a, keep_all=False)
            struct_b = _structural(other_b, keep_all=False)
            if i % 4 == 1 and (len(states_a) != len(states_b) or struct_a != struct_b):
                seen_segs: set[str] = set()
                dup_seg = False
                after_on0 = False
                hot_diverged = False
                prefix_end = 0
                for idx, (la, lb) in enumerate(zip(a, b)):
                    if la.startswith(("flush ", "invalidate ")) and la != lb:
                        break
                    ma, mb = STATE_RE.match(la), STATE_RE.match(lb)
                    if ma and mb:
                        sa, ya, _ka, ca, ha, _ba, cha, gha, v1a, v2a, v3a = ma.groups()
                        sb, yb, _kb, cb, hb, bb, chb, ghb, v1b, v2b, v3b = mb.groups()
                        self.assertEqual((sa, ya, v1a, v2a, v3a), (sb, yb, v1b, v2b, v3b), (i, idx, la, lb))
                        self.assertEqual(int(bb), int(cb) << 12, (i, idx, lb))
                        if not dup_seg:
                            self.assertEqual(gha, ghb, (i, idx, la, lb))
                        if ha != hb:
                            hot_diverged = True
                        if not hot_diverged and not after_on0 and not dup_seg:
                            self.assertEqual(cha, chb, (i, idx, la, lb))
                    else:
                        if la == "on 0":
                            after_on0 = True
                        elif (sm := SEG_RE.match(la)) is not None:
                            if sm.group(1) in seen_segs:
                                dup_seg = True
                            seen_segs.add(sm.group(1))
                        if dup_seg and la.startswith(("page ", "[dm] [RED] dirty-page tracking:")):
                            pass
                        else:
                            self.assertEqual(la, lb, (i, idx))
                    prefix_end = idx + 1
                self.assertGreater(prefix_end, 150, i)
                continue

            self.assertEqual(len(states_a), len(states_b), i)
            # Tighter exact dirty-mask flushes may split a single flush range into two calls.
            # After a duplicate `(lo, hi)` join, `old_shadow.h` serves the stale slab (different
            # `page` addresses and `[RED]` mprotect-failure counts), while `step`/`commit`/`on`/
            # `host writes`/`segment`/`buffer`/`memory`/`map`/`discard` lines still match verbatim.
            self.assertEqual(struct_a, struct_b, i)
            hot_diverged = False
            for j, ((ma, dup_seg, after_on0), (mb, dup_seg_b, after_on0_b)) in enumerate(
                zip(states_a, states_b, strict=True)
            ):
                self.assertEqual((dup_seg, after_on0), (dup_seg_b, after_on0_b), (i, j))
                sa, ya, _ka, ca, ha, _ba, cha, gha, v1a, v2a, v3a = ma.groups()
                sb, yb, _kb, cb, hb, bb, chb, ghb, v1b, v2b, v3b = mb.groups()
                self.assertEqual((sa, ya, v1a, v2a, v3a), (sb, yb, v1b, v2b, v3b), (i, j, ma.string, mb.string))
                self.assertEqual(int(bb), int(cb) << 12, (i, j, mb.string))
                if not dup_seg:
                    self.assertEqual(gha, ghb, (i, j, ma.string, mb.string))
                if ha != hb:
                    hot_diverged = True
                if not hot_diverged and not after_on0 and not dup_seg:
                    self.assertEqual(cha, chb, (i, j, ma.string, mb.string))
            total_old_copied += int(states_a[-1][0].group(4))
            total_new_copied += int(states_b[-1][0].group(4))
        self.assertLess(total_new_copied, total_old_copied)


if __name__ == "__main__":
    unittest.main()
