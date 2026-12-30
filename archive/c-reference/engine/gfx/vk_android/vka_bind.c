// The binding walker (vka_bind.h): nvn_mtl.m encode_args' sources for each binding kind, written once for the Vulkan replay and its Mac test
// Thin C ABI bridge to crates/rt-pso/src/bind_walk.rs (engine/include/pn_pso.h).
#include "vka_bind.h"
#include "../../include/pn_pso.h"
#include "../../include/pn_vk_backend.h"
#include <stddef.h>

_Static_assert(DMSH_C2_TEX + DMSH_C2_ROW * DMSH_C2_TEX_SLOTS == DMSH_C2_SEPTEX && DMSH_C2_SEPTEX + DMSH_C2_ROW * DMSH_C2_SEP_SLOTS == DMSH_C2_SAMP
               && DMSH_C2_SAMP + DMSH_C2_ROW * DMSH_C2_SEP_SLOTS <= DMSH_DRV_SIZE, "NVN driver handle tables");
_Static_assert(DMSH_C0_SAMPLE_BYTES == 16 && DMSH_C0_SAMPLE_INFO == DMSH_C0_SAMPLE_TABLE + 16, "pn_vkb_sample_rows writes both as one block");

// ABI constant parity between dmsh_abi.h / dmsh_abi_vk.h / vka_bind.h and rt-pso/src/bind_walk.rs
_Static_assert(PN_PSO_VKA_DRV_SIZE == DMSH_DRV_SIZE, "DMSH_DRV_SIZE");
_Static_assert(PN_PSO_VKA_PUSH_BANK == DMSH_PUSH_BANK, "DMSH_PUSH_BANK");
_Static_assert(PN_PSO_VKA_PUSH_SIZE == DMSH_PUSH_SIZE, "DMSH_PUSH_SIZE");
_Static_assert(PN_PSO_VKA_WALK_REFUSE == VKA_WALK_REFUSE, "VKA_WALK_REFUSE");
_Static_assert(PN_PSO_VKA_POOL_READS == VKA_POOL_READS, "VKA_POOL_READS");
_Static_assert(PN_PSO_VKA_POOL_DYN == VKA_POOL_DYN, "VKA_POOL_DYN");
_Static_assert(PN_PSO_VKA_BF_TABPOOL == VKA_BF_TABPOOL, "VKA_BF_TABPOOL");
_Static_assert(PN_PSO_VKA_RF_DYN == VKA_RF_DYN, "VKA_RF_DYN");
_Static_assert(PN_PSO_VKA_BF_SAMP_RAW == DMSH_VK_BF_SAMP_RAW, "DMSH_VK_BF_SAMP_RAW");
_Static_assert(PN_PSO_VKA_KIND_SHARED_SPILL == DMSH_VK_KIND_SHARED_SPILL, "DMSH_VK_KIND_SHARED_SPILL");
_Static_assert(PN_PSO_VKA_KIND_IMG_UBO == DMSH_VK_KIND_IMG_UBO, "DMSH_VK_KIND_IMG_UBO");

// Struct layout parity between C (vka_bind.h, dmsh_abi_vk.h) and Rust #[repr(C)] types (pn_pso.h)
_Static_assert(sizeof(vka_range) == sizeof(PnVkaRange), "vka_range size");
_Static_assert(offsetof(vka_range, addr) == offsetof(PnVkaRange, addr), "vka_range.addr");
_Static_assert(offsetof(vka_range, size) == offsetof(PnVkaRange, size), "vka_range.size");

