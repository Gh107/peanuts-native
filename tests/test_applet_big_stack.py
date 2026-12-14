"""PEANUTS (#1336): every library applet stand-in (a take-over whose body calls DM_APPLET) runs on the big host stack.
DM_APPLET logs on entry; on a game thread's small stack (as small as 8 KB, often only its top page committed) that overflowed:
Mario Kart 8 Deluxe crashed in AppendMii at the Mii prompt. A stand-in declared with HLE_FORCE instead of HLE_FORCE_BIG fails here."""
import re
import unittest
from pathlib import Path

HOST = Path(__file__).resolve().parents[1] / 'engine' / 'host'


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


class AppletStandIns(unittest.TestCase):
    def test_every_applet_stand_in_is_on_the_big_stack(self):
        self.assertEqual(small_stack_applets(), [], 'declare these with HLE_FORCE_BIG (hle.h)')

    def test_the_scan_sees_the_stand_ins(self):
        n = sum(f.read_text(encoding='utf-8', errors='replace').count('DM_APPLET(') for f in HOST.glob('*.c'))
        self.assertGreater(n, 40, 'the scan found the DM_APPLET stand-ins')


if __name__ == '__main__':
    unittest.main()
