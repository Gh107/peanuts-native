#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Holds this crate to what the C of engine/gfx/nvn made before it moved here.

Each folder here is one part: stubs.c (the replay and the host, whose calls go into the sums), inputs.c (the game's calls), sums.txt (check sums of all
that was answered, called and logged). SETS says which C goes between the two. The old C is cut from the files as they were in the set's base, which needs
git with that commit in its history. gcc or clang on Linux (CC names another one).

  generate.py [SET...]             write sums.txt
  generate.py --check [SET...]     exit 1 if sums.txt is not what the old C makes
  generate.py --new LIB [SET...]   exit 1 if the crate makes something else: LIB is its static library with the feature old-c"""
import hashlib
import io
import os
import re
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
BASE = '4fb91ee412'
NVN = 'engine/gfx/nvn'
PLAT = 'engine/host/plat/plat_android.c'


def between(text: str, first: str, end: str) -> str:
    """From the line that starts with first up to the one that starts with end"""
    at = text.index('\n' + first) + 1
    return text[at:text.index('\n' + end, at) + 1]


def whole(text: str) -> str:
    return text.replace('#include "nvn_internal.h"\n', '')


def programs(read) -> str:
    plat = between(read(PLAT), 'struct plat_ptrmap {', '// ---- Guest thread slots') + between(read(PLAT), 'typedef struct { uint32_t h[8];', 'static void msort(')
    return plat + whole(read(f'{NVN}/nvn_program.c')) + between(read(f'{NVN}/nvn_record.c'), 'NVN(nvnCommandBufferBindProgram,', 'static void bind_state(')


def desc_pools(read) -> str:
    return whole(read(f'{NVN}/nvn_dpool.c'))


def memory_pools(read) -> str:
    shared = between(read(f'{NVN}/nvn_internal.h'), '// nvn_shpool.c: shader-code pools', '#endif')
    text = whole(read(f'{NVN}/nvn_shpool.c')) + whole(read(f'{NVN}/nvn_pool.c'))
    return shared + re.sub(r'(?m)^__attribute__\(\(weak\)\) .*\n', '', text)


def virtual_pools(read) -> str:
    return dirty(read) + whole(read(f'{NVN}/nvn_vpool.c'))


def lending(text: str) -> str:
    """nvn_cmdmem.c. The old C with what cmd_memory.rs `lend` does otherwise on purpose: a list that goes to a host segment before its first record starts
    with a JUMP where it was, or, without room for one, hangs off the last byte before that; not off the 16 bytes behind, which may be another list's. And a
    short list that outgrows its guest memory goes on in a piece (old_cmd_pieces.h), not in a segment."""
    pieces = (HERE / 'old_cmd_pieces.h').read_text(encoding='utf-8')
    for at, more in (('// Take a segment of n bytes: origin', pieces),
                     ('    if (!in_seg && o && o->recording && o->cur) {\n', '    if (!in_seg && cur) in_seg = piece_origin(o, &lo, &hi);\n'),
                     ('            size_t sz = hostseg_size(o, 0, size + keep); cmd_new_segment(',
                      '            uint8_t *piece = piece_take(o, size + keep);\n            if (piece) { cmd_new_segment(o, piece, PIECE); break; }\n'),
                     ('    for (int i = 0; i < g_nhostseg; i++) if (g_hostseg[i].busy && g_hostseg[i].org_hi > lo', '    piece_release(lo, hi);\n')):
        assert text.count(at) == 1, at
        text = text.replace(at, more + at)
    for was, now in (('    static unsigned total; uint64_t f = dm_nvn_frame_count(); uint8_t *m = NULL;\n',
                      '    if (o && o->recording == 2 && o->cur && o->end - o->cur >= 16) { ((cmd_t *)o)->begin = o->cur; ((cmd_t *)o)->recording = 1; }\n'),
                     ('        hi = cur + 16;\n', '        if (o->recording == 2) { lo = o->used ? cur - 1 : 0; hi = o->used ? cur : 0; }\n')):
        assert text.count(was) == 1, was
        text = text.replace(was, was + now)
    return text


def cmd_memory(read) -> str:
    update = between(read(f'{NVN}/nvn_record.c'), 'NVN(nvnCommandBufferUpdateUniformBuffer,', '// ---------- Render commands')
    return re.sub(r'(?m)^__attribute__\(\(weak\)\) .*\n', '', whole(lending(read(f'{NVN}/nvn_cmdmem.c')))) + update


def record(read) -> str:
    internal, plain = read(f'{NVN}/nvn_internal.h'), r'(?m)^(#include .*|__attribute__\(\(weak\)\) .*)\n'
    shared = between(internal, '#define NVN(name, ret, ...)', '#define OLOG') + between(internal, '#define OP_RESERVE', '#endif')
    shared = re.sub(r'(?m)^extern _Atomic int g_shp_n;\n', '', shared) + tex_layout(read) + '#include "nvn_vprange.h"\n'
    return ''.join([shared, *(re.sub(plain, '', text) for text in (lending(read(f'{NVN}/nvn_cmdmem.c')), read(f'{NVN}/nvn_record.c'))),
                    '#define MESHES nvn_mesh_recorded\n#define WAITS nvn_recorded_cmd_sync\n'])


def tex_layout(read) -> str:
    return re.sub(r'(?m)^#include .*\n', '', read(f'{NVN}/nvn_tex.c'))


def write_texels(read) -> str:
    text = read(f'{NVN}/nvn_texture.c')
    level = re.sub(r'(?m)^#(include|pragma) .*\n', '', read('engine/gfx/tex/nvn_deswizzle.h'))
    return ''.join([tex_layout(read), level, between(text, 'static int write_region_bl(', 'NVN(nvnTextureWriteTexels, void,'), between(text, 'int nvn_tex_mirror_t2t(', "// The movie decoder's")])


def textures(read) -> str:
    text = read(f'{NVN}/nvn_texture.c')
    parts = [('#define TB(b)', "// The texture's attributes are the GL texture's"), ('NVN(nvnTextureBuilderGetGLTextureName,', '#define TX(t)'), ('NVN(nvnTextureGetFlags,', '// The GPU address of the texture'),
             ('static size_t zcull_size(', '// CPU texture read (NVN ReadTexels)'), ('#define SB(b)', 'NVN(nvnSamplerInitialize,'), ('NVN(nvnSamplerFinalize,', '// ---------- Native images')]
    return tex_layout(read) + ''.join(between(text, a, b) for a, b in parts)


def sync(read) -> str:
    return whole(read(f'{NVN}/nvn_sync.c'))


def flushed_textures(read) -> str:
    return between(read(f'{NVN}/nvn_texture.c'), '// Textures the CPU fills in place', '__attribute__((weak)) int dm_codec_is_video_mem')


def earlier(commit: str, header: str) -> str:
    """A header as it was before that commit took it away"""
    return subprocess.run(['git', 'show', f'{commit}^:{NVN}/{header}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8').replace('#pragma once\n', '')


def present(read) -> str:
    # the host's functions these stand in for when it is not linked are stubs.c's
    return re.sub(r'(?m)^__attribute__\(\(weak\)\) \w+ (dm_brightness_now|dm_guest_wait_take|dm_fs_time|dm_movie_playing|dm_fps_(target|target_gen|lock_engine|lock_floor|limit_step))\(.*\n', '', whole(read(f'{NVN}/nvn_present.c')))


def dirty(read) -> str:
    return re.sub(r'(?m)^(#include "\.\./\.\./.*|__attribute__\(\(weak\)\) int vka_dirty_chunk_skip.*)\n', '', read(f'{NVN}/nvn_dirty.c'))


def capture(read) -> str:
    return re.sub(r'(?m)^#include .*\n', '', read(f'{NVN}/nvn_capture.c'))


def device_info(read) -> str:
    text = whole(read(f'{NVN}/nvn_device.c'))
    # Match nvn.rs ITEMS[0x60..0x62] (DEBUG_GROUPS_MAX_DOMAIN_ID = 65535, EVENTS_SUPPORT_REDUCTION_OPERATIONS = 1)
    was = '    [0x5D] = 4096, [0x5E] = 128, [0x5F] = 4096,'
    assert text.count(was) == 1, was
    text = text.replace(was, '    [0x5D] = 4096, [0x5E] = 128, [0x5F] = 4096, [0x60] = 65535, [0x61] = 1,')
    return re.sub(r'(?m)^__attribute__\(\(weak\)\) int dm_.*\n', '', text)


# the C, and the arguments of each run
SETS = {
    'programs': (programs, ['0 0 0', '1 0 0', '0 1234 20', '0 2200 37', '0 7 255']),
    'desc_pools': (desc_pools, ['1 300 0 0 0 0', '2 6000 0 0 0 0', '3 6000 2 1 0 0', '4 1500 8 2 1 0', '5 6000 8 0 1 0', '6 40 8 1 1 0', '7 3 2 3 1 0',
                                '8 300 8 1 1 16384', '9 6000 0 0 0 16384', '10 1500 2 2 1 512', '11 3 2 0 1 4096']),
    'memory_pools': (memory_pools, ['1 60 1024 8 - - -', '2 60 1024 8 0 1 1', '3 60 1024 8 1 1 -', '4 1300 64 1 - - 1', '5 1400 64 0 0 1 -', '6 400 256 10 - 1 1',
                                    '7 20 2048 13 1 - 1']),
    'virtual_pools': (virtual_pools, ['1 2 20 2', '2 12 24 2', '3 40 24 2', '4 40 10 8', '5 160 28 1', '6 6 28 0']),
    # (not seed 2: there a list lies partly over its copy, as the game's memory went round, and ASan stops the old C's memcpy)
    'cmd_memory': (cmd_memory, ['1 4 40000 200 2 - - 0', '8 24 40000 400 2 1 1 0', '3 24 40000 200 0 - - 0', '4 64 40000 2000 1 1 - 0', '5 12 40000 600 2 1 1 1',
                                '6 64 400000 200 0 - - 0']),
    'record': (record, ['1 300000 0 0', '2 300000 1 1 DM_NVN_REPORT_VALUE_TS=1 DM_NVN_CMDSTAT=1', '3 300000 1 0 DM_VK_B2T_MIRROR=0', '4 300000 0 1 DM_NVN_CMDSTAT=1 DM_NVN_CBLOG=1',
                          '5 300000 1 0 DM_NVN_REPORT_VALUE_TS=0 DM_VK_B2T_MIRROR=1']),
    'tex_layout': (tex_layout, ['-', '0']),
    'write_texels': (write_texels, ['1 0', '2 0', '3 1', '4 0', '5 1']),
    'textures': (textures, ['1', '2', '3']),
    'sync': (sync, ['1', '2', '3', '4']),
    'flushed_textures': (flushed_textures, ['1 60 4096 0 1', '2 3000 65536 0 1', '3 3000 65536 1 0', '4 800 2048 1 2', '5 4000 1000000 1 1', '6 10 64 0 0']),
    'present': (present, ['1 3000 - 0 1 0 -', '2 3000 DM_SLOWFRAME=1 30 1 0 -', '3 2000 DM_NVN_TSV_CALLS=1;DM_NVN_PROF=1 0 1 0 TSV', '4 2500 DM_SLOWFRAME=1;DM_FPS_HOLD=on 0 1 1 TSV',
                          '5 2000 DM_NVN_FRAMES=0;DM_LONGFRAME=0;DM_SLOWFRAME=1;DM_NVN_TSV_CALLS=0 0 0 1 TSV', '6 1200 DM_DETCLOCK=16666667;DM_DETCLOCK_PACE=1;DM_MARK_DRAWS=1000 0 1 0 -',
                          '7 1200 DM_TEST_PRESENT_LAG=7,9;400,30,3;DM_PRESENT_INTERVAL=display;DM_THERMAL_CAP=1 60 1 1 -', '8 20000 DM_THERMAL_CAP=1;DM_LONGFRAME=0 0 1 1 -',
                          '9 6000 DM_FPS_HOLD=off;DM_PRESENT_HZ=0;DM_LONGFRAME=0 0 1 1 -', '10 6000 DM_PRESENT_INTERVAL=display;DM_LONGFRAME=0 0 1 0 -']),
    'dirty': (dirty, ['1 200000 40 2048 0 DM_DIRTY_BLOCK_AT=1000000;DM_DIRTY_FAULT_RUN_KB=0', '2 200000 200 8192 0 DM_DIRTY_BLOCK_AT=300;DM_DIRTY_FAULT_RUN_KB=128', '3 200000 40 2048 60 DM_DIRTY_BLOCK_AT=20000',
                      '4 100000 12 512 200 DM_DIRTY_BLOCK_AT=0;DM_DIRTY_FAULT_RUN_KB=16', '5 60000 5000 60000 5 -', '6 100000 3 64 30 DM_DIRTY_BLOCK_KB=48;DM_DIRTY_FAULT_RUN_KB=8']),
    'capture': (capture, ['1 200000 TSV', '2 200000 TSV', '3 40000 TSV']),
    'device_info': (device_info, ['0', '1', '2', '3']),
}


CHECKED = ('-O1', '-fsanitize=address,undefined', '-fno-sanitize-recover=undefined')


def symbols(of) -> tuple[set, set]:
    """The names an object or an archive needs, and the ones it has"""
    names = re.findall(r'(?m) (\w) (\w+)$', subprocess.run(['nm', str(of)], capture_output=True, text=True).stdout)
    has = {name for kind, name in names if kind not in 'Uw'}
    return {name for kind, name in names if kind == 'U'} - has, has


def host_names(lib: str) -> set:
    """What LIB calls the host for"""
    return {name for name in symbols(lib)[0] if re.match(r'(dm|gpb|vka|nvn|plat|nxhost|guest)_|(now_ns|module_of|g_t0_ns|test_named)$', name)}


def not_there(lib: str, obj: Path) -> str:
    """The rest of the host, for a set that has no use for it: a call says which one it is"""
    data = {'dm_fps_state', 'g_t0_ns', 'test_named'}   # null: not set
    missing = sorted(host_names(lib) - symbols(obj)[1])
    return '\n'.join(['#include <stdio.h>', '#include <stdlib.h>',
                      *(f'void *{n};' if n in data else f'void {n}(void) {{ puts("the set has no {n}"); exit(1); }}' for n in missing), ''])


def for_the_crate(text: str, lib: str) -> str:
    """The stand-ins that LIB calls get their C names, and a set's h_nvnX is the crate's nvnX"""
    wanted = symbols(lib)[0]
    text = re.sub(r'(?m)^static (?=[^=;{(]*?(\w+)\()', lambda m: '' if m[1] in wanted else m[0], text)
    ours = set(re.findall(r'\bh_(nvn\w+)', text)) - set(re.findall(r'#define h_(nvn\w+)', text))
    known = set(re.findall(r'\bNVNT_(nvn\w+)', (ROOT / NVN / 'nvn_protos.h').read_text(encoding='utf-8')))
    last = '\n'.join(f.read_text(encoding='utf-8') for f in sorted((ROOT / 'archive/c-reference' / NVN).glob('*.c')))   # for those nvn_protos.h has not
    typed = {name: f'{ret} (*)({args})' for name, ret, args in re.findall(r'(?m)^NVN(?:_NOPROTO|_SHARED)?\((nvn\w+), ([^,]+), (.*?)\) \{', last)}
    calls = [f'#define h_{n} RUST({n})\n' if n in known else f'#define h_{n} (({typed[n]})rust_named("{n}"))\n' for n in sorted(ours)]
    return '#define NEW 1\n' + text.replace('#include "rust_calls.h"\n', '#include "rust_calls.h"\n' + ''.join(calls), 1)


def build(name: str, lib: str | None, exe: Path, tmp: str, inputs='inputs.c', flags=CHECKED) -> None:
    """The set's program: with the old C, or with the crate"""
    here, new, tree = HERE / name, lib is not None, ROOT
    stubs, game = ((here / part).read_text(encoding='utf-8') for part in ('stubs.c', inputs))
    stubs = stubs.replace('#include "tracker.h"\n', (HERE / 'tracker.h').read_text(encoding='utf-8'))
    if new:
        text = for_the_crate(stubs + game, lib)
    else:
        tree = Path(tmp) / 'old'
        tar = subprocess.run(['git', 'archive', BASE, NVN, 'engine/gfx/tex', 'engine/include', PLAT], cwd=ROOT, capture_output=True, check=True).stdout
        with tarfile.open(fileobj=io.BytesIO(tar)) as t:
            t.extractall(tree, filter='data')
        if 'ALL_NAMES\n' in stubs:
            names = re.findall(r'(?m)^nvn\w+', (ROOT / NVN / 'names.txt').read_text(encoding='utf-8'))
            stubs = stubs.replace('ALL_NAMES\n', ''.join(f'"{n}",\n' for n in names))
        if 'OLD_RULES\n' in stubs:
            stubs = stubs.replace('OLD_RULES\n', earlier('45065ac86e', 'nvn_fstep.h') + earlier('6b44744891', 'nvn_pace.h'))
        text = stubs + SETS[name][0](lambda path: (tree / path).read_text(encoding='utf-8')) + game
    include = [tree / NVN, tree / 'archive/c-reference' / NVN, tree / NVN / 'include', tree / 'engine/include', here, HERE]
    program(name, text, lib, exe, tmp, include, flags)


