# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""What the dirty tracker runs in the fault signal (crates/rt-memory/src/dirty/fault.rs) calls nothing but mprotect, clock_gettime, sched_yield and errno: no
allocator, no lock, no panic, no formatting. Read from the compiled code: every function its two entries reach."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
ENTRIES = ('pn_mem_dirty_fault', 'pn_mem_dirty_before_write')
ALLOWED = {'mprotect', 'clock_gettime', 'sched_yield', '__errno_location', '__errno'}


def reached(asm: str, entries) -> dict[str, str]:
    """The names the entries reach outside this assembly, each with the function that calls it"""
    bodies, name = {}, None
    for line in asm.splitlines():
        if label := re.match(r'"?([A-Za-z_$][\w$.]*)"?:', line):
            name = label[1]
            bodies[name] = []
        elif name:
            bodies[name].append(line.split('#')[0] if '\t#' in line else line)
    outside, todo, seen = {}, list(entries), set(entries)
    while todo:
        of = todo.pop()
        # An address the compiler keeps in a register for several calls
        kept = {}
        for line in bodies[of]:
            if load := re.match(r'\s+movq?\s+([\w.$]+)@GOTPCREL\(%rip\), (%\w+)', line):
                kept.setdefault(load[2], set()).add(load[1])
            elif load := re.match(r'\s+ldr\s+(x\d+), \[x\d+, :got_lo12:([\w.$]+)\]', line):
                kept.setdefault(load[1], set()).add(load[2])
        for line in bodies[of]:
            # A call, or a jump that ends a function; jumps within one go to .L labels
            if not (call := re.match(r'\s+(?:callq?|jmpq?|bl|b|blr|br)\s+(\S+)', line)):
                continue
            named = call[1].removeprefix('*').split('@')[0].strip('"')
            for to in kept.get(named, {named}):
                if to.startswith('.L'):
                    continue
                if to not in bodies:
                    outside[to] = of
                elif to not in seen:
                    seen.add(to)
                    todo.append(to)
    return outside


class DirtyFaultPath(unittest.TestCase):
    def test_only_what_a_signal_handler_may_call(self):
        if not shutil.which('cargo'):
            self.skipTest('needs cargo')
        with tempfile.TemporaryDirectory() as tmp:
            asm = Path(tmp) / 'rt_memory.s'
            # The crate as in a release, its dependencies as the other tests build them
            as_released = ('opt-level=3', 'overflow-checks=false', 'debug-assertions=false', 'codegen-units=1')
            config = [a for option in as_released for a in ('--config', f'profile.dev.package.rt-memory.{option}')]
            subprocess.run(['cargo', 'rustc', '-q', '-p', 'rt-memory', '--lib', '--locked', *config, '--', f'--emit=asm={asm}'], cwd=ROOT / 'crates', check=True)
            text = asm.read_text(encoding='utf-8')
        outside = {to: of for to, of in reached(text, ENTRIES).items() if to not in ALLOWED and not to.startswith('__aarch64_')}
        self.assertEqual(outside, {})

    def test_a_way_to_a_panic_is_found(self):
        asm = 'entry:\n\tcallq\t*mprotect@GOTPCREL(%rip)\n\tjmp\t.LBB0_1\n.LBB0_1:\n\tjmp\thelper\nhelper:\n\tcallq\t*core_panicking_panic@GOTPCREL(%rip)\n'
        self.assertEqual(reached(asm, ['entry']), {'mprotect': 'entry', 'core_panicking_panic': 'helper'})
        kept = 'entry:\n\tmovq\tmalloc@GOTPCREL(%rip), %r12\n\tcallq\t*%r12\n\tcallq\t*%rax\n'
        self.assertEqual(reached(kept, ['entry']), {'malloc': 'entry', '%rax': 'entry'})


if __name__ == '__main__':
    unittest.main()
