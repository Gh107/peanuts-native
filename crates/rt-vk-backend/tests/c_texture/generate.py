#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Makes sums.txt: check sums of what the C of vka_tex.c and vka_tbuf.c made of the inputs of inputs.c (formats, sampler IDs, buffer textures, texels read back, first uses, compute passes, learned view formats, the pool's tables, images made, uploads with their content, images given another VkImage): every
Vulkan call with its values and in its order, every answer and every log line.

The C is cut out as it was in BASE, before this part moved to this crate, and built with the stand-ins of stubs.c. With --new the same inputs go
through what is left of it today and the Rust it calls. Needs gcc or clang on x86_64 Linux (CC names another one), and git with BASE in its
history but for --new. BASE_LIB is librt_host.a as BASE makes it: that C calls the Rust of its day.

  generate.py BASE_LIB           write sums.txt
  generate.py --check BASE_LIB   exit 1 if sums.txt is not what the C of BASE makes
  generate.py --new LIB          check today's implementation, including the promoted view pairs below
  --time                  instead: nanoseconds a call of what every draw asks for"""
import os
import runpy
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
C_STATE = runpy.run_path(str(HERE.parent / 'c_state/generate.py'))
INCLUDES, VKA, between = C_STATE['INCLUDES'], C_STATE['VKA'], C_STATE['between']
BASE = '3164e624df'


def program(new: bool) -> str:
    """The file to compile"""
    def read(path: str) -> str:
        if new:
            return (ROOT / VKA / path).read_text(encoding='utf-8')
        return subprocess.run(['git', 'show', f'{BASE}:{VKA}/{path}'], cwd=ROOT, capture_output=True, check=True).stdout.decode('utf-8')
    header = read('vka.h')
    # (today's writes wait for the frame's tail first, DM_NVN_TAIL_RELEASE: off here)
    write = 'pool_write((uint32_t)nw, w, &g_tmu);' if new else 'vk.vkUpdateDescriptorSets(V.dev, (uint32_t)nw, w, 0, NULL);'
    tex, end = read('vka_tex.c'), f'    if (nw) {write}\n    pthread_mutex_unlock(&g_tmu);'
    first = ''.join([
        (HERE / 'firsts.c').read_text(encoding='utf-8'),
        between(tex, 'static inline int tex_sparse_plain_all_on(', '}'), '}\n',
        between(tex, 'static int compressed(', 'uint64_t vka_n_bar;'),
        between(tex, 'static int sparse_sampled(', 'static int sparse_gpu(' if new else "// A sparse pool's SPARSE texture whose content"),
        between(tex, 'enum { ST_ZERO', 'int nvn_flushed('),
        between(tex, 'static int mem_any(', 'static uint64_t g_st_up'),
        between(tex, 'static int mem_any_mapped(', 'static _Thread_local int g_first_sampled;' if new else '// Switch 2 (NVN2) memory is coherent'),
    ])
    def swaps(scale: str) -> list[str]:
        """The places that give an image another VkImage"""
        why = between(scale, 'static PnTexRsDeny g_rs_deny;' if new else 'static vkrs_deny g_rs_deny;', 'static int rs_blit_ok(')
        return [
            between(header, 'enum { RS_WHY_PASS_MIX', 'extern vka_rs_stat vka_rs_st;'), '' if new else '#include "vka_soft.h"\n', (HERE / 'swaps.c').read_text(encoding='utf-8'),
            between(tex, 'void vka_img_barrier(', '}') + '}\n' if new else '',
            'typedef PnTexView view_ent;\n' if new else between(tex, 'typedef struct view_ent {', 'typedef const PnTexMapEnt') + between(tex, 'static void img_destroy(void *arg) {', 'static inline void im_unhold_locked('),
            between(tex, '// im gets n\'s VkImage in place' if new else 'static int img_rebase(', '// A sparse texture whose pages'),
            between(tex, 'static int ds_here(', 'static void rewrite_pool_slots_now('), between(tex, 'static int soft_harden(', '}'), '}\n',
            between(tex, 'static int astc_demote_locked(vka_img *im, VkCommandBuffer cb, const char *why, int will_reupload, uint32_t extra_flags, int bl_pool,\n                              VkImage *old_img_out, VkFormat *old_vk_out, VkImageUsageFlags *old_usage_out, int *old_inited_out) {', 'int vka_tex_demote_astc('),
            between(tex, 'static int img_swap_in(', '}'), '}\n', why, between(scale, 'static void rs_event(', 'int vka_tex_rs_can('),
        ]
    images = [between(tex, 'static PnMemIfCensus *g_ifam;', 'uint64_t nvn_sparse_gen(void);')]
    if new:
        parts = [
            between(header, 'typedef PnFormatPlan vka_fmt;', "// An image's memory"),
            between(tex, 'static VkFormatFeatureFlags feats(', 'static inline int tex_epoch_default('),
            '#define buf_feats pn_vkb_tex_buffer_features\n',
            between(header, 'static inline VkBufferView vka_tbuf_view(', 'int vka_tex_id_pending(int id);'),
            between(header, 'static inline VkSampler vka_samp_id_rec(', 'int vka_tex_img_samp_rec('),
            'static const _Atomic uint32_t *g_tver, *g_sver;\nstatic void vka_rs_init(void) {}\n',
            (HERE / 'reads.c').read_text(encoding='utf-8'),
            (HERE / 'passes.c').read_text(encoding='utf-8'),
            first,
            (HERE / 'pools.c').read_text(encoding='utf-8'),
            (HERE / 'images.c').read_text(encoding='utf-8'),
            'static _Thread_local int t_vl_run;\n', between(tex, 'static int same_shape(', 'uint64_t nvn_pool_live('), *images,
            between(tex, 'static int sparse_gpu(', "// Where a new image's content"),
            (HERE / 'uploads.c').read_text(encoding='utf-8'),
            between(header, '#define VKA_POOL_FB_SET 2', 'VkImageView vka_view('),
            between(header, 'static inline VkDescriptorSet vka_bindless_set(', 'void vka_barrier_at('),
            ''.join(line for line in header.splitlines(True) if line.startswith(('static inline void vka_tex_bindless_ready(', 'static inline void vka_tex_slot_counts('))),
            between(tex, '// ---------- Samplers and buffer textures', '// ---------- Descriptor tables'),
            between(tex, 'static int upload_rows_tracked(', 'static int astc_demote_locked('), between(tex, 'static void upload_(vka_img *im, const tex_t *t, VkCommandBuffer cb, uint64_t *nbytes) {', '// The object each serial'),
            *swaps(read('vka_resscale.inc')),
            between(tex, '// ---------- Texture pool reads (DM_VK_POOL_FB) ----------', 'static void treg('),
            between(tex, '_Static_assert(sizeof(PnTexSampler)', 'void gpb_set_tex_pool_n('),
            between(tex, 'void gpb_read_texels(', '#endif'),
            between(tex, 'int vka_tex_b2t_mirror(', 'static void img_written('),
            between(tex, 'typedef struct { const tex_t *t; const uint8_t *c; } first_storage;', 'static uint64_t mem_hash('),
            between(tex, 'static PnTexFirst first_mode(', 'static void img_first_use('),
            '#define samp_id pn_vkb_samp_for_view\n#define fb_pin_of pn_vkb_samp_pin\n#define vka_samp_peek pn_vkb_samp_describe\n#define vka_tbuf_wrote pn_vkb_tbuf_wrote\n',
        ]
        slots = between(tex, '    PnVkbSamplerSlot ss[BATCH];', end)
    else:
        tbuf, scale, astc = read('vka_tbuf.c'), read('vka_resscale.inc'), read('vka_bcn_fallback.c')
        parts = [
            between(header, 'typedef struct {\n    VkFormat vk;', "// An image's memory"),
            '#include "vka_fmtlist.h"\ntypedef struct vks_img vks_img;\n', between(header, 'typedef struct { VkDeviceMemory dm;', 'VkResult vka_imem_bind('), between(header, 'typedef struct vka_img {', '} vka_img;'), '} vka_img;\n',
            between(tex, 'static VkFormatFeatureFlags feats(', 'static inline int tex_epoch_default('),
            between(tex, 'static int fmt_of_slow(int nf, vka_fmt *o);', 'static VkImageAspectFlags aspect_of('),
            between(tex, 'static VkFormatFeatureFlags buf_feats(', 'int vka_tex_id_tbuf('),
            'static _Atomic uint32_t *g_sver;\nstatic void vka_tex_init(void) {}\n',
            between(tex, 'static samp_par *g_sreg;', 'static VkDescriptorSetLayout g_dsl;'),
            between(tex, 'typedef struct { samp_par p; VkSampler s; } samp_ent;', 'static VkImageView g_null_view;'),
            between(tex, 'static void dirty(int **list, int *n, int *cap, uint8_t **flag, int nslots, int id) {', 'static void treg('),
            between(tex, 'void gpb_reg_samp(', 'void gpb_set_tex_pool_n('),
            between(tex, 'static VkSamplerAddressMode wrap(', 'static VkComponentSwizzle swz1('),
            between(tex, 'static int sampler_pin(', '// The sampler a sampled view is read through'),
            between(tex, 'static int fb_pin_of(', '// PEANUTS(upstream-candidate) end'),
            between(tex, 'static VkSampler samp_id(int id, VkFormat fmt, int *pin) {', '// PEANUTS: combined image+sampler'),
            between(tex, 'void vka_samp_peek(', '// PEANUTS: DM_VK_IMG_DUMP='),
            between(tex, 'VkSampler vka_samp_default(void) {', '// PEANUTS: DM_VK_REUP_SAME'),
            tbuf[tbuf.index('enum { ROW = 16384'):],
            (HERE / 'reads.c').read_text(encoding='utf-8'),
            between(tex, 'void vka_img_barrier(', '// ---------- Images by serial'),
            scale[scale.index('static struct { VkImage img; VkDeviceMemory dm; VkFormat f; uint32_t w, h; } g_rs_rt;'):],
            tex[tex.index('static pthread_mutex_t g_rtmu'):tex.rindex('#endif')],
            first,
            'static _Thread_local int g_tf_first, g_tf_empty, g_tf_rule, g_tf_rkey;\n',
            'static _Thread_local int t_vl_run;\nstatic const char *tex_temp_dir(void) { return getenv("DM_TEMP"); }\n',
            between(tex, 'static int g_vl_loaded;', 'uint64_t nvn_pool_live('),
            between(tex, 'static int storage_sampled_content(', 'static uint64_t mem_hash('),
            between(tex, 'static int first_mode(', 'static void img_first_use('),
            (HERE / 'passes.c').read_text(encoding='utf-8'),
            (HERE / 'pools.c').read_text(encoding='utf-8'),
            '#include "vka_poolslot.h"\n',
            between(tex, 'static VkDescriptorSetLayout g_dsl;', 'typedef struct { samp_par p; VkSampler s; } samp_ent;'),
            between(header, '#define VKA_POOL_FB_SET 2', 'VkDescriptorSetLayout vka_pfb_layout('),
            between(tex, 'enum { PFB_BYTES = 1 << 17', 'static void dirty(int **list, int *n, int *cap, uint8_t **flag, int nslots, int id) {'),
            '#include "vka_block_linear_spv.h"\n',
            astc[astc.index('typedef struct {\n    uint32_t nvn_format, width'):astc.rindex('#endif\n#endif')],
            between(tex, 'static int tiled_wb_kind(', 'static void img_written_core('),
            (HERE / 'images.c').read_text(encoding='utf-8'),
            between(tex, 'static VkImageAspectFlags aspect_of(', 'static int compressed('), between(tex, 'static void astc_log_summary_buf(', '// Since start, for'),
            between(tex, 'static int img_lists(', '// PEANUTS: a pair a declared-format'), between(tex, 'static int same_shape(', '// ---------- Learned view formats'), *images,
            between(tex, 'static unsigned pool_flags(', '//'), between(tex, 'static int sparse_gpu(', "// Where a new image's content"), between(tex, 'static VkFormat class_twin(VkFormat v, int cls) {', '}'), '}\n',
            (HERE / 'uploads.c').read_text(encoding='utf-8'), between(tex, 'static void astc_view_destroy(', 'static void astc_log_summary_buf('),
            between(astc, 'int vka_bcn_fallback_decode(', '}'), '}\n',
            between(tex, 'static int tbuf_rows_from(', '// DM_VK_GW_ROWS'), between(tex, 'static int upload_rows_tracked(', 'static int upload_bcn_astc('),
            between(tex, 'static void upload_(vka_img *im, const tex_t *t, VkCommandBuffer cb, uint64_t *nbytes);', 'static int img_own('),
            between(tex, 'typedef struct {\n    VkBuffer buf;\n    VkBufferImageCopy copy;', '// The object each serial'), *swaps(scale),
        ]
        slots = between(tex, '    for (int k = 0; k < g_nsd; k++) {', end)
    return ''.join([
        '#define NEW 1\n' if new else '',
        (HERE / 'stubs.c').read_text(encoding='utf-8'),
        *parts,
        between(tex, 'int vka_cap_sreg(', 'int vka_cap_cpuw('),
        'static void write_slots(uint32_t g_nsamp_slots) {\n'
        '#define pn_vkb_pool_slots(k) g_nsamp_slots\n#define pool_write(n, w, held) vk.vkUpdateDescriptorSets(V.dev, n, w, 0, NULL)\n    enum { BATCH = 64 }; VkWriteDescriptorSet w[BATCH]; VkDescriptorImageInfo ii[BATCH]; int nw = 0;\n', slots,
        '    if (nw) vk.vkUpdateDescriptorSets(V.dev, (uint32_t)nw, w, 0, NULL);\n#undef pn_vkb_pool_slots\n}\n',
        (HERE / 'inputs.c').read_text(encoding='utf-8'),
    ])


def generate(lib: str, new: bool, time: bool) -> str:
    with tempfile.TemporaryDirectory() as tmp:
        src, exe, root = Path(tmp) / 'texture.c', Path(tmp) / 'texture', ROOT
        if not new:   # the headers and the storage layout as BASE has them, too
            root = Path(tmp) / 'base'
            root.mkdir()
            tar = subprocess.run(['git', 'archive', BASE, 'engine/include', 'engine/gfx', 'third_party/vulkan-headers/include'], cwd=ROOT, capture_output=True, check=True).stdout
            subprocess.run(['tar', '-x', '-C', str(root)], input=tar, check=True)
        src.write_text(program(new), encoding='utf-8')
        if keep := os.environ.get('KEEP'):
            Path(keep).write_text(program(new), encoding='utf-8')
        flags = ['-O2'] if time else ['-O1', '-fsanitize=address,undefined']
        subprocess.run([os.environ.get('CC', 'cc'), '-w', *flags, '-fno-strict-aliasing', '-ffunction-sections', '-Wl,--gc-sections', *(f'-I{root / i}' for i in INCLUDES),
                        str(src), *([] if new else [str(root / 'engine/gfx/nvn/nvn_tex.c')]), lib, '-o', str(exe), '-lm', '-lpthread', '-ldl'], check=True)
        # what is kept by the process on purpose is no leak
        env = {**os.environ, 'ASAN_OPTIONS': 'detect_leaks=0'}
        return subprocess.run([str(exe), *(['time'] if time else [])], stdout=subprocess.PIPE, check=True, env=env).stdout.decode('utf-8')


def main() -> int:
    args, path = sys.argv[1:], HERE / 'sums.txt'
    out = generate(next(a for a in args if not a.startswith('--')), '--new' in args, '--time' in args)
    if '--time' in args:
        print(out, end='')
        return 0
    if not {'--new', '--check'} & set(args):
        path.write_text(out, encoding='utf-8', newline='\n')
        return 0
    was, now = path.read_text(encoding='utf-8').split('\n'), out.split('\n')
    if '--new' in args:
        # The old C kept the first run-only flag forever. A later persistent use
        # now saves the pair. Only the two writable folders gain entries.
        promoted = {
            '387 pairs kept ea651ab59263f0b1': '455 pairs kept f21e386fc22eb9b7',
            '380 pairs kept 615bba8217006a84': '450 pairs kept 7c66105cd8670edd',
        }
        was = [promoted.get(line, line) for line in was]
    first = next((f'{w} | {n}' for w, n in zip(was, now) if w != n), None)
    print('sums.txt: ' + ('ok' if was == now else f'not what is made, first: {first}'))
    return 0 if was == now else 1


if __name__ == '__main__':
    raise SystemExit(main())
