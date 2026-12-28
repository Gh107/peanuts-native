"""scripts/check_function_ledger.py: what counts as removed, and what a row must say."""
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / "scripts"))
import check_function_ledger as fl  # noqa: E402

C = """
static int keep(int x) { return x; }
static void prep(void) {
    if (!PSO_CFG_GET(pso_prep, 1)) return;      /* a switch */
    if (hal->mali_stock && x > 3) { }           /* a driver */
    if (x > 3) { }                              /* plain logic: no row */
    if (!strcmp(key, "DM_FPS_LIMIT")) { }       /* a switch by its name in a string */
    log("if (getenv(x))");                      /* an if in a string is no branch */
    switch (vendor) { case VENDOR_QCOM: break; }
}
#ifdef DM_VK_TRACE
static void trace(void) { }
#endif
"""

CPP = """
namespace pn { namespace {
int helper(int a) { return a; }
} }
extern "C" void pn_entry(void) { }
"""


def defs(table):
    """definers from {name: (files before, files after)}"""
    return lambda name, now: set(table.get(name, (set(), set()))[1 if now else 0])


class Items(unittest.TestCase):
    def test_functions_and_decision_branches(self):
        names, count, shown = fl.items(C)
        self.assertEqual(names, {"keep", "prep", "trace"})
        conds = set(shown.values())
        self.assertIn("if (!PSO_CFG_GET(pso_prep, 1))", conds)
        self.assertIn("if (hal->mali_stock && x > 3)", conds)
        self.assertIn('if (!strcmp(key, "DM_FPS_LIMIT"))', conds)
        self.assertIn("#ifdef DM_VK_TRACE", conds)
        self.assertIn("case VENDOR_QCOM:", conds)
        self.assertNotIn("if (x > 3)", conds)
        self.assertFalse(any("getenv(x)" in c for c in conds))
        self.assertEqual({f for (_, f), c in shown.items() if c.startswith("if")}, {"prep"})

    def test_functions_in_namespaces(self):
        self.assertEqual(fl.items(CPP)[0], {"helper", "pn_entry"})

    def test_a_condition_is_the_same_without_whitespace_or_else(self):
        self.assertEqual(fl.key("else if (hal->x&&y)"), fl.key("if(hal->x && y)"))


class Removals(unittest.TestCase):
    def test_a_function_gone_from_c_is_removed(self):
        got = fl.removals({"a.c": "void f(void) { }\nvoid g(void) { }\n"}, {"a.c": "void g(void) { }\n"}, defs({}))
        self.assertEqual(got, {"a.c": [("function", "f", "")]})

    def test_a_function_moved_to_another_c_file_is_not(self):
        got = fl.removals({"a.c": "void f(void) { }\n"}, {"a.c": ""}, defs({"f": ({"a.c"}, {"b.c"})}))
        self.assertEqual(got, {})

    def test_a_static_copy_that_was_already_elsewhere_does_not_hide_it(self):
        got = fl.removals({"a.c": "static void f(void) { }\n"}, {"a.c": ""}, defs({"f": ({"a.c", "b.c"}, {"b.c"})}))
        self.assertEqual(got, {"a.c": [("function", "f", "")]})

    def test_branches_count_and_may_move_between_changed_files(self):
        two = "void f(void) {\n if (getenv(\"A\")) a();\n if (getenv(\"A\")) b();\n}\n"
        one = "void f(void) {\n if (getenv(\"A\")) a();\n}\n"
        self.assertEqual(fl.removals({"a.c": two}, {"a.c": one}, defs({})),
                         {"a.c": [("branch", 'if (getenv("A"))', "f")]})
        moved = fl.removals({"a.c": one, "hal.c": "void h(void) { }\n"}, {"a.c": "void f(void) { }\n", "hal.c": "void h(void) {\n if (getenv(\"A\")) a();\n}\n"}, defs({}))
        self.assertEqual(moved, {})

    def test_a_branch_is_filed_under_the_function_it_left(self):
        both = 'void fa(void) {\n if (getenv("A")) a();\n}\nvoid fb(void) {\n if (getenv("A")) b();\n}\n'
        only_a = 'void fa(void) {\n if (getenv("A")) a();\n}\nvoid fb(void) {\n b();\n}\n'
        none = 'void fa(void) {\n a();\n}\nvoid fb(void) {\n b();\n}\n'
        self.assertEqual(fl.removals({"a.c": both}, {"a.c": only_a}, defs({})), {"a.c": [("branch", 'if (getenv("A"))', "fb")]})
        self.assertEqual(fl.removals({"a.c": both}, {"a.c": none}, defs({})),
                         {"a.c": [("branch", 'if (getenv("A"))', "fa"), ("branch", 'if (getenv("A"))', "fb")]})
        moved = 'void fa(void) {\n a();\n}\nvoid fb(void) {\n if (getenv("A")) a();\n if (getenv("A")) b();\n}\n'
        self.assertEqual(fl.removals({"a.c": both}, {"a.c": moved}, defs({})), {})

    def test_a_parenthesis_in_a_string_does_not_end_the_condition(self):
        names, count, shown = fl.items('void f(void) {\n if (c == \')\' || hal->x) y();\n}\n')
        self.assertIn("if (c == ')' || hal->x)", shown.values())

    def test_a_reformatted_condition_is_not_removed(self):
        old = "void f(void) {\n  if (hal->a && b) x();\n}\n"
        new = "void f(void) {\n  if (hal->a&&b)\n    x();\n}\n"
        self.assertEqual(fl.removals({"a.c": old}, {"a.c": new}, defs({})), {})


