# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Unit tests for scripts/check_c_density.py (made-up diffs; no git)."""

from pathlib import Path
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "scripts"))
import check_c_density as ccd  # noqa: E402


def diff(old: list[str], new: list[str], path: str = "engine/gfx/vk_android/vka_x.c", at: int = 10) -> str:
    return (f"diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -{at},{len(old)} +{at},{len(new)} @@\n"
            + "".join(f"-{l}\n" for l in old) + "".join(f"+{l}\n" for l in new))


class CheckCDensityTest(unittest.TestCase):
    def test_a_block_appended_to_a_line(self) -> None:
        bad = ccd.problems(diff(["    sw_path();"], ["    sw_path(); { char gm[256]; if (pn_guard_leave(1, gm, sizeof gm)) VLOG(\"%s\", gm); }"]))
        self.assertEqual(bad, ["engine/gfx/vk_android/vka_x.c:10: 2 more statement(s) or condition(s) than the line it was (1 -> 3)"])

    def test_a_field_added_to_a_declaration_or_initializer(self) -> None:   # the house style: a list that grows by an entry does nothing more
        old = "typedef struct { const uint8_t *src; uint8_t *dst; size_t pitch; } up_part;"
        self.assertEqual(ccd.problems(diff([old], [old.replace("pitch;", "pitch; int nf;")])), [])
        self.assertEqual(ccd.problems(diff(["    int a, b;"], ["    int a, b, c;"])), [])
        self.assertEqual(ccd.problems(diff(["    *o = (T){.x = 1, .y = 2};"], ["    *o = (T){.x = 1, .y = 2, .z = 3};"])), [])
        self.assertEqual(len(ccd.problems(diff(["    x();"], ["    if (on) x();"]))), 1)   # a condition put on the line

    def test_what_passes(self) -> None:
        cases = [
            (["    r = vka_old_name(a, b);"], ["    r = pn_hal_new_and_much_longer_name_for_the_same_call_in_rust(a, b);"]),   # a call swapped
            (["    int n = 16;"], ["    int n = 32;"]),   # a constant
            (["    x = 1;"], ["    x = 1;", "    y = 2; z = 3;"]),   # new lines: the line ratchet counts them
            (["    f(a);"], ["    f(a); // see b; c; d;"]),   # a comment
            (["    log(\"a\");"], ["    log(\"a; b; { c }\");"]),   # a string
            (["    for (i = 0; i < n; i++) s += i;"], ["    for (i = 0, j = 0; i < n && j < m; i++, j++) s += i;"]),   # a for header
            (["    if (a) return;"], ["    if (a && b) return;"]),
        ]
        for old, new in cases:
            with self.subTest(new=new):
                self.assertEqual(ccd.problems(diff(old, new)), [])

    def test_a_line_that_grew(self) -> None:
        old = "    ok = a && b;"
        new = "    ok = a && b && (TEX_LIVE_BOOL(mem_shadow, 0) || TEX_LIVE_BOOL(mem_lifetime, 0)) && pn_tex_tl_prune_due(total, limit, target, more) && !busy;"
        self.assertEqual(ccd.problems(diff([old], [new])), [f"engine/gfx/vk_android/vka_x.c:10: grew from 12 to {len(ccd.code(new).strip())} characters of code"])

    def test_pairs_by_place_and_line_numbers(self) -> None:
        old = [f"    a{i} = {i};" for i in range(5)]
        new = list(old); new[3] = "    a3 = 3; b3 = 9;"
        self.assertEqual(ccd.problems(diff(old, new, at=100)), ["engine/gfx/vk_android/vka_x.c:103: 1 more statement(s) or condition(s) than the line it was (1 -> 2)"])

    def test_baseline_only_shrinks(self) -> None:
        packed = "    sw_path(); { char gm[256]; f(gm); }"
        rows = [{"path": "engine/a.c", "code": ccd.code_hash(packed), "commit": "abc", "why": "x"}]
        self.assertEqual(ccd.baseline_problems(rows, lambda p: "int x;\n" + packed + "\n"), [])   # still there: known
        for text in ("int x;\n    sw_path();\n    guard_step();\n", None):   # split out, or the file gone
            with self.subTest(text=text):
                self.assertEqual(ccd.baseline_problems(rows, lambda p: text),
                                 ["engine/a.c: the packed line of abc is gone or changed; take its row out of c_density_baseline.json (the list only shrinks)"])
        self.assertEqual(ccd.code_hash("  a;  // note"), ccd.code_hash("a; /* other */"))   # comments and blanks do not count

    def test_a_body_folded_into_a_call_passes(self) -> None:
        old = ["static size_t vl_bytes(int v) {", "    if (v == 1) return 4;", "    if (v == 2) return 8;", "    if (v == 3) return 12;", "    if (v == 4) return 16;",
               "    return 0;", "}"]   # 7 statements become 3
        self.assertEqual(ccd.problems(diff(old, ["static size_t vl_bytes(int v) { return pn_tex_texel_bytes(v); }"])), [])

    def test_initializers_are_no_blocks(self) -> None:
        self.assertEqual(ccd.problems(diff(["    p = q;"], ["    p = (vec){0, 1};"])), [])
        self.assertEqual(ccd.statements("x = (s){.a = 1, .b = {2, 3}};"), 1)

    def test_comment_lines(self) -> None:
        self.assertEqual(ccd.problems(diff([" * see a."], [" * see a; b; c; {d}."])), [])

    def test_hunks(self) -> None:
        d = ("diff --git a/engine/a.c b/engine/a.c\nindex 1..2 100644\n--- a/engine/a.c\n+++ b/engine/a.c\n@@ -3 +3 @@\n---n;\n+--n; m++;\n"
             "\\ No newline at end of file\n"
             "diff --git a/engine/gone.c b/engine/gone.c\ndeleted file mode 100644\n--- a/engine/gone.c\n+++ /dev/null\n@@ -1 +0,0 @@\n-int x;\n"
             "diff --git a/engine/new.c b/engine/new.c\nnew file mode 100644\n--- /dev/null\n+++ b/engine/new.c\n@@ -0,0 +1,2 @@\n+int y;\n+int z; int w;\n")
        self.assertEqual(list(ccd.hunks(d)), [("engine/a.c", ["--n;"], [(3, "--n; m++;")]), ("engine/new.c", [], [(1, "int y;"), (2, "int z; int w;")])])
        self.assertEqual(ccd.problems(d), ["engine/a.c:3: 1 more statement(s) or condition(s) than the line it was (1 -> 2)"])   # a new file's lines are new

    def test_generated_abi_header_is_skipped(self) -> None:
        old = [
            "int32_t pn_rg_ub_memo_find(const struct PnRgUbQueue *q,",
            "                             uint64_t addr,",
            "                             uint64_t size,",
            "                             uint32_t seq);",
        ]
        new = ["int32_t pn_rg_ub_memo_find(struct PnRgUbQueue *q, uint64_t addr, uint64_t size, uint32_t seq);"]
        self.assertEqual(ccd.problems(diff(old, new, path="engine/include/pn_rendergraph.h")), [])
        self.assertTrue(ccd.problems(diff(old, new, path="engine/include/pn_rt_env.h")))

    def test_code(self) -> None:
        self.assertEqual(ccd.statements("for (;;) { x(); }"), 2)   # the loop and its call; the header's ';' are not statements
        self.assertEqual(ccd.statements("a = '\\'' ; /* ; */ b++;"), 2)
        self.assertEqual(ccd.skeleton("f(12, x)"), ccd.skeleton("long_name(0x40, y)"))


if __name__ == "__main__":
    unittest.main()
