# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of all that vka_shader.c did with the libraries of library.py on the devices and switches of inputs.c, before the
modules' words, the modules and the shader tables moved to Rust: every module's words, handle and end, every answer, every log line, in order.

The whole file is built as it was in BASE, with BASE's own Rust crates below it, against the stand-ins of stubs.c. Needs git with BASE in its
history, cargo, and gcc or clang on x86_64 Linux (CC names another one).

  generate.py             write sums.txt
  generate.py --check     exit 1 if sums.txt is not what the C of BASE does
  generate.py --new LIB   exit 1 if today's vka_shader.c and replay_shaders.rs do something else, with today's librt_host.a LIB (its feature rt-vk-backend/c-host)
  generate.py --more LIB  exit 1 if what no configuration asks for goes wrong with that LIB: DM_VK_SHLIB_CHECK's pass, and the files of DM_NVN_SHDUMP
  --base DIR              BASE's tree unpacked in DIR, its librt_host.a built in DIR/target/debug: no git and cargo needed
  --trace N               print the events of configuration N instead"""
import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from library import changed, library, packs

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
BASE = '8f0bce3c80'
VKA = 'engine/gfx/vk_android'
CONFIGURATIONS = 210 + 72   # inputs.c: devices and switches, then pack folders
# What BASE's vka_shader.c does otherwise by intent since:
# - quad_deriv in every pixel shader that runs as one lane, not only without subgroups
# - vka_shader_by_key returns NULL when lib_find finds no entry, avoiding missing-key [RED] spam
#   that previously burned REFUSED.within(64) slots and silenced genuine refusal logs
CHANGED = (
    ('!forced && !(V.subgroup_stages & VK_SHADER_STAGE_FRAGMENT_BIT) && SHADER_CFG_GET(quad_deriv', '!forced && SHADER_CFG_GET(quad_deriv'),
    ("const vka_shlib *L = &g_lib; if (ok) lib_find(key, &L);   // or a mod's library (lib_find)\n    return ok ? vka_shader_make(L, key) : NULL;   // L",
     "const vka_shlib *L = &g_lib; const dmsh_vk_entry *found = ok ? lib_find(key, &L) : NULL;\n    return found ? vka_shader_make(L, key) : NULL;"),
)
CHAIN, VK_CHAIN, GAME, ABI = 'chain', 'vk-chain', 'HARNESS', 'harness-abi1'   # a new version of the chains changes no sum
DEFINES = ('__ANDROID__=1', '_GNU_SOURCE', 'DM_NUP_ZSTD', 'PN_HAS_RT_CONFIG=1', 'PN_HAS_RT_GPU_HAL=1', 'PN_HAS_RT_MEMORY=1', 'PN_HAS_RT_SCHEDULER=1')
INCLUDES = ('crates/desktop-host/include', 'engine/peanuts/profile', 'engine/include', 'engine/gfx/nvn/include', 'third_party/vulkan-headers/include',
            'engine/host', VKA, 'engine/gfx/nvn')


# What BASE's Rust is taught: only an operand that is an id keeps a subgroup built-in, not a literal of the same number, and one that is kept keeps its capabilities
IDS_ONLY = {'use crate::replay::{': 'use crate::operands::Ids;\nuse crate::replay::{',
            'let (mut any, mut keep_sg) = (false, false);': 'let (mut any, mut keep_sg) = (false, false);\n    let mut ids = Ids::default();',
            'for &operand in &w[i + 1..i + len] {': 'ids.read(&w[i..i + len]);\n            for operand in ids.positions.iter().map(|&at| w[i + at as usize]) {',
            '    if t_u32 == 0 {': '    keep_sg |= bi_keep.contains(&true);\n    if t_u32 == 0 {'}


def unpacked(to: Path) -> Path:
    """BASE's tree in to, with its library"""
    tar = subprocess.run(['git', 'archive', BASE, 'crates', 'engine', 'third_party/vulkan-headers'], cwd=ROOT, capture_output=True, check=True).stdout
    subprocess.run(['tar', 'x', '-C', str(to)], input=tar, check=True)
    subgroups = to / 'crates/rt-pso/src/subgroup_single.rs'
    text = subgroups.read_text(encoding='utf-8')
    for was, now in IDS_ONLY.items():
        if text.count(was) != 1: raise SystemExit(f'subgroup_single.rs of BASE has not one {was!r}')
        text = text.replace(was, now)
    subgroups.write_text(text, encoding='utf-8', newline='\n')
    subprocess.run(['cargo', 'build', '--locked', '--manifest-path', str(to / 'crates/Cargo.toml'), '-p', 'rt-host', '--target-dir', str(to / 'target')], check=True)
    return to