class Rows(unittest.TestCase):
    def row(self, **kw):
        r = dict.fromkeys(fl.COLUMNS, "")
        r.update(kind="function", name="f", commit="abc1234567")
        r.update(kw)
        return r

    def test_open_only_in_the_backfill(self):
        self.assertEqual(fl.row_problems("a.c", self.row(fate="open"), {"abc1234567ffff"}), [])
        self.assertEqual(len(fl.row_problems("a.c", self.row(fate="open"), set())), 1)
        self.assertEqual(len(fl.row_problems("a.c", self.row(fate="open", commit="a"), {"abc1234567ffff"})), 1)

    def test_gone_needs_a_reason(self):
        self.assertEqual(fl.row_problems("a.c", self.row(fate="gone", why="dead: no caller since x"), set()), [])
        self.assertEqual(fl.row_problems("a.c", self.row(fate="gone", why="replaced by rt-pso"), set()), [])
        self.assertEqual(len(fl.row_problems("a.c", self.row(fate="gone", why="cleanup"), set())), 1)

    def test_native_tests_require_a_real_entry_point(self):
        for path in ("engine/host/tests/t_save_sync.c", "engine/peanuts/rt/test/nup_test.cpp",
                     "engine/peanuts/import/tests/nsp_test.c"):
            with self.subTest(path=path):
                self.assertIsNone(fl.target_ok(path + "::main", "test"))
                self.assertIsNotNone(fl.target_ok(path + "::helper", "test"))
                self.assertIsNotNone(fl.target_ok(path + "::main", "fn"))
        self.assertIsNotNone(fl.target_ok("engine/host/main.c::main", "test"))

    def test_moved_needs_a_rust_function_and_a_test_that_exist(self):
        bad = self.row(fate="moved", where="scripts/check_function_ledger.py::main", test="tests/test_function_ledger.py::Rows.test_x")
        self.assertEqual(len(fl.row_problems("a.c", bad, set())), 2)   # where is no Rust under crates/, the test does not exist
        self.assertIsNone(fl.target_ok("tests/test_function_ledger.py::Rows.test_gone_needs_a_reason", "test"))
        self.assertIsNotNone(fl.target_ok("crates/none.rs::f", "fn"))

    def test_against_the_base(self):
        filled = self.row(fate="gone", why="dead: x")
        opened = self.row(fate="open")
        other = self.row(name="g", fate="open")
        self.assertEqual(fl.base_problems({"a.c": [filled]}, {"a.c": [filled]}, False), [])
        self.assertEqual(len(fl.base_problems({"a.c": [filled]}, {"a.c": []}, False)), 1)          # a row went
        self.assertEqual(len(fl.base_problems({"a.c": [filled]}, {"a.c": [opened]}, False)), 1)    # reopened
        self.assertEqual(len(fl.base_problems({}, {"a.c": [other]}, False)), 1)                    # new and open
        self.assertEqual(fl.base_problems({}, {"a.c": [other]}, True), [])                         # ... with BACKFILL changed

    def test_the_tree_is_clean(self):
        self.assertEqual(fl.check(None), [])


if __name__ == "__main__":
    unittest.main()