_Static_assert(sizeof(vka_bstate) == sizeof(PnVkaBstate), "vka_bstate size");
_Static_assert(offsetof(vka_bstate, ubo) == offsetof(PnVkaBstate, ubo), "vka_bstate.ubo");
_Static_assert(offsetof(vka_bstate, ssbo) == offsetof(PnVkaBstate, ssbo), "vka_bstate.ssbo");
_Static_assert(offsetof(vka_bstate, tex) == offsetof(PnVkaBstate, tex), "vka_bstate.tex");
_Static_assert(offsetof(vka_bstate, samp) == offsetof(PnVkaBstate, samp), "vka_bstate.samp");
_Static_assert(offsetof(vka_bstate, img) == offsetof(PnVkaBstate, img), "vka_bstate.img");
_Static_assert(offsetof(vka_bstate, push) == offsetof(PnVkaBstate, push), "vka_bstate.push");
_Static_assert(offsetof(vka_bstate, tex_base) == offsetof(PnVkaBstate, tex_base), "vka_bstate.tex_base");
_Static_assert(offsetof(vka_bstate, samp_base) == offsetof(PnVkaBstate, samp_base), "vka_bstate.samp_base");
_Static_assert(offsetof(vka_bstate, tex_first) == offsetof(PnVkaBstate, tex_first), "vka_bstate.tex_first");
_Static_assert(offsetof(vka_bstate, samp_first) == offsetof(PnVkaBstate, samp_first), "vka_bstate.samp_first");
_Static_assert(offsetof(vka_bstate, base_instance) == offsetof(PnVkaBstate, base_instance), "vka_bstate.base_instance");
_Static_assert(offsetof(vka_bstate, dispatch) == offsetof(PnVkaBstate, dispatch), "vka_bstate.dispatch");
_Static_assert(offsetof(vka_bstate, nvn2) == offsetof(PnVkaBstate, nvn2), "vka_bstate.nvn2");
_Static_assert(offsetof(vka_bstate, samples) == offsetof(PnVkaBstate, samples), "vka_bstate.samples");

_Static_assert(sizeof(vka_res) == sizeof(PnVkaRes), "vka_res size");
_Static_assert(offsetof(vka_res, what) == offsetof(PnVkaRes, what), "vka_res.what");
_Static_assert(offsetof(vka_res, desc) == offsetof(PnVkaRes, desc), "vka_res.desc");
_Static_assert(offsetof(vka_res, flags) == offsetof(PnVkaRes, flags), "vka_res.flags");
_Static_assert(offsetof(vka_res, dim) == offsetof(PnVkaRes, dim), "vka_res.dim");
_Static_assert(offsetof(vka_res, binding) == offsetof(PnVkaRes, binding), "vka_res.binding");
_Static_assert(offsetof(vka_res, elem) == offsetof(PnVkaRes, elem), "vka_res.elem");
_Static_assert(offsetof(vka_res, bank) == offsetof(PnVkaRes, bank), "vka_res.bank");
_Static_assert(offsetof(vka_res, tid) == offsetof(PnVkaRes, tid), "vka_res.tid");
_Static_assert(offsetof(vka_res, sid) == offsetof(PnVkaRes, sid), "vka_res.sid");
_Static_assert(offsetof(vka_res, addr) == offsetof(PnVkaRes, addr), "vka_res.addr");
_Static_assert(offsetof(vka_res, size) == offsetof(PnVkaRes, size), "vka_res.size");

_Static_assert(sizeof(dmsh_vk_entry) == sizeof(PnVkaEntry), "dmsh_vk_entry size");
_Static_assert(offsetof(dmsh_vk_entry, key) == offsetof(PnVkaEntry, key), "dmsh_vk_entry.key");
_Static_assert(offsetof(dmsh_vk_entry, stage) == offsetof(PnVkaEntry, stage), "dmsh_vk_entry.stage");
_Static_assert(offsetof(dmsh_vk_entry, mod) == offsetof(PnVkaEntry, module), "dmsh_vk_entry.mod");
_Static_assert(offsetof(dmsh_vk_entry, bind) == offsetof(PnVkaEntry, bind), "dmsh_vk_entry.bind");
_Static_assert(offsetof(dmsh_vk_entry, bind_count) == offsetof(PnVkaEntry, bind_count), "dmsh_vk_entry.bind_count");
_Static_assert(offsetof(dmsh_vk_entry, c1_off) == offsetof(PnVkaEntry, c1_off), "dmsh_vk_entry.c1_off");
_Static_assert(offsetof(dmsh_vk_entry, reserved) == offsetof(PnVkaEntry, reserved), "dmsh_vk_entry.reserved");