def shaders(tree: Path, tmp: Path) -> str:
    """The C to build: the stand-ins, vka_shader.c (when present) and what is asked of it"""
    parts = [HERE / 'stubs.c']
    if (tmp / 'vk/vka_shader.c').exists():
        parts.append(tmp / 'vk/vka_shader.c')
    parts.append(HERE / 'inputs.c')
    return ''.join(f'#include "{p}"\n' for p in parts)


def run(tree: Path, lib: Path, tmp: Path, trace: int | None, new: bool = False, sources=shaders, configurations: int = CONFIGURATIONS,
        first: int = 0) -> str:
    shutil.copy(tree / 'engine/peanuts/profile/game_profile_generic.h', tmp / 'game_profile.h')
    (tmp / 'nvn').mkdir()
    (tmp / 'nvn/dmsh_chain.h').write_text(f'#undef DMSH_CHAIN\n#define DMSH_CHAIN "{CHAIN}"\n')
    (tmp / 'nvn/dmsh_chain_vk.h').write_text(f'#undef DMSH_VK_CHAIN\n#undef DMSH_VK_ABI\n#define DMSH_VK_CHAIN "{VK_CHAIN}"\n#define DMSH_VK_ABI "{ABI}"\n')
    (tmp / 'vk').mkdir()
    for name in ('vka_shader.c', 'vka_pso.c'):
        src = tree / VKA / name
        if src.exists():
            shutil.copy(src, tmp / 'vk')   # (beside those headers)
    if not new:
        c = (tmp / 'vk/vka_shader.c').read_text(encoding='utf-8')
        for was, now in CHANGED:
            assert c.count(was) == 1, was
            c = c.replace(was, now)
        (tmp / 'vk/vka_shader.c').write_text(c, encoding='utf-8')
    shutil.copy(tree / 'engine/peanuts/profile/vk_prewarm_seed_generic.h', tmp / 'vk_prewarm_seed.h')
    for part in (0, 1, 2):
        (tmp / f'{part}.lib').write_bytes(library(ROOT, *(n.encode() for n in (CHAIN, VK_CHAIN, GAME, ABI)), part))
    handles = (tmp / '2.lib').read_bytes()
    packs(tmp / 'packs', handles, VK_CHAIN)
    (tmp / 'other.lib').write_bytes(changed(handles, game=b'OTHER'))
    (tmp / 'aligned.lib').write_bytes(changed(handles, align=b'\x10'))
    source, exe = tmp / 'shader.c', tmp / 'shader'
    feedback = tree / VKA / 'vka_tf.c'
    if new:   # what the rest of the Rust calls of the replay is not there, and is not called; what this defines goes before the Rust's own.
        # Its Rust (rt-vk-backend diag/host/tf.rs) needs the whole replay: the capture variants of the old C, without the recording below them
        c = (tree / 'archive/c-reference' / VKA / 'vka_tf.c').read_text(encoding='utf-8')
        feedback = tmp / 'vka_tf.c'
        feedback.write_text(c[:c.index('static PnVkbTf T;')], encoding='utf-8')
    src_text = '#define NEW 1\n' * new + sources(tree, tmp)
    source.write_text(src_text, encoding='utf-8')
    wrap = ['-Wl,--wrap=pn_vkb_cache_start'] if new and '#define PIPELINES 1' in src_text else []
    subprocess.run([os.environ.get('CC', 'cc'), '-w', '-O1', '-g', '-std=gnu11', '-funsigned-char', '-ffunction-sections', '-fdata-sections', '-Wl,--gc-sections',
                    '-include', 'stdbool.h', '-include', str(tree / 'crates/desktop-host/include/desktop_compat.h'), f'-I{tmp}',
                    *(f'-D{d}' for d in DEFINES), *(f'-I{tree / i}' for i in INCLUDES), str(source), *([] if new else [str(tree / VKA / 'vka_memu_spv.c'), str(tree / VKA / 'vka_bind.c')]),
                    str(feedback), str(lib), *(['-Wl,--unresolved-symbols=ignore-all,--allow-multiple-definition'] if new else []), *wrap, '-o', str(exe), '-lm', '-lpthread', '-ldl'], check=True)

    def some(first: int, last: int) -> str:
        return subprocess.run([str(exe), '0.lib', '1.lib', '2.lib', str(first), str(last)], cwd=tmp, stdout=subprocess.PIPE, check=True).stdout.decode('utf-8')
    if trace is not None:
        os.environ['TRACE'] = '1'
        return some(trace, trace + 1)
    step = 15
    with ThreadPoolExecutor(min(6, os.cpu_count() or 1)) as pool:
        return ''.join(pool.map(lambda at: some(at, min(at + step, configurations)), range(first, configurations, step)))


