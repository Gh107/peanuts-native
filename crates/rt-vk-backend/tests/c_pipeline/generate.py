# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of all that vka_pso.c did, over vka_shader.c and the libraries of rt-pso's harness, before its parts moved to Rust:
every layout and pipeline asked of the driver with all it was made from, every answer, every log line and every file, in order.

Built and run as rt-pso/tests/c_shader/generate.py says, with the same options, and:

  generate.py --at-once LIB   exit 1 if today's threads, all running at once, hang or leave a pipeline unmade
  generate.py --hangs LIB     exit 1 if the preparing step does not end, or not keep all it made, where the driver hangs in some compiles
  generate.py --unknown LIB   exit 1 if parts in the shards core-0.1.6 left, which wrote no index of them, are compiled again
  generate.py --layers LIB    exit 1 if prepared parts are missed because a geometry shader of ours selects a vertex shader's layer
  generate.py --unkept LIB    exit 1 if the preparing step does not end early, unseen and for good where the driver keeps no part, or does where it keeps them
  generate.py --slow-parts LIB   exit 1 if a driver that takes a hundred times as long for a vertex shader's part as for its whole pipeline goes on making parts, or one
                              that takes as long for both does not
  generate.py --careful LIB   exit 1 if a game whose driver ends it in some pipelines does not come to run with careful ones in their place"""
import os
import re
import sys
import tempfile
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
SHADERS = HERE.parents[2] / 'rt-pso/tests/c_shader'
sys.path.insert(0, str(SHADERS))
from generate import ROOT, VKA, main, run  # noqa: E402
from library import changed  # noqa: E402

# What the old C is given, or the preparing step would never end: a thread held back when the last program was taken went on waiting, and one given up in the
# driver kept its turn from the others. It also ended early when all its threads had been renewed as it waited for memory, and held a program that was made while it
# looked for one that was not. And in its files: a stamp only goes with the caches it is of, which go with it; a main file that could not be written is not
# written again and again; a shard without a part is none. A save refused after a slow pipeline is made as soon as it may be, not after the long wait
HELD = '(me >= tgt || (atomic_load(&g_pp_actions) & PN_PREP_ACT_THROTTLE_WAIT))'
MORE = ' + ({ int n = 0; for (int g = 0; g < %s; g++) n += pn_prep_gone(g); n; })'
ENDS = {f'if {HELD}': f'if ({HELD} && atomic_load(&g_pp_next) < g_pp_total)', 'int tgt = atomic_load(&g_pp_target_threads);': f'int tgt = atomic_load(&g_pp_target_threads){MORE % "me"};',
        'i < atomic_load(&g_pp_target_threads)': f'i < atomic_load(&g_pp_target_threads){MORE % "i"}', 'i < cur_target': f'i < cur_target{MORE % "i"}',
        'if (!ig) unlink(sp);': '', 'if (made == g_pcl_saved) return;': 'static int unwritten; if (made == g_pcl_saved || (!ig && unwritten)) return;',
        '} else VRED_ONCE("shader parts cache not written to %s", path);': '} else { unwritten |= !ig; VRED_ONCE("shader parts cache not written to %s", path); }',
        'pn_pso_shard_idx_op(g_pcl_path, -1);': 'pn_pso_shard_idx_op(g_pcl_path, -1); unlink(sp); unlink(g_pcl_path);', 'if (!n && !g_nshards) {': 'if (!n && !g_nshards) { unlink(sp);',
        '} else if (q > 0) {': '} else if (q > 32) {', 'if (wrote_stamp && out_persisted && fallback_low': 'if (wrote_stamp) g_learn_main = atomic_load(&g_learn_done);\n        if (wrote_stamp && out_persisted && fallback_low',
        'if (!live) break;': 'if (!live && (stopping || !(atomic_load(&g_pp_actions) & PN_PREP_ACT_THROTTLE_WAIT) || atomic_load(&g_pp_next) >= g_pp_total)) break;',
        '    uint32_t made_to =': '    low = pp_compute_low_locked(up);\n    uint32_t made_to =',
        'void vka_pso_save(int force) {': 'static int slow_waits;\nvoid vka_pso_save(int force) {',
        'if (s < 1) s = 1;\n        if (force != 2 && made': 'if (s < 1) s = 1;\n        slow_waits |= force == 2; if (slow_waits && s > 3) s = 3;\n        if (!slow_waits && made',
        '    g_save_ns = t;\n    if (force == 1)': '    g_save_ns = t; slow_waits = 0;\n    if (force == 1)',
        'if (g_sv_up) { pthread_mutex_lock(&g_sv_mu); g_sv_want = 1;': 'if (g_sv_up) { slow_waits = 0; pthread_mutex_lock(&g_sv_mu); g_sv_want = 1;',
        # the line of the asynchronous statistics has a count of the draws made on the frame path for a copied-back target since (crates/rt-vk-backend/src/pipeline/workers.rs):
        # this harness never asks for that reason, so the old C's line has its 0
        "within the frame's budget (%.0f ms of frame time": "within the frame's budget + 0 copied-back targets (%.0f ms of frame time"}
STATIC = re.compile(r'^(?:static|typedef)\b[^;={(]*?\b(\w+)(?=\s*(?:\(|=|;|\[))', re.M)


def pipelines(tree: Path, tmp: Path) -> str:
    """Both files are one unit here, so the names both have get another one in vka_pso.c"""
    replay = tmp / 'vk/vka_pso.c'
    has_pso = replay.exists()
    if has_pso:
        text = replay.read_text(encoding='utf-8')
        for was, now in ENDS.items(): text = text.replace(was, now) if tree != ROOT else text
        replay.write_text(text, encoding='utf-8', newline='\n')
    game = (tmp / '0.lib').read_bytes()
    (tmp / 'carried.lib').write_bytes(changed(game, vk_chain=b'older'))   # another version whose shaders are the same, and one with a third of them changed
    half = bytearray(changed(game, vk_chain=b'oldest'))
    for at in range(len(half) - len(half) // 3, len(half), 64): half[at] ^= 1
    (tmp / 'half.lib').write_bytes(half)
    shader = tmp / 'vk/vka_shader.c'
    has_shader = shader.exists()
    both = []
    if has_pso and has_shader:
        ours, theirs = ({m[1] for m in STATIC.finditer((tree / VKA / name).read_text(encoding='utf-8'))} for name in ('vka_shader.c', 'vka_pso.c'))
        both = sorted(ours & theirs - {'if'})
    parts = [SHADERS / 'stubs.c']
    if has_shader:
        parts.append(shader)
    parts.extend((SHADERS / 'inputs.c', HERE / 'stubs.c'))
    # Its threads run where it waits for them or sleeps, one after another (stubs.c)
    threads = {'pthread_create(t, a, f, p)': 'later(t, f, p, #f)', 'pthread_join(t, r)': 'joined(t)', 'pthread_detach(t)': '0', 'pthread_cond_wait(c, m)': 'waits(c, m, #c)', 'usleep(us)': 'slept((uint64_t)(us) * 1000)', 'fopen(p, m)': 'opens(p, m)', 'pthread_rwlock_wrlock(l)': '({ while (pthread_rwlock_trywrlock(l)) turn_over(); 0; })',
               'pn_mem_total_mb_cached': 'stub_total_mb', 'pn_vkb_cache_start()': '(saver = 1, pn_vkb_cache_start(), saver = 0)'}
    names = {**{n: f'pso_{n}' for n in both}, **threads}
    pso_inc = f'#include "{replay}"\n' if has_pso else ''
    return '#define PIPELINES 1\n' + ''.join(f'#include "{p}"\n' for p in parts) + ''.join(f'#define {n} {o}\n' for n, o in names.items()) \
        + pso_inc + ''.join(f'#undef {n.split("(")[0]}\n' for n in names) + f'#include "{HERE / "inputs.c"}"\n'


def at_once(lib: Path) -> int:
    """Today's C and Rust with every thread running as it likes: 1 if a run ends badly, or a pipeline a draw asked for never comes"""
    os.environ['UNBOUND'] = '1'
    with tempfile.TemporaryDirectory() as t:
        runs = [r for first, end in ((330, 450), (570, 690)) for r in run(ROOT, lib, Path(tempfile.mkdtemp(dir=t)), None, True, sources=pipelines, configurations=end, first=first).splitlines()]
    bad = [r for r in runs if not r.endswith(' ended')]
    print(f'{len(runs)} runs with every thread at once: ' + ('ok' if runs and not bad else f'{len(bad)} bad, first: {(bad or ["none ran"])[0]}'))
    return 0 if runs and not bad else 1


