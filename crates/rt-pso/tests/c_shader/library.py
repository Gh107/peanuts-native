# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""The shader libraries the harness plays (generate.py): the repository's own test modules, each under several keys with other flags, binding
records and variants, so that every rewrite of the replay meets modules it changes, leaves alone and refuses."""
import os
import re
import struct
import zlib
from pathlib import Path
from random import Random
from types import SimpleNamespace

ARRAYS = ('crates/rt-pso/tests/modules/mod.rs', 'crates/rt-pso/tests/dyn_handles_tests.rs', 'engine/host/tests/memu/memu_fixtures.h',
          'archive/c-reference/engine/gfx/vk_android/vka_selftest_spv.h')
MODELS = {0: 0, 1: 1, 2: 2, 3: 3, 4: 4, 5: 5, 5267: 6, 5268: 7, 5364: 6, 5365: 7}   # ExecutionModel -> DMSH_VK_STAGE_*
CBUF, DRVCB, SBUF, SBUF_UBO, UBO_PTR, TEX, TBUF, IMG, SAMP, SAMP_TEX, SAMP_ID = 1, 3, 5, 6, 7, 8, 9, 10, 11, 12, 13
TEX_UBO, SAMP_UBO, GMEM_MAP, SPILL, TEX_DYN, SAMP_DYN, UNKNOWN = 14, 15, 20, 22, 23, 24, 255
EARLY_Z, SUBGROUP, PASSTHROUGH, INTERLOCK, GL_DEPTH, ALPHA_TEST, MESH_PRIM = 1, 4, 16, 64, 1024, 2048, 8192
RW, ATOMIC, NOSLOT, SAMP_RAW = 1, 2, 8, 16
MAIN = 0x6e69616d


def nonsense(version: int, length: int, name_at: int) -> list[int]:
    """Words behind a header that are no instructions: every rewrite refuses or leaves them"""
    out = [0x07230203, version] + [16] * (length - 2)
    out[name_at] = MAIN
    return out


UNREADABLE = [0x07230203, 0x10000, 0, 16, 0,
              16, 71, 8, 30, 0, 16, 22, 1, 32, 16, 23, 2, 1, 4, 16, 32, 3, 3, 2, 16, 32, 4, 3, 1, 16, 21, 5, 32, 1, 16, 43, 5, 6, 2, 16, 43, 5, 7, 3,
              16, 43, 1, 11, 1065353216, 16, 59, 3, 8, 3, 16, 19, 12, 16, 33, 13, 12, 16, 54, 12, 14, 0, 13, 16, 248, 15, 16, 65, 4, 9, 8, 6, 16, 62,
              9, 11, 16, 65, 4, 10, 8, 7, 16, 62, 10, 11, 16, 253, 16, 56]


def modules(root: Path) -> list[tuple[str, list[int]]]:
    out = []
    for path in ARRAYS:
        text = re.sub(r'//[^\n]*', '', (root / path).read_text(encoding='utf-8'))
        for name, body in re.findall(r'const (?:uint32_t )?(\w+)(?:\[\d*\]|: \[u32; \d+\]) = [{[]([^{}\[\]]*)[}\]];', text):
            words = [int(w, 0) for w in re.findall(r'0x[0-9a-fA-F]+|\b\d+\b', body)]
            if words and words[0] == 0x07230203:
                out.append(({'TAB_FRAG': 'tab_frag', 'PRECISE_DEPTH': 'shader'}.get(name, name), words))   # (a name makes the shader's keys)
    out[13:13] = [('lit_vs', nonsense(0x10300, 29, 5)), ('lit64_vs', nonsense(0x10300, 31, 6)), ('bad_vs', nonsense(0x10300, 18, 5)), ('zw', UNREADABLE)]
    out[25:25] = [('FS_TWO_OUT', [*nonsense(0x10000, 21, 6)[:2], 0x80001, *nonsense(0x10000, 21, 6)[3:]])]
    for path in sorted((root / 'tests/fixtures/spvn').glob('*.spv')):
        data = path.read_bytes()
        out.append((path.stem, list(struct.unpack(f'<{len(data) // 4}I', data))))
    out += small()
    if 'LAYERS' in os.environ:   # (c_pipeline's generate.py --layers) every vertex shader selects the layer it draws into
        data = (root / 'crates/rt-pso/tests/vertex_layer/layers.vert.spv').read_bytes()
        layers = list(struct.unpack(f'<{len(data) // 4}I', data))
        out = [(name, layers if Module(words).stage == 0 else words) for name, words in out]
    return out


def spirv(bound: int, *instructions: tuple[int, ...]) -> list[int]:
    out = [0x07230203, 0x00010300, 0, bound, 0]
    for op, *operands in instructions:
        out += [(len(operands) + 1) << 16 | op, *operands]
    return out


def small() -> list[tuple[str, list[int]]]:
    """Modules for the rewrites none of the others has a use for"""
    writes = lambda runs: spirv(40, (17, 2), (14, 0, 1), (15, 3, 1, MAIN, 0, 20), *runs, (71, 12, 3), (72, 12, 0, 35, 0), (71, 20, 34, 0), (71, 20, 33, 0), (19, 2), (33, 3, 2),
                                (21, 4, 32, 0), (43, 4, 5, 0), (43, 4, 6, 1), (29, 11, 4), (30, 12, 11), (32, 13, 12, 12), (32, 14, 12, 4), (59, 13, 20, 12), (54, 2, 1, 0, 3),
                                (248, 21), (65, 14, 22, 20, 5, 5), (62, 22, 6), (229, 4, 23, 22, 6, 5, 6), (249, 24), (248, 24), (245, 4, 26, 23, 21), (218,), (253,), (56,))
    texels = spirv(64, (17, 1), (17, 47), (14, 0, 1), (15, 5, 1, MAIN, 0), (16, 1, 17, 1, 1, 1), (71, 20, 34, 0), (71, 20, 33, 6), (19, 2), (33, 3, 2), (21, 4, 32, 0), (23, 6, 4, 4),
                   (25, 10, 4, 5, 0, 0, 0, 2, 33), (32, 11, 0, 10), (32, 12, 11, 4), (43, 4, 13, 0), (43, 4, 14, 1), (43, 4, 15, 0), (43, 4, 16, 7), (43, 4, 17, 0), (59, 11, 20, 0),
                   (54, 2, 1, 0, 3), (248, 30), (60, 12, 32, 20, 13, 13), (234, 4, 33, 32, 14, 15, 16), (239, 4, 34, 32, 14, 15, 33), (253,), (56,))
    lanes = spirv(16, (17, 1), (17, 61), (14, 0, 1), (15, 5268, 1, MAIN, 0, 12), (16, 1, 17, 32, 1, 1), (71, 10, 1, 0), (71, 11, 1, 3), (71, 12, 11, 41), (19, 2), (33, 3, 2), (20, 4),
                  (21, 5, 32, 0), (32, 6, 1, 5), (59, 6, 12, 1), (49, 4, 10), (50, 5, 11, 7), (54, 2, 1, 0, 3), (248, 13), (61, 5, 15, 12), (253,), (56,))
    # The same with a texture of the mesh stage's, whose reads a retype changes
    drawn_lanes = lambda at: spirv(40, (17, 1), (17, 61), (14, 0, 1), (15, 5268, 1, MAIN, 0, 12), (16, 1, 17, 32, 1, 1), (71, 10, 1, 0), (71, 11, 1, 3), (71, 12, 11, 41), (71, 20, 34, 0),
                                   (71, 20, 33, at), (19, 2), (33, 3, 2), (20, 4), (21, 5, 32, 0), (22, 21, 32), (23, 22, 21, 4), (23, 23, 5, 2), (25, 24, 21, 1, 0, 0, 0, 1, 0), (27, 25, 24),
                                   (32, 26, 0, 25), (32, 6, 1, 5), (43, 5, 27, at), (44, 23, 28, 27, 27), (59, 6, 12, 1), (59, 26, 20, 0), (49, 4, 10), (50, 5, 11, 7), (54, 2, 1, 0, 3), (248, 13),
                                   (61, 5, 15, 12), (61, 25, 30, 20), (100, 24, 31, 30), (95, 22, 32, 31, 28, 2, 27), (253,), (56,))
    patches = lambda model, mode, at: spirv(20, (17, 1), (17, 3), (14, 0, 1), (15, model, 1, MAIN, 0), (16, 1, *mode), (71, 12, 2), (72, 12, 0, 35, 0), (71, 15, 34, 0), (71, 15, 33, at), (19, 2),
                                            (33, 3, 2), (22, 4, 32), (23, 5, 4, 4), (30, 12, 5), (32, 13, 2, 12), (59, 13, 15, 2), (54, 2, 1, 0, 3), (248, 7), (253,), (56,))
    # A compute shader that reads and writes a float image of unknown format, which a retype changes
    floats = lambda at: spirv(40, (17, 1), (17, 55), (17, 56), (14, 0, 1), (15, 5, 1, MAIN, 0), (16, 1, 17, 8, 8, 1), (71, 20, 34, 0), (71, 20, 33, at), (19, 2), (33, 3, 2), (21, 4, 32, 0), (23, 5, 4, 2), (22, 6, 32),
                              (23, 7, 6, 4), (25, 8, 6, 1, 0, 0, 0, 2, 0), (32, 9, 0, 8), (43, 4, 10, 0), (44, 5, 11, 10, 10), (59, 9, 20, 0), (54, 2, 1, 0, 3), (248, 12), (61, 8, 13, 20),
                              (98, 7, 14, 13, 11), (99, 13, 11, 14), (253,), (56,))
    outputs = lambda index: spirv(40, (17, 1), (14, 0, 1), (15, 4, 1, MAIN, 0, 20, 21), (71, 20, 30, 0), (71, 21, 30, 1), *index, (19, 2), (33, 3, 2), (22, 4, 32), (23, 5, 4, 4), (32, 6, 3, 5),
                                  (59, 6, 20, 3), (59, 6, 21, 3), (54, 2, 1, 0, 3), (248, 7), (253,), (56,))
    kill = spirv(40, (17, 1), (14, 0, 1), (15, 4, 1, MAIN, 0, 20), (71, 20, 30, 0), (19, 2), (33, 3, 2), (22, 4, 32), (43, 4, 8, 0), (32, 6, 3, 4), (59, 6, 20, 3), (54, 2, 1, 0, 3),
                 (248, 7), (252,), (248, 9), (207, 4, 10, 8), (62, 20, 10), (253,), (56,))
    return [('GS_WRITES', writes(())), ('GS_WRITES_TWICE', writes(((16, 1, 0, 2),))), ('CS_TEXEL_ATOMICS', texels), ('MESH_LANE_CONSTANTS', lanes), ('FS_DUAL', outputs(())),
            ('FS_DUAL_INDEXED', outputs(((71, 21, 32, 1),))), ('FS_EARLY_KILL', kill),
            *((f'MESH_LANES_DRAWN_{n}', drawn_lanes(n)) for n in range(6)), *((f'CS_FLOAT_IMAGE_{n}', floats(n)) for n in range(4)), *((f'TCS_{n}', patches(1, (26, 3 + n), 64 + n)) for n in range(2)),
            *((f'TES_{n}', patches(2, (22 + 2 * n,), 128 + n)) for n in range(2))]


def handle_program(r: Random) -> list[int]:
    """Handles of c2 (and a few that are not) reach an array of textures through moves, selects, phis and registers: half of them in blocks
    with any branches, half in nested conditions and loops, whose few conditions decide which stores a read can meet"""
    main, c2, other, textures, samplers, std, integer, boolean, void, function, pointer = range(1, 12)
    registers, numbers = (12, 13, 14), {n: 20 + i for i, n in enumerate((0, 1, 2, 3, 4, 7, 17, 18, 24, 30, 150, 0xfffff, 31))}
    labels = [60 + i for i in range(r.randint(1, 9))]
    ids = iter(range(100, 100000))
    values, conditions, code = [numbers[31]], [boolean], []

    def value(op: int, *operands: int) -> int:
        code.append((op, integer, v := next(ids), *operands))
        values.append(v)
        return v

    def any_value() -> int:
        return r.choice(values[-6:])

    def instruction() -> None:
        kind = r.choices(range(11), (30, 2, 18, 6, 4, 9, 4, 11, 13, 11, 4))[0]
        if kind == 0:
            row = numbers[r.choice((2, 7, 17, 24, 30))] if r.random() < 0.97 else r.choice((numbers[18], numbers[150], numbers[1], any_value()))
            code.append((r.choice((65, 66)), pointer, at := next(ids), c2, numbers[0 if r.random() < 0.99 else 1], row, numbers[r.choice((0, 2) if r.random() < 0.97 else (1, 3, 4))]))
            value(61, at)
        elif kind == 1:
            code.append((65, pointer, at := next(ids), other, numbers[0], numbers[2], numbers[0]))
            value(61, at)
        elif kind == 2: value(r.choice((197, 198, 199, 194, 195, 196, 128) if r.random() < 0.98 else (130, 132)), any_value(), any_value())
        elif kind == 3: value(r.choice((124, 113, 114, 83)), any_value())
        elif kind == 4: value(r.choice((201, 202)), any_value(), numbers[0], numbers[7])
        elif kind == 5:
            code.append((r.choice((170, 171, 177, 186)), boolean, c := next(ids), any_value(), any_value()))
            conditions.append(c)
        elif kind == 6:
            code.append((168, boolean, c := next(ids), r.choice(conditions)))
            conditions.append(c)
        elif kind == 7: value(169, r.choice(conditions), any_value(), any_value())
        elif kind == 8: code.append((62, r.choice(registers), any_value()))
        elif kind == 9: value(61, r.choice(registers))
        else: value(12, std, r.choice((38, 39, 41, 42) if r.random() < 0.95 else (8, 37)), any_value(), numbers[31])

    def condition() -> int:
        if len(conditions) < 3 or r.random() < 0.15:
            code.append((170, boolean, c := next(ids), numbers[1], numbers[2]))
            conditions.append(c)
        if r.random() < 0.25:
            code.append((168, boolean, c := next(ids), r.choice(conditions[1:])))
            conditions.append(c)
        return r.choice(conditions[1:])

    def handle(good: bool) -> int:
        code.append((65, pointer, at := next(ids), c2 if good else other, numbers[0], numbers[24], numbers[0]))
        return value(61, at)

    def read() -> None:
        v = value(61, registers[0])
        if r.random() < 0.3: v = value(169, condition(), v, handle(r.random() < 0.7))
        code.append((65, pointer, next(ids), textures, v))

    def nested(depth: int) -> None:
        for _ in range(r.randint(1, 3)):
            kind = r.random()
            if kind < 0.3: code.append((62, registers[0], handle(r.random() < 0.6)))
            elif kind < 0.4: read()
            elif depth and kind < 0.85:
                c, yes, no, after = condition(), next(ids), next(ids), next(ids)
                both = r.random() < 0.5
                code.append((250, c, yes, no if both else after))
                sides = []
                for label in (yes, no)[:1 + both]:
                    code.append((248, label))
                    nested(depth - 1)
                    sides += [handle(r.random() < 0.7), [x[1] for x in code if x[0] == 248][-1]]   # (the block the side ends in)
                    code.append((249, after))
                code.append((248, after))
                if both and r.random() < 0.3:
                    v = value(245, *sides)
                    code.append((62, registers[0], v))
            elif depth:
                head, after = next(ids), next(ids)
                code.extend(((249, head), (248, head)))
                nested(depth - 1)
                code.extend(((250, condition(), *r.sample((head, after), 2)), (248, after)))

    if r.random() < 0.5:
        code += [(248, labels[0]), *((59, pointer, v, 7) for v in registers), (62, registers[0], numbers[0])]
        nested(3)
        c, yes, after = condition(), next(ids), next(ids)
        code += [(250, c, yes, after), (248, yes)]
        read()
        code += [(249, after), (248, after), (253,)]
        labels = []
    for at, label in enumerate(labels):
        code.append((248, label))
        if not at: code += [(59, pointer, v, 7) for v in registers]
        elif r.random() < 0.3: value(245, *(x for _ in range(r.randint(1, 3)) for x in (any_value(), r.choice(labels[:at + 1]))))
        for _ in range(r.randint(0, 6)): instruction()
        if at == len(labels) - 1 or r.random() < 0.2:
            code.append((65, pointer, next(ids), textures if r.random() < 0.9 else samplers, any_value()))
        later = labels[at + 1:] or [label]
        if r.random() < 0.15: later = labels
        way = r.random()
        if at == len(labels) - 1 and way < 0.8 or way < 0.05: code.append((253,))
        elif way < 0.5: code.append((249, later[0]))
        elif way < 0.95: code += [(247, r.choice(later), 0), (250, r.choice(conditions), r.choice(later), r.choice(later))]
        else: code.append((251, any_value(), r.choice(later), 0, r.choice(later), 1, r.choice(later)))
    places = [x for v, b in ((c2, 13), (other, 12), (textures, 5), (samplers, 6)) for x in ((71, v, 34, 0), (71, v, 33, b))]
    return spirv(next(ids), (17, 1), (11, std, 0x4c534c47, 0x6474732e, 0x3035342e, 0), (14, 0, 1), (15, 0, main, MAIN, 0), *places, (19, void), (33, function, void),
                 (21, integer, 32, 0), (20, boolean), (32, pointer, 7, integer), *((43, integer, v, n) for n, v in numbers.items()), (59, pointer, c2, 2), (59, pointer, other, 2),
                 (59, pointer, textures, 0), (59, pointer, samplers, 0), (54, void, main, 0, function), *code, (56,))


def handle_modules(root: Path) -> list[tuple[str, list[int], object]]:
    """Modules with arrays of dynamic texture handles: made ones, and the repository's with a few operands exchanged"""
    r, out = Random(1), []
    binds = [(5, 4, 32, 5), (6, 0, 32, 0), (12, 6, 1, 0), (13, 6, 1, 0)]
    for i in range(2400):
        takes = [b for b in binds if b[0] == 5 or r.random() < 0.95]
        out.append((f'DS_MADE{i}', handle_program(r), SimpleNamespace(stage=0, caps=set(), local=(1, 1, 1), outs=[], ins=[], binds=takes)))
    for name, words in modules(root):
        if not name.startswith('DS_'): continue
        body = [at for at in range(5, len(words)) if words[at] == 5 << 16 | 54][0]
        for i in range(60):
            other, at = list(words), body
            while at < len(words):
                n = words[at] >> 16
                if n > 1 and r.random() < 0.06: other[at + r.randrange(1, n)] = r.randrange(1, words[3])
                at += n
            out.append((f'{name}_{i}', other, Module(words)))
    return out