def more(lib: Path) -> int:
    """Every shader of the library through the compiler, said once, and the two stages the library lacks in files as the game has them"""
    os.environ['MORE'] = '1'
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        out = run(ROOT, lib, tmp, 0, True)
        shaders = int.from_bytes((tmp / '0.lib').read_bytes()[72:76], 'little')
        files = {p.name: p.read_bytes() for p in (tmp / 'saved').iterdir()} if (tmp / 'saved').is_dir() else {}
    passes = [[int(n) for n in p] for p in re.findall(r'check: (\d+) shaders, (\d+) modules made, (\d+) refused, \d+ without a layout, (\d+) compute pipelines \((\d+) failed\)', out)]
    missing = re.findall(r'^saved 1 0x100 (\w{16})$', out, re.M)
    wanted = {}
    for k, key in enumerate(missing):
        control = [0x01010101 * (i + k & 0xff) for i in range(0x880 // 4)]
        if k: control[0], control[1], control[0x44 // 4] = 0x98761234, 0xc9, 64
        else: control[0x20 // 4], control[0x704 // 4] = 0x800, 64
        wanted[f'{key}.ctl'] = b''.join(w.to_bytes(4, 'little') for w in control)[:0xd8 if k else 0x800]
        if not k: wanted[f'{key}.code'] = b''.join(i.to_bytes(4, 'little') for i in range(16))
    right = {'one pass': len(passes) == 1, 'every shader': all(n == shaders == made + refused for n, made, refused, _, _ in passes),
             'no compute pipeline made': all(n == failed > 0 for *_, n, failed in passes), 'two stages': len(missing) == 2 and out.count('is not in the shader library') == 2, 'their files': files == wanted}
    wrong = [what for what, ok in right.items() if not ok]
    print('what no configuration asks for: ' + (f'wrong: {", ".join(wrong)}\n{out[-3000:]}' if wrong else 'ok'))
    return 1 if wrong else 0


def main(text: str = __doc__, here: Path = HERE, **what) -> int:
    a = argparse.ArgumentParser(description=text, formatter_class=argparse.RawDescriptionHelpFormatter)
    a.add_argument('--check', action='store_true')
    a.add_argument('--new', type=Path)
    a.add_argument('--base', type=Path)
    a.add_argument('--trace', type=int)
    o = a.parse_args()
    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        if o.new:
            out = run(ROOT, o.new, tmp, o.trace, True, **what)
        else:
            tree = o.base or tmp / 'base'
            if not o.base:
                tree.mkdir()
                unpacked(tree)
            out = run(tree, tree / 'target/debug/librt_host.a', tmp, o.trace, **what)
    path = here / 'sums.txt'
    if o.trace is not None:
        print(out, end='')
        return 0
    if not o.check and not o.new:
        path.write_text(out, encoding='utf-8', newline='\n')
        return 0
    was, now = path.read_text(encoding='utf-8').splitlines(), out.splitlines()
    other = [w for w, n in zip(was, now) if w != n]
    print('sums.txt: ' + ('ok' if was == now else f'{len(other)} of {len(was)} configurations differ, first: {other[0] if other else "their number"}'))
    return 0 if was == now else 1


if __name__ == '__main__':
    if sys.argv[1:2] == ['--more']:
        raise SystemExit(more(Path(sys.argv[2])))
    raise SystemExit(main())