def hangs(lib: Path) -> int:
    """Today's C and Rust over a driver that never returns from some compiles: 1 if a preparing step does not end or ends before all is made, or the next start has some of the profile's programs to
    make again (where that driver answers nothing about a cache it hangs with, only the first)"""
    os.environ['HANGS'] = '1'
    with tempfile.TemporaryDirectory() as t:
        runs = [r.split() for r in run(ROOT, lib, Path(t), None, True, sources=pipelines, configurations=750, first=690).splitlines()]
    hung = sum(r[1] == 'ended' and int(r[-1]) > 0 for r in runs)
    none = {r[0][:-2] for r in runs if r[1] == 'ended' and r[0].endswith('.0') and r[7] == '0'}   # (no part made, so nothing to keep)
    bad = [r for r in runs if r[1] != 'ended' or r[3] != '0' or (r[0].endswith('.1') and r[5] != '0' and r[0][:-2] not in none)]
    print(f'{len(runs)} runs, {hung} with a compile that hangs: ' + ('ok' if hung and len(runs) == 120 and not bad else f'{len(bad)} bad, first: {" ".join((bad or [["none hung"]])[0])}'))
    return 0 if hung and len(runs) == 120 and not bad else 1


def unknown(lib: Path) -> int:
    """Today's C and Rust over many shards without an index: 1 if a part they hold is compiled again by the preparing step that looks through them, or if they are looked through
    more than once. In every third set the player presses Play anyway meanwhile, and the start after goes on"""
    os.environ['UNKNOWN'] = '1'
    with tempfile.TemporaryDirectory() as t:
        runs = {r[0]: r for r in (l.split() for l in run(ROOT, lib, Path(t), None, True, sources=pipelines, configurations=750, first=690).splitlines())}
    ended = {k: r for k, r in runs.items() if r[1] == 'ended'}
    kept = sum(int(r[2]) for k, r in ended.items() if k.endswith('.1'))
    walks = Counter(k.split('.')[0] for k, r in ended.items() for _ in range(int(r[13])))
    skipped = {k.split('.')[0] for k, r in ended.items() if r[-1] == '1'}
    looks = [r for k, r in ended.items() if k.endswith('.1') or (k.endswith('.2') and k.split('.')[0] in skipped)]
    bad = [r for r in runs.values() if r[1] != 'ended' or walks[r[0].split('.')[0]] > 1] + [r for r in looks if r[6] != '0']
    # (later steps look only into open shards, and the index has one shard for a shader, whatever the states it was made for)
    again = sum(int(r[6]) + int(r[9]) for r in ended.values() if r[-1] == '0')
    ok = kept and len(runs) == 240 and not bad and again * 20 < sum(int(r[2]) for r in ended.values())
    print(f'{kept} parts in shards without an index, {again} made again later: ' + ('ok' if ok else f'{len(bad)} runs bad, first: {" ".join((bad or [["none"]])[0])}'))
    return 0 if ok else 1


