"""#1336: every library applet stand-in (a take-over whose body calls DM_APPLET) runs on the big host stack.
DM_APPLET logs on entry; on a game thread's small stack (as small as 8 KB, often only its top page committed) that overflowed:
Mario Kart 8 Deluxe crashed in AppendMii at the Mii prompt. A stand-in declared with HLE_FORCE instead of HLE_FORCE_BIG fails here, and so does one of rt-horizon's
host_os that takeovers! names without its big stack stub."""
import re
import unittest
from pathlib import Path

HOST = Path(__file__).resolve().parents[1] / 'engine' / 'host'
HOST_OS = HOST.parents[1] / 'crates/rt-horizon/src/host_os'


def small_stack_applets():
    bad = []
    for f in sorted(HOST.glob('*.c')):
        macro = None
        for n, line in enumerate(f.read_text(encoding='utf-8', errors='replace').splitlines(), 1):
            m = re.match(r'(HLE_FORCE_BIG|HLE_FORCE)\(', line)
            if m:
                macro = (m.group(1), n)
            code = line.split('//', 1)[0]
            if 'DM_APPLET(' in code and '#define' not in code and macro and macro[0] == 'HLE_FORCE':
                bad.append(f'{f.name}:{n} (declared at line {macro[1]})')
    return bad


def rust_applets():
    """The stand-ins of host_os that enter an applet, themselves or through a function of their file: how many, and those registered without their stub"""
    big, bad = 0, []
    for f in sorted(HOST_OS.rglob('*.rs')):
        src = re.sub(r'//.*', '', f.read_text(encoding='utf-8'))
        table = dict.fromkeys(re.findall(r'^    c"\w+" => (\w+),', src, re.M))
        stubs = dict(re.findall(r'^    (\w+) "\w+" (\w+);', src, re.M))
        bodies = {m[1]: m[2] for m in re.finditer(r'\bfn (\w+)(.*?)\n}\n', src, re.S)}
        enter = {n for n, b in bodies.items() if 'Applet::enter(' in b}
        while more := {n for n, b in bodies.items() if n not in enter and any(re.search(rf'\b{e}\(', b) for e in enter)}:
            enter |= more
        big += sum(stubs.get(h) in enter for h in table)
        bad += [f'{f.name}: {h}' for h in table if h in enter]
    return big, bad


class AppletStandIns(unittest.TestCase):
    def test_every_applet_stand_in_is_on_the_big_stack(self):
        self.assertEqual(small_stack_applets(), [], 'declare these with HLE_FORCE_BIG (hle.h)')

    def test_the_scan_sees_the_stand_ins(self):
        n = sum(f.read_text(encoding='utf-8', errors='replace').count('DM_APPLET(') for f in HOST.glob('*.c'))
        self.assertGreater(n, 25, 'the scan found the DM_APPLET stand-ins')

    def test_the_stand_ins_in_rust_too(self):
        big, bad = rust_applets()
        self.assertEqual(bad, [], 'register these through on_big_stack!')
        self.assertGreater(big, 8, 'the scan found the stand-ins of host_os')


if __name__ == '__main__':
    unittest.main()
