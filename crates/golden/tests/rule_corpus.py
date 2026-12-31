"""Writes the made-up modules of the rewriter's named rules (packer/nso_match.py PATCH_RULES) as NSO files into the folder named on the command line, for
golden_equivalence.rs, which rewrites each with both rewriters. The modules are those of the Python tests: every image that the tests of a rule hand to its site
search is recorded while they run, so a case added there is compared here too.
  <rule>.nso          the module that has the rule's shape
  <rule>-<nnn>.nso    every other image of the rule's tests, found or refused"""
from pathlib import Path
import struct
import sys
import unittest

REPO = Path(__file__).resolve().parents[3]
sys.path[:0] = [str(REPO / 'packer/tests'), str(REPO / 'packer')]
import test_ue3_gmalloc  # noqa: E402
import test_ue3_task_ring  # noqa: E402
import test_unity_tsb  # noqa: E402
from test_nso import make_nso  # noqa: E402
from test_nso_match import image  # noqa: E402

out = Path(sys.argv[1])
UNITY = b'UnityGfxDeviceWorker\0' + b'2018.4.23f1\0'


def write(name, raw):
    (out / f'{name}.nso').write_bytes(make_nso((raw[:0x1000], raw[0x1000:0x3000], raw[0x3000:])))


def module(code, strings=b''):
    """A module with the words of a test at 0x100"""
    raw = image({0x100: struct.unpack(f'<{len(code) // 4}I', code)})
    raw[0x2800:0x2800 + len(strings)] = strings
    return raw


def recorded(tests):
    """The images the class Sites of a test module searches, each once, in order"""
    seen, search = {}, tests.sites
    def sites(img, *a):
        seen.setdefault(bytes(img))
        return search(img, *a)
    tests.sites = sites
    result = unittest.TestResult()
    unittest.defaultTestLoader.loadTestsFromTestCase(tests.Sites).run(result)
    if not result.wasSuccessful() or not seen: sys.exit(f'{tests.__name__}: {result} {result.errors + result.failures}')
    return list(seen)


write('ue3_gmalloc', test_ue3_gmalloc.gmalloc_module())
for n, raw in enumerate(recorded(test_ue3_gmalloc)): write(f'ue3_gmalloc-{n:03}', raw)
write('ue3_task_ring', test_ue3_task_ring.ring_module())
for n, code in enumerate(recorded(test_ue3_task_ring)): write(f'ue3_task_ring-{n:03}', module(code))
write('unity_tsb', test_unity_tsb.unity_2018_module()[0])
for n, code in enumerate(recorded(test_unity_tsb)):
    if len(code) <= 0x800: write(f'unity_tsb-{n:03}', module(code, UNITY))
# a check whose load is an ldar already, then the last one through the stack with a plain load (test_unity_tsb.py has the two apart)
t = test_unity_tsb
write('unity_tsb-ordered', module(t.img(t.add(8, 19, 0x40), t.stlr(8, 8), t.add(8, 19, 0xD8), t.ldar(8, 8), t.NOP, t.add(9, 19, 0x40), t.stlr(8, 9),
                                        0x7100069F, 0x54000080, 0xF9400BE8, t.ldr(8, 8), t.cbz(8, 2), t.NOP, 0xD65F03C0), UNITY))
