# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""What the dirty tracker runs in the fault signal (crates/rt-memory/src/dirty/fault.rs) calls nothing but mprotect, clock_gettime, sched_yield and errno: no
allocator, no lock, no panic, no formatting. Read from the compiled code: every function its two entries reach.

With PN_NXHOST=<the unstripped arm64 libnxhost.so> also from the library the game runs in, with its link-time optimisation and the C hook
(engine/gfx/nvn/nvn_dirty.c on_fault); the Android workflow does that after its build."""
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

try:
    from .native_tools import NDK_CLANG, _ndk_tool
except ImportError:
    from native_tools import NDK_CLANG, _ndk_tool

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


def reached_in(library: Path, entries) -> dict[str, str]:
    """As `reached`, in an arm64 library that has its symbols"""
    def tool(name, *args):
        return subprocess.run([_ndk_tool(NDK_CLANG.parent, name, '.exe'), *args, library], capture_output=True, text=True, check=True).stdout
    # The table of addresses the loader fills in: where, and whose
    slots = {int(at, 16): name for at, name in re.findall(r'^(\w+)\s+\w+\s+R_AARCH64_(?:JUMP_SLOT|GLOB_DAT|ABS64)\s+\w+\s+([\w.$]+)', tool('llvm-readelf', '-rW'), re.M)}
    outside, todo, seen = {}, list(entries), set(entries)
    while todo:
        of = todo.pop()
        body = tool('llvm-objdump', '-d', '--no-show-raw-insn', f'--disassemble-symbols={of}').partition(f'<{of}>:')[2]
        if not body:
            outside[f'{of} (no code)'] = of
        pages, kept, called = {}, {}, set()
        for line in body.splitlines():
            if page := re.search(r'\tadrp\t(x\d+), 0x(\w+)', line):
                pages[page[1]] = int(page[2], 16)
            elif (load := re.search(r'\tldr\t(x\d+), \[(x\d+)(?:, #0x(\w+))?\]', line)) and load[2] in pages:
                kept.setdefault(load[1], set()).add(slots.get(pages[load[2]] + int(load[3] or '0', 16), load[1]))
            # A jump within a function has an offset, <name+0x..>. A call, or a jump out of it, that has one goes to code without a symbol
            if call := re.search(r'\t(bl|b)\t0x\w+ <([\w.$@]+)(\+0x\w+)?>', line):
                if not call[3]:
                    called.add(call[2])
                elif of.startswith('__CortexA53843419_') and call[1] == 'b' and call[2] in seen:
                    pass   # one instruction the linker moved out of a function for a fault of the Cortex-A53, and its way back
                elif call[1] == 'bl' or call[2] != of:
                    outside[call[2] + call[3]] = of
            elif call := re.search(r'\t(?:blr|br)\t(x\d+)', line):
                called |= kept.get(call[1], {call[1]})
        for to in called - {of}:
            if to.endswith('@plt') or to in slots.values() or re.fullmatch(r'x\d+', to):
                outside[to.removesuffix('@plt')] = of
            elif not to.startswith('__aarch64_') and to not in seen:
                seen.add(to)
                todo.append(to)
    return outside


class DirtyFaultPath(unittest.TestCase):
    @unittest.skipUnless(os.environ.get('PN_NXHOST'), 'needs PN_NXHOST')
    def test_only_what_a_signal_handler_may_call_in_the_library(self):
        library = Path(os.environ['PN_NXHOST'])
        self.assertIsNotNone(NDK_CLANG, 'no NDK')
        # ThinLTO can promote the file-local hook and append its module ID.
        symbols = subprocess.run([_ndk_tool(NDK_CLANG.parent, 'llvm-readelf', '.exe'), '-sW', library],
                                 capture_output=True, text=True, check=True).stdout
        hooks = set(re.findall(r'\bFUNC\s+\S+\s+\S+\s+\d+\s+(on_fault(?:\.llvm\.\d+)?)$', symbols, re.M))
        self.assertTrue(hooks, 'no dirty fault hook in the unstripped library')
        outside = reached_in(library, (*hooks, *ENTRIES))
        self.assertIn('sched_yield', outside)
        # The library has an mprotect of its own, which makes the system call and notes the pages (engine/gfx/vk_android/vka_mem.c)
        if outside.get('syscall') == 'mprotect':
            del outside['syscall']
        self.assertEqual({to: of for to, of in outside.items() if to not in ALLOWED}, {})
        # A function beside them does take a lock, and the walk sees it
        self.assertIn('pthread_mutex_lock', reached_in(library, ('pn_mem_dirty_add',)))

    def test_only_what_a_signal_handler_may_call(self):
        if not shutil.which('cargo'):
            self.skipTest('needs cargo')
        with tempfile.TemporaryDirectory() as tmp:
            asm = Path(tmp) / 'rt_memory.s'
            # The crate as in a release, its dependencies as the other tests build them
            as_released = ('opt-level=3', 'overflow-checks=false', 'debug-assertions=false', 'codegen-units=1')
            config = [a for option in as_released for a in ('--config', f'profile.dev.package.rt-memory.{option}')]
            # A Mac's assembly has other names and calls, so there it is the phone's code that is read
            target = ['--target', 'aarch64-linux-android'] if sys.platform == 'darwin' else []
            subprocess.run(['cargo', 'rustc', '-q', '-p', 'rt-memory', '--lib', '--locked', *target, *config, '--', f'--emit=asm={asm}'], cwd=ROOT / 'crates', check=True)
            text = asm.read_text(encoding='utf-8')
        outside = {to: of for to, of in reached(text, ENTRIES).items() if to not in ALLOWED and not to.startswith('__aarch64_')}
        self.assertEqual(outside, {})

    @unittest.skipUnless(NDK_CLANG, 'needs the NDK')
    def test_the_linkers_detour_for_the_cortex_a53_is_not_a_way_out(self):
        # An adrp in the last words of a page, a load, and a load through the adrp's register: --fix-cortex-a53-843419 moves the last one away
        entry = '.globl entry\n.type entry, %function\nentry:\n' + 'nop\n' * (0xff8 // 4) + 'adrp x0, word\nldr x1, [x1]\nldr x0, [x0, :lo12:word]\n{}ret\n.size entry, .-entry\n'
        rest = '.data\n.balign 8\nword: .quad 0\n'
        with tempfile.TemporaryDirectory() as tmp:
            for call, found in (('', set()), ('bl malloc\n', {'malloc'})):
                source, library = Path(tmp) / 'detour.s', Path(tmp) / 'detour.so'
                source.write_text('.text\n.balign 4096\n' + entry.format(call) + rest, encoding='utf-8')
                subprocess.run([NDK_CLANG, '--target=aarch64-linux-android31', '-shared', '-nostdlib', '-Wl,--fix-cortex-a53-843419', source, '-o', library, '-lc'], check=True)
                symbols = subprocess.run([_ndk_tool(NDK_CLANG.parent, 'llvm-nm', '.exe'), library], capture_output=True, text=True, check=True).stdout
                self.assertIn('__CortexA53843419_', symbols)
                self.assertEqual(set(reached_in(library, ('entry',))), found)

    def test_a_way_to_a_panic_is_found(self):
        asm = 'entry:\n\tcallq\t*mprotect@GOTPCREL(%rip)\n\tjmp\t.LBB0_1\n.LBB0_1:\n\tjmp\thelper\nhelper:\n\tcallq\t*core_panicking_panic@GOTPCREL(%rip)\n'
        self.assertEqual(reached(asm, ['entry']), {'mprotect': 'entry', 'core_panicking_panic': 'helper'})
        kept = 'entry:\n\tmovq\tmalloc@GOTPCREL(%rip), %r12\n\tcallq\t*%r12\n\tcallq\t*%rax\n'
        self.assertEqual(reached(kept, ['entry']), {'malloc': 'entry', '%rax': 'entry'})


if __name__ == '__main__':
    unittest.main()
