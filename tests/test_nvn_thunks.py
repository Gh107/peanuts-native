# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The thunks of the NVN slots (crates/rt-nvn/src/slots.rs, one assembler loop for each table) in the arm64 library a game runs in: thunk i takes slot i's address,
counts in its first word if it is a counting one, and jumps to its second. With PN_NXHOST=<the unstripped arm64 libnxhost.so>; the Android workflow does that after its build."""
import os
import re
import subprocess
import unittest
from pathlib import Path

try:
    from .native_tools import NDK_CLANG, ROOT, _ndk_tool
except ImportError:
    from native_tools import NDK_CLANG, ROOT, _ndk_tool

NAMES = int(re.search(r'#define PN_NVN_NAMES (\d+)', (ROOT / 'engine/include/pn_nvn.h').read_text(encoding='utf-8'))[1])
SLOT = 16
ENDS = {'pn_nvn_thunks': ['ldr x17, [x16, #0x8]', 'br x17'],
        'pn_nvn_counting_thunks': ['mov x17, #0x1', 'stadd x17, [x16]', 'ldr x17, [x16, #0x8]', 'br x17']}


def slot_address(first: str, second: str) -> int:
    """What the first two instructions put in x16: a page and the offset in it, or what the linker makes of the two when the slot is near"""
    if near := re.fullmatch(r'adr x16, 0x(\w+)', second):
        return int(near[1], 16) if first == 'nop' else -1
    page, rest = re.fullmatch(r'adrp x16, 0x(\w+)', first), re.fullmatch(r'add x16, x16, #0x(\w+)', second)
    return int(page[1], 16) + int(rest[1], 16) if page and rest else -1


class NvnThunks(unittest.TestCase):
    @unittest.skipUnless(os.environ.get('PN_NXHOST'), 'needs PN_NXHOST')
    def test_each_thunk_jumps_through_its_slot(self):
        self.assertIsNotNone(NDK_CLANG, 'no NDK')

        def objdump(*args):
            tool = _ndk_tool(NDK_CLANG.parent, 'llvm-objdump', '.exe')
            return subprocess.run([tool, *args, Path(os.environ['PN_NXHOST'])], capture_output=True, text=True, check=True).stdout
        at = {line.split()[-1]: int(line.split()[0], 16) for line in objdump('-t').splitlines() if line.endswith(('nvn_slot', *(f' {name}' for name in ENDS)))}
        for table, end in ENDS.items():
            size = 4 * (2 + len(end))
            text = objdump('-d', '--no-show-raw-insn', '--mattr=+lse', f'--start-address={at[table]}', f'--stop-address={at[table] + size * NAMES}')
            code = {int(line[1], 16): re.sub(r'\s*(<.*|//.*)$', '', line[2]).replace('\t', ' ').strip() for line in re.finditer(r'(?m)^\s*(\w+):\s+(.*)$', text)}
            for i in range(NAMES):
                first, second, *rest = (code[at[table] + size * i + k] for k in range(0, size, 4))
                self.assertEqual((slot_address(first, second), rest), (at['nvn_slot'] + SLOT * i, end), f'{table} {i}: {first}; {second}')


if __name__ == '__main__':
    unittest.main()