def layers(lib: Path) -> int:
    """Today's C and Rust with vertex shaders that select the layer they draw into: 1 if their prepared parts are missed more often where a geometry shader of ours selects it
    (DM_VK_VS_LAYER=2, the topology fixed) than where the vertex shader does. With draws of lines, for which nothing is prepared, they have to be"""
    missed = []
    for way, lines in (('0', None), ('2', None), ('2', '1')):
        os.environ['LAYERS'] = way
        if lines: os.environ['LINES'] = lines
        with tempfile.TemporaryDirectory() as t:
            runs = [r.split() for r in run(ROOT, lib, Path(t), None, True, sources=pipelines, configurations=750, first=690).splitlines()]
        missed.append(sum(int(r[3].rstrip(',')) for r in runs if r[1] == 'ended') if len(runs) == 120 and all(r[1] == 'ended' for r in runs) else -1)
    ok = -1 not in missed and missed[0] == missed[1] < missed[2]
    print(f'missed: {missed[0]} as the vertex shader selects it, {missed[1]} with the geometry shader, {missed[2]} for lines: ' + ('ok' if ok else 'bad'))
    return 0 if ok else 1


def slow_parts(lib: Path) -> int:
    """Today's C and Rust with draws whose parts are not prepared (LINES): 1 if any draw is left without its pipeline, or the way they are made does not follow the driver"""
    os.environ['LINES'] = '1'
    bad, parts = [], {}
    for way in ('1', '2'):
        os.environ['SLOW'] = way
        with tempfile.TemporaryDirectory() as t:
            runs = [r.replace(',', '').split() for r in run(ROOT, lib, Path(t), None, True, sources=pipelines, configurations=750, first=690).splitlines()]
        bad += [r for r in runs if len(r) != 10 or r[1] != 'ended'] or ([['no runs']] if len(runs) != 120 else [])
        if bad: break
        said = [(r[0], int(r[5]), int(r[7]), int(r[9])) for r in runs]
        bad += [r for r in said if r[3] and way == '1']
        for n in '01': parts[way + n] = sum(r[1] for r in said if r[0].endswith('.' + n))
        if way == '2':
            bad += [r for r in said if r[2] & 6]
            continue
        # what held in the first run holds in the second: that says so, and makes no part more
        found = sum(r[0].endswith('.0') and r[2] & 2 > 0 for r in said)
        kept = [r for r in said if r[0].endswith('.1') and r[2] & 4]
        bad += [r for r in kept if r[1]]
        if found <= 40 or len(kept) <= 15: bad.append([f'only {found} first starts came to the answer and {len(kept)} second ones knew it'])
    ok = not bad and parts['10'] * 3 < parts['20'] and parts['11'] * 3 < parts['21']
    print(f'vertex parts made in play, first and second start: {parts}: ' + ('ok' if ok else f'{len(bad)} runs bad, first: {(bad or ["none"])[0]}'))
    return 0 if ok else 1