def program(name: str, text: str, lib: str | None, exe: Path, tmp: str, include: list, flags=CHECKED) -> None:
    """Compiles it; with LIB also what is missing of the host"""
    src = Path(os.environ.get('KEEP') or tmp) / f'{name}.c'
    src.write_text(text, encoding='utf-8')
    cc = [os.environ.get('CC', 'cc'), '-w', *flags]
    obj, link = Path(tmp) / f'{name}.o', []
    subprocess.run([*cc, *(f'-I{i}' for i in include), '-c', str(src), '-o', str(obj)], check=True)
    if lib:   # the crate's front end is one piece
        rest = Path(tmp) / f'{name}_rest.c'
        rest.write_text(not_there(lib, obj), encoding='utf-8')
        link = [str(rest), lib, '-Wl,-u,pn_nvn_init']
    subprocess.run([*cc, str(obj), *link, *re.findall(r'(?m)^// link: (.*)$', text), '-o', str(exe), '-lm', '-pthread', '-ldl'], check=True)


def with_the_crate(name: str, text: str, lib: str, exe: Path, tmp: str, flags=CHECKED) -> None:
    """A test's own program that includes rust_calls.h (tests/test_write_texels_bounds.py)"""
    program(name, for_the_crate(text, lib), lib, exe, tmp, [ROOT / NVN, ROOT / NVN / 'include', ROOT / 'engine/include', HERE], flags)