class Module:
    """What the binding records of a module are made from"""
    def __init__(self, words: list[int]):
        self.stage, self.caps, self.local, self.outs, self.ins = 5, set(), (1, 1, 1), [], []
        deco: dict[int, dict[int, int]] = {}
        types: dict[int, tuple] = {}
        consts: dict[int, int] = {}
        variables = []
        at = 5
        while at < len(words) and words[at] >> 16:
            ins = words[at:at + (words[at] >> 16)]
            op = ins[0] & 0xffff
            if op == 17: self.caps.add(ins[1])
            elif op == 15: self.stage = MODELS.get(ins[1], 5)
            elif op == 16 and ins[2] == 17: self.local = tuple(ins[3:6])
            elif op == 71: deco.setdefault(ins[1], {})[ins[2]] = ins[3] if len(ins) > 3 else 1
            elif 19 <= op <= 33: types[ins[1]] = (op, *ins[2:])
            elif op == 43: consts[ins[2]] = ins[3]
            elif op == 59: variables.append((ins[1], ins[2], ins[3]))
            at += words[at] >> 16
        self.binds = []   # (binding, desc, count, dim)
        for pointer, var, storage in variables:
            d = deco.get(var, {})
            if storage in (1, 3) and 30 in d: (self.ins if storage == 1 else self.outs).append(d[30])
            if d.get(34, 1) != 0 or 33 not in d: continue
            t, count = types[types[pointer][2]], 1
            block = deco.get(types[pointer][2], {})
            if t[0] in (28, 29): count, t = consts.get(t[2], 0) if t[0] == 28 else 0, types[t[1]]
            dim = 0
            if t[0] == 27: desc, image = 1, types[t[1]]
            elif t[0] == 26: desc, image = 0, None
            elif t[0] == 25: desc, image = ({(5, 2): 5, (5, 1): 4}.get((t[2], t[6]), 3 if t[6] == 2 else 2)), t
            else: desc, image = 6 if storage == 2 and 3 not in block else 7, None
            if image: dim = image[2] & 7 | (8 if image[4] else 0) | (16 if image[5] else 0) | (32 if image[3] == 1 else 0)
            self.binds.append((d[33], desc, count, dim))
        self.binds.sort()