def unkept(lib: Path) -> int:
    """Today's C and Rust with a driver that is asked whether it keeps its parts (parts_unsure): 1 if a step of enough programs goes on, is shown or comes again where it
    keeps none, or if one stops where it keeps them. The third start has another shader library with the same shaders: there the parts are found, not made"""
    bad, ended, found = [], [], 0
    for way in ('1', '2'):
        os.environ['UNKEPT'] = way
        with tempfile.TemporaryDirectory() as t:
            runs = [r.replace(',', '').split() for r in run(ROOT, lib, Path(t), None, True, sources=pipelines, configurations=750, first=690).splitlines()]
        bad += [r for r in runs if len(r) != 12 or r[1] != 'ended'] or ([['no runs']] if len(runs) != 180 else [])
        if bad: break
        # run, begun, of the profile, made, unkept, shown
        said = [(r[0], int(r[3]), int(r[5]), int(r[7]), int(r[9]), int(r[11])) for r in runs]
        early = {r[0].split('.')[0] for r in said if r[4]}
        ended.append(len(early))
        if way == '1': bad += [r for r in said if (r[4] and (r[5] or r[3] > 18)) or (r[0].endswith('.1') and r[2] and r[0].split('.')[0] in early)]
        else:
            bad += [r for r in said if r[4]]
            found = sum(r[0].endswith('.2') and r[2] > 0 and r[3] >= 16 for r in said)
    ok = not bad and ended[0] > 20 and found > 20
    print(f'ended early: {ended[0] if ended else 0} steps of a driver that keeps nothing, {found} found their parts again: ' + ('ok' if ok else f'{len(bad)} runs bad, first: {(bad or ["none"])[0]}'))
    return 0 if ok else 1


def careful(lib: Path) -> int:
    """Today's C and Rust over a driver that ends the process in some shaders (DM_VK_PSO_CAREFUL): 1 if a game does not run in the end, all it draws in place
    where the driver takes the careful pipelines, or if they are not left out where it does not, or more than two of them"""
    bad = []
    for way in (1, 2):
        os.environ['CAREFUL'] = str(way)
        with tempfile.TemporaryDirectory() as t:
            runs = run(ROOT, lib, Path(t), None, True, sources=pipelines, configurations=390, first=330).splitlines()
        games = {}
        for r in runs: games.setdefault(r.split('.')[0], []).append(r.split(' ', 1)[1].split())
        last = [g[-1] for g in games.values()]
        ended = [e for e in last if e[0] == 'ended']
        made, out = (sum(int(e[i]) for e in ended) for i in (2, 5))
        deaths = [sum(e == ['died'] for e in g) for g in games.values()]
        print(f'driver {way}: {len(ended)} of {len(games)} games run, after {sum(deaths)} ends in the driver ({max(deaths)} at most), {made} careful pipelines, {out} left out too')
        if len(ended) < len(games) or bool(made) != (way == 1) or bool(out) != (way == 2) or any(e[-1] != '0' or int(e[5]) > 2 for e in ended): bad.append(way)
    return 1 if bad else 0


if __name__ == '__main__':
    if sys.argv[1:2] == ['--careful']:
        raise SystemExit(careful(Path(sys.argv[2])))
    if sys.argv[1:2] == ['--hangs']:
        raise SystemExit(hangs(Path(sys.argv[2])))
    if sys.argv[1:2] == ['--unknown']:
        raise SystemExit(unknown(Path(sys.argv[2])))
    if sys.argv[1:2] == ['--layers']:
        raise SystemExit(layers(Path(sys.argv[2])))
    if sys.argv[1:2] == ['--slow-parts']:
        raise SystemExit(slow_parts(Path(sys.argv[2])))
    if sys.argv[1:2] == ['--unkept']:
        raise SystemExit(unkept(Path(sys.argv[2])))
    if sys.argv[1:2] == ['--at-once']:
        raise SystemExit(at_once(Path(sys.argv[2])))
    raise SystemExit(main(__doc__, HERE, sources=pipelines, configurations=120 + 90 + 120 + 120 + 60 + 60 + 120 + 180))
