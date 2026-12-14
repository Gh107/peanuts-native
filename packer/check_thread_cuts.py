#!/usr/bin/env python3
"""Replay registered threading cuts against the user's original NSOs.

Usage: python3 packer/check_thread_cuts.py [--original] <main NSO>...
Requires lz4 and unicorn. No game bytes are stored here or written to disk.

Each NSO is matched by its build ID to the profile whose registered cuts name it
(games/<title ID>/patches.tsv or patches.py) among the profiles with a replay
scenario, games/<title ID>/thread_cuts.py. The scenario is the game's own
knowledge (its functions and the order a race needs); this file is the
generic replay: load the NSO, check and apply the registered cuts, relocate,
call a function. The default checks the negative controls and the registered
fixes; --original asserts the original programs are safe and deliberately fails
on the bugs. A scenario defines check(rt, path, original) -> bool, rt being
this module (Replay, BASE, STATE, STACK, STOP and the unicorn names it needs).

This is a controlled instruction replay, not a guest scheduler or a gameplay
test.
"""
import argparse
import ast
import importlib.util
from pathlib import Path
import struct
import types

from unicorn import Uc, UcError, UC_ARCH_ARM64, UC_MODE_ARM, UC_HOOK_CODE   # noqa: F401 (UcError, UC_HOOK_CODE: for the scenarios)
from unicorn.arm64_const import UC_ARM64_REG_X0, UC_ARM64_REG_X1, UC_ARM64_REG_X22, UC_ARM64_REG_SP, UC_ARM64_REG_LR, UC_ARM64_REG_PC   # noqa: F401

from nso2elf import load

BASE, STATE, STACK, STOP = 0x10000000, 0x40000000, 0x50000000, 0x60000000
GAMES = Path(__file__).resolve().parents[1] / 'games'
SCENARIO = 'thread_cuts.py'


def registered_cuts(game_dir):
    """The profile's CUTS, {build: [(offset, before, after, why)]}: its patches.tsv rows when it has one (nso_match.py read_patch_table, as patch_nso.py
    reads them), else the CUTS literal of its patches.py, read without running the file"""
    game_dir = Path(game_dir)
    tsv = game_dir / 'patches.tsv'
    if tsv.is_file():
        from nso_match import read_patch_table
        return read_patch_table(str(tsv)).get('CUTS', {})
    py = game_dir / 'patches.py'
    if not py.is_file():
        return {}
    for node in ast.parse(py.read_text(encoding='utf-8')).body:
        if isinstance(node, ast.Assign) and any(isinstance(t, ast.Name) and t.id == 'CUTS' for t in node.targets):
            return ast.literal_eval(node.value)
    return {}


def scenarios(games=GAMES):
    """[(title ID, profile folder)] of every profile with a replay scenario"""
    return [(d.name, d) for d in sorted(Path(games).iterdir()) if (d / SCENARIO).is_file()]


def build_of(path):
    return load(path)[3][:16].hex()


def profile_for(build, games=GAMES):
    """The (title ID, profile folder, its cuts) whose registered cuts name build, among the profiles with a scenario"""
    found = [(t, d, c) for t, d in scenarios(games) for c in [registered_cuts(d)] if build in c]
    if len(found) != 1:
        raise ValueError(f'main build {build}: ' + ('no profile with a replay scenario registers cuts for it' if not found else
                                                    'registered by several profiles: ' + ', '.join(t for t, _, _ in found)))
    return found[0]


def load_scenario(game_dir):
    spec = importlib.util.spec_from_file_location('thread_cuts_' + Path(game_dir).name, Path(game_dir) / SCENARIO)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class Replay:
    def __init__(self, path, game, patched):
        img, _, bss, bid = load(path)
        registered = registered_cuts(GAMES / game)
        build = bid[:16].hex()
        if build not in registered:
            raise ValueError(f'{path}: unregistered {game} main build {build}')
        self.vm = Uc(UC_ARCH_ARM64, UC_MODE_ARM)
        self.vm.mem_map(BASE, (len(img) + bss + 0xfff) & ~0xfff)
        self.vm.mem_write(BASE, img)
        for off, before, after, _ in registered[build]:
            old = bytes.fromhex(before)
            if img[off:off + len(old)] != old:
                raise ValueError(f'{path}: original instructions differ at {off:#x}')
            if patched:
                self.vm.mem_write(BASE + off, bytes.fromhex(after))
        # Relocate the original vtables, including the completion destructor.
        mod = struct.unpack_from('<I', img, 4)[0]
        dyn = mod + struct.unpack_from('<i', img, mod + 4)[0]
        tags = {}
        while True:
            tag, value = struct.unpack_from('<qQ', img, dyn)
            dyn += 16
            if not tag:
                break
            tags[tag] = value
        for off in range(tags[7], tags[7] + tags[8], 24):
            addr, info, addend = struct.unpack_from('<QQq', img, off)
            if info & 0xffffffff == 1027:  # R_AARCH64_RELATIVE
                self.put(BASE + addr, BASE + addend)
        for addr in (STATE, STACK, STOP):
            self.vm.mem_map(addr, 0x10000)

    def put(self, addr, value):
        self.vm.mem_write(addr, struct.pack('<Q', value))

    def get(self, addr):
        return struct.unpack('<Q', self.vm.mem_read(addr, 8))[0]

    def call(self, off, arg):
        self.vm.reg_write(UC_ARM64_REG_X0, arg)
        self.vm.reg_write(UC_ARM64_REG_LR, STOP)
        self.vm.reg_write(UC_ARM64_REG_SP, STACK + 0xfff0)
        self.vm.emu_start(BASE + off, STOP, count=1000)
        if self.vm.reg_read(UC_ARM64_REG_PC) != STOP:
            raise AssertionError(f'instruction budget exhausted at {off:#x}')


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('mains', type=Path, nargs='+', help="a game's main NSO (its profile is found by the build ID)")
    ap.add_argument('--original', action='store_true')
    args = ap.parse_args(argv)
    rt = types.SimpleNamespace(**{k: v for k, v in globals().items() if not k.startswith('__')})   # this module's names, for the scenarios
    ok = True
    for path in args.mains:
        game, game_dir, _ = profile_for(build_of(path))
        ok = load_scenario(game_dir).check(rt, path, args.original) and ok
    if not args.original:
        print('PASS: every negative control fails and every registered fix passes' if ok else 'FAIL: threading cut regression')
    return 0 if ok else 1


if __name__ == '__main__':
    raise SystemExit(main())