def bind(kind, desc, binding, flags=0, count=1, reg=0, off=0, skind=0, dim=0, sreg=-1, soff=0, step=0, size=0, set_=0) -> bytes:
    return struct.pack('<BBHBBHhHBBhHHI', kind, desc, binding, set_, flags, count, reg, off, skind, dim, sreg, soff, step, size)


def records(name: str, m: Module, take: int) -> list[bytes]:
    """take: which of several ways to name what fills the bindings"""
    if name.startswith('CS_IMG_UBO'):
        return [bind(DRVCB, 7, 0), bind(UBO_PTR, 7, 1, reg=3), bind(IMG, 3, 4, NOSLOT, 32, reg=-1, dim=1)][:3 if take != 2 else 2]
    if name == 'CS_GMEM_BYPASS':
        return [bind(CBUF, 6, 1), bind(SBUF_UBO, 7, 2, reg=0, off=32), bind(GMEM_MAP if take != 2 else SBUF, 7, 3)]
    out, first, uniforms = [], min((b[0] for b in m.binds), default=0) // 64 * 64, [b[0] for b in m.binds if b[1] == 6]
    if name.startswith('DS_'):
        for b, desc, count, dim in m.binds:
            kind = {4: TEX_DYN, 2: TEX_DYN, 3: TEX_DYN, 5: TEX_DYN, 1: TEX_DYN, 0: SAMP_DYN}.get(desc)
            out.append(bind(kind, desc, b, count=count, dim=dim) if kind and count > 1 else bind(DRVCB, desc, b, reg=2) if desc == 6 and b == 13 else bind(CBUF, desc, b, reg=1))
        return out
    for b, desc, count, dim in m.binds:
        n = b - first
        if desc == 6: out.append(bind(CBUF, 6, b, reg=n))
        elif desc == 7: out.append(bind((SBUF_UBO, SBUF, SPILL if m.stage == 5 else SBUF)[(take + n) % 3], 7, b, RW * (n & 1), reg=n % 8, off=16 * n, size=256))
        elif desc == 1 and count > 1 and uniforms:
            skind = (SAMP, SAMP_UBO, SAMP_TEX, SAMP_ID, SAMP_UBO)[take % 5]
            reg = uniforms[0] - first
            out.append(bind(TEX_UBO, 1, b, SAMP_RAW if take == 4 else 0, count, reg, 16, skind, dim, reg if skind == SAMP_UBO else 2, 16 if skind == SAMP_UBO else 0, (0, 8, 24)[take // 2 % 3]))
        elif desc == 1: out.append(bind(TEX, 1, b, reg=n % 32, skind=SAMP, dim=dim, sreg=n % 32, count=max(count, 1)))
        elif desc in (3, 5): out.append(bind(IMG, desc, b, (NOSLOT if count > 1 else 0) | ATOMIC * (take == 1), max(count, 1), -1 if count > 1 else n % 8, dim=dim))
        elif desc == 4: out.append(bind(TBUF, 4, b, reg=n % 32, count=max(count, 1), dim=5))
        else: out.append(bind(SAMP if desc == 0 else TEX, desc, b, reg=n % 32, count=max(count, 1), dim=dim))
    if take == 5: out.append(bind(UNKNOWN, 7, first + 63))
    if take == 1: out.append(bind(TEX, 1, 0, set_=1, count=0))
    return out


def library(root: Path, chain: bytes, vk_chain: bytes, game: bytes, abi: bytes, part: int = 0) -> bytes:
    """part 0: the game's; 1: a mod's, whose keys the game's lacks (and a few it has); 2: the handle modules"""
    entries, binds, mods, blob = [], [], [], bytearray()

    def module(data: bytes, variant: int, codec: int = 0, size: int | None = None) -> None:
        mods.append(struct.pack('<IIIBBH', len(blob), size or len(data), len(data), variant, codec, 0))
        blob.extend(data + bytes(-len(data) % 16))

    def entry(name: str, words: list[int], m: Module, take: int) -> None:
        key = zlib.crc32(f'{name}/{take}'.encode()) << 32 | zlib.crc32(f'{take}/{name}'.encode())
        flags = GL_DEPTH * (m.stage in (0, 2, 3, 7)) | ALPHA_TEST * (m.stage == 4 and take & 1)
        natural = bool(m.caps & set(range(61, 70)))
        flags |= SUBGROUP * (natural != (take == 3)) | MESH_PRIM * (5283 in m.caps and m.stage == 4) | EARLY_Z * (take == 2)
        flags |= {6: PASSTHROUGH, 7: INTERLOCK}.get(take, 0)
        outs = sum({1 << o for o in m.outs if o < 8}) if m.stage == 4 else 0
        ins = sum({1 << i for i in m.ins if i < 32}) if m.stage == 0 else 0
        data = struct.pack(f'<{len(words)}I', *words)
        first, first_bind = len(mods), len(binds)
        if take == 8: module(b'no zstd frame', 0, 1, len(data))   # refused by the decoder
        elif take == 9: module(data[:len(data) // 8 * 4], 0)   # cut
        elif take == 4: module(b'DONE' + data, 0, 1, len(data))   # what the stand-in decoder unpacks
        else: module(data, 0)
        if m.stage == 4 and take in (1, 2): module(data, 1); module(data, 2)
        if m.stage == 4 and take == 2: module(data, 3)
        if m.stage == 5 and take in (0, 3): module(data, 4)
        binds.extend(records(name, m, take))
        c1 = bytes(range(16 * take, 16 * take + 48)) if take in (1, 3) else b''
        at = len(blob)
        blob.extend(c1)
        types = 0x5555 & (zlib.crc32(name.encode()) if take == 3 else 0)
        entries.append((key, struct.pack('<QQBBHIIHH3HBBIIIIII', key, 0, m.stage, len(mods) - first, flags, first, first_bind, len(binds) - first_bind, types,
                                         *(min(x, 0xffff) for x in m.local), outs, outs & 0x55 if take == 2 else 0, 0, at, len(c1), ins, 0, 0)))

    for name, words, m in handle_modules(root) if part == 2 else ():
        entry(name, words, m, 0)
    for at, (name, words) in enumerate(modules(root) if part < 2 else ()):
        m = Module(words)
        for take in range(10):
            if (part == 1) == (take == 9 or at % 7 == 3) or (part == 1 and take == 0):
                if take < 6 or take == 9 or (at + take) % 5 == 0: entry(name, words, m, take)
    entries.sort()
    at = 128
    tables = []
    for size, count in ((64, len(entries)), (24, len(binds)), (16, len(mods))):
        tables += [count, at]
        at += size * count + (-size * count) % 16
    head = struct.pack('<II16s16s16s16s6IQQHH12s', 0x4B56534D, 1, chain, vk_chain, game, b'inputs', *tables, at, len(blob), 64, 64, abi)
    out = bytearray(head)
    for rows, size in ((entries, 64), (binds, 24), (mods, 16)):
        out += b''.join(r[1] if isinstance(r, tuple) else r for r in rows)
        out += bytes(-len(out) % 16)
    return bytes(out + blob)


def changed(lib: bytes, **fields: bytes) -> bytes:
    """lib with other fields in its header"""
    out = bytearray(lib)
    for name, value in fields.items():
        at, size = {'chain': (8, 16), 'vk_chain': (24, 16), 'game': (40, 16), 'align': (114, 2), 'abi': (116, 12)}[name]
        out[at:at + size] = value.ljust(size, b'\0')
    return bytes(out)


def packs(to: Path, lib: bytes, vk_chain: str) -> None:
    """Pack folders whose shaders are this version's, another's, or none the replay can read (the scenes of inputs.c)"""
    other, none = {'vk_chain': b'older'}, {'vk_chain': b'older', 'abi': b''}
    near, far, unknown = ({**other, 'abi': a} for a in (b'3d4e8bb1e1e8', b'674db0a4ff79', b'0123456789ab'))
    for pack, versions in {
        'own': {vk_chain: ({}, 1)},
        'same': {'a': (other, 100), 'b': ({**other, 'chain': b'another'}, 300), 'c': (other, 200), 'd': ({'game': b'OTHER'}, 900)},
        'compatible': {'a': (near, 100), 'b': (far, 200), 'c': (none, 900)},
        'both': {'a': (far, 900), 'b': (other, 100)},
        'unnamed': {vk_chain: ({'game': b'OTHER'}, 900), 'a': (none, 100), 'b': (none, 200)},
        'unknown': {'a': (unknown, 100)},
        'cut': {vk_chain: (None, 900), 'a': (other, 100)},
        'empty': {},
    }.items():
        shaders = to / pack / 'shaders'
        (shaders / 'v-nothing').mkdir(parents=True)
        (shaders / 'notes').mkdir()
        for version, (fields, time) in versions.items():
            file = shaders / f'v-{version}' / 'dmsh_vk.lib'
            file.parent.mkdir()
            file.write_bytes(lib[:100] if fields is None else changed(lib, **fields))
            os.utime(file, (time, time))