def generate(name: str, lib: str | None) -> str:
    runs, new = SETS[name][1], lib is not None
    with tempfile.TemporaryDirectory() as tmp:
        exe = Path(tmp) / name
        build(name, lib, exe, tmp)
        # what the crate keeps lives as long as the process; and memory nobody wrote holds other bytes today than in the old C, so it shows
        env = {**os.environ, 'ASAN_OPTIONS': f'detect_leaks=0:max_malloc_fill_size={1 << 30}:malloc_fill_byte={0x5a if new else 0xbe}'}
        out = ''
        started = []
        for i, args in enumerate(runs):
            files = [open(Path(tmp) / f'{i}.{end}', 'w+b') for end in ('out', 'log')]
            started.append((args, subprocess.Popen([str(exe), *(f'{tmp}/{i}.tsv' if a == 'TSV' else a for a in args.split())], stdout=files[0], stderr=files[1], env=env), files))
        for args, run, files in started:
            code = run.wait()
            made, log = (f.seek(0) or f.read() for f in files)
            log = log.replace(b'(nil)', b'0x0')   # a null pointer as Android's libc prints it
            log = re.sub(rb'(?<=process mappings )\d+|(?<=vm.max_map_count )\d+|(?<=range now )0x[1-9a-f]\w*|(?<=kept range )0x[1-9a-f]\w*', b'N', log)
            log = re.sub(rb'(?m)^\[dm\] \[nvn\] null device: .*\n', b'', log)   # the slots a test fills to find the Rust functions
            log = re.sub(rb'(?m)^\[dm\] \[nvn\] QueueFenceSync: another queue had .*\n', b'', log)   # new with DM_NVN_QUEUE_FENCE
            log = re.sub(rb'(?m)^\[dm\] \[RED\] virtual pool .* is not 4 KB aligned.*\n', b'', log)   # capped at 8 per run
            if name == 'programs':   # the pools the crate asks about code are real ones there
                log = re.sub(rb'(?m)^\[dm\] \[nvn\] shader-code pools?[: ].*\n', b'', log)
            if name == 'memory_pools':   # the crate's own range, not a stand-in's
                log = re.sub(rb'(?m)^\[dm\] \[nvn\] virtual pool \S+ \(.*own address range.*\n', b'', log)
            log = log.replace(b'the host processes geometry in submission order', b'no effect on Metal')
            log = log.replace(b'(rt-vk-backend exec/upscale.rs)', b'(vka_exec.c dlss_eval)')
            log = log.replace(b'the host writes, rt-horizon host_os/fps_lock.rs)', b'the host writes, hle_fpslock.c)')
            log = re.sub(rb'(?<=cb=)0x[1-9a-f][0-9a-f]*', b'the callback', log)
            if code:
                raise SystemExit(f'{name} {args}: exit {code}\n{(made[-300:] + log[-3000:]).decode("utf-8", "replace")}')
            if keep := os.environ.get('KEEP'):
                (Path(keep) / f'{name}.{"new" if new else "old"}.log').open('ab').write(log)
            out += f'---- {args}\n{made.decode("utf-8")}log: {log.count(10)} lines, {hashlib.sha256(log).hexdigest()[:16]}\n'
        return out


def main() -> int:
    args = sys.argv[1:]
    check = '--check' in args and not args.remove('--check')
    lib = args.pop(args.index('--new') + 1) if '--new' in args else None
    names = [a for a in args if a != '--new'] or list(SETS)
    bad = 0
    for name in names:
        path, out = HERE / name / 'sums.txt', generate(name, lib)
        if not check and lib is None:
            path.write_text(out, encoding='utf-8', newline='\n')
            continue
        was, now = path.read_text(encoding='utf-8').split('\n'), out.split('\n')
        runs = [next((w for w in was[i::-1] if w.startswith('----')), '') for i in range(len(was))]
        first = next(((r, w, n) for r, w, n in zip(runs, was, now) if w != n), None)
        print(f'{name}: ' + ('ok' if was == now else f'not what the old C makes, first (run, old, now): {first}'))
        bad |= was != now
    return bad


if __name__ == '__main__':
    raise SystemExit(main())