_Static_assert(sizeof(dmsh_vk_bind) == sizeof(PnVkaBind), "dmsh_vk_bind size");
_Static_assert(offsetof(dmsh_vk_bind, kind) == offsetof(PnVkaBind, kind), "dmsh_vk_bind.kind");
_Static_assert(offsetof(dmsh_vk_bind, desc) == offsetof(PnVkaBind, desc), "dmsh_vk_bind.desc");
_Static_assert(offsetof(dmsh_vk_bind, binding) == offsetof(PnVkaBind, binding), "dmsh_vk_bind.binding");
_Static_assert(offsetof(dmsh_vk_bind, set) == offsetof(PnVkaBind, set), "dmsh_vk_bind.set");
_Static_assert(offsetof(dmsh_vk_bind, flags) == offsetof(PnVkaBind, flags), "dmsh_vk_bind.flags");
_Static_assert(offsetof(dmsh_vk_bind, count) == offsetof(PnVkaBind, count), "dmsh_vk_bind.count");
_Static_assert(offsetof(dmsh_vk_bind, reg) == offsetof(PnVkaBind, reg), "dmsh_vk_bind.reg");
_Static_assert(offsetof(dmsh_vk_bind, off) == offsetof(PnVkaBind, off), "dmsh_vk_bind.off");
_Static_assert(offsetof(dmsh_vk_bind, skind) == offsetof(PnVkaBind, skind), "dmsh_vk_bind.skind");
_Static_assert(offsetof(dmsh_vk_bind, dim) == offsetof(PnVkaBind, dim), "dmsh_vk_bind.dim");
_Static_assert(offsetof(dmsh_vk_bind, sreg) == offsetof(PnVkaBind, sreg), "dmsh_vk_bind.sreg");
_Static_assert(offsetof(dmsh_vk_bind, soff) == offsetof(PnVkaBind, soff), "dmsh_vk_bind.soff");
_Static_assert(offsetof(dmsh_vk_bind, step) == offsetof(PnVkaBind, step), "dmsh_vk_bind.step");
_Static_assert(offsetof(dmsh_vk_bind, bytes) == offsetof(PnVkaBind, bytes), "dmsh_vk_bind.bytes");

int vka_texu_elem = 1;

uint64_t vka_tex_slot(const vka_bstate *s, int st, unsigned reg) {
    return pn_pso_vka_tex_slot((const PnVkaBstate *)s, st, reg);
}

uint64_t vka_c2_handle(const vka_bstate *s, int st, unsigned b) {
    return pn_pso_vka_c2_handle((const PnVkaBstate *)s, st, b);
}

int vka_walk(const vka_bstate *s, int st, const dmsh_vk_entry *e, const dmsh_vk_bind *bs, uint32_t ssbo_align, uint64_t dev_align, vka_read_fn rd, void *ctx,
             vka_res *out, int max, int *uses_pool, char *why, size_t whyn) {
    return pn_pso_vka_walk((const PnVkaBstate *)s, st, (const PnVkaEntry *)e, (const PnVkaBind *)bs, ssbo_align, dev_align, vka_texu_elem, rd, ctx,
                           (PnVkaRes *)out, max, uses_pool, why, whyn);
}

void vka_tabpool_record(dmsh_vk_bind *x) {
    pn_pso_vka_tabpool_record((PnVkaBind *)x);
}

int vka_tabpool_ids(const vka_bstate *s, int st, const dmsh_vk_entry *e, const dmsh_vk_bind *bs, vka_read_fn rd, void *ctx, int *ids, int max, uint8_t *dim) {
    return pn_pso_vka_tabpool_ids((const PnVkaBstate *)s, st, (const PnVkaEntry *)e, (const PnVkaBind *)bs, rd, ctx, ids, max, dim);
}

size_t vka_drv_size(int bank) {
    return pn_pso_vka_drv_size(bank);
}

void vka_drv_fill(const vka_bstate *s, int st, int bank, int pool, uint8_t *d) {
    pn_pso_vka_drv_fill((const PnVkaBstate *)s, st, bank, pool, d);
    if (s && d && bank == 0 && st == 1) {
        pn_vkb_sample_rows(d + DMSH_C0_SAMPLE_TABLE, s->samples, s->nvn2 != 0);
    }
}

void vka_support_fill(uint8_t *d, size_t n) {
    pn_pso_vka_support_fill(d, n);
}
