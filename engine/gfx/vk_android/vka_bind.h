// The binding walker of the Vulkan replay: what each of a shader's binding records (dmsh_vk_bind, peanuts-docs/development/android/SHADERS.md "Descriptor ABI") is filled from, given the NVN state a draw
// or dispatch sees. It is nvn_mtl.m's encode_args without Metal: the same slots, handles, pool bases and driver segments. It is crates/rt-pso/src/bind_walk.rs, with no
// Vulkan (the Mac unit test runs it on a real library); vka_draw.c turns its answers into descriptors. Here are its types and values by the replay's names, and what they mean
#pragma once
#include <stddef.h>
#include <stdint.h>
#include "../nvn/dmsh_abi.h"
#include "../nvn/dmsh_abi_vk.h"
#include "../../include/pn_pso.h"

#define VKA_NTEX (DMSH_SEPTEX_SLOT0 + DMSH_C2_SEP_SLOTS)   // texture slots of a stage: combined 0-127, separate 128-255 (nvn_obj.h NVN_SEPTEX_SLOT0)
#define VKA_NSTAGE 8                                         // NVN stages: 0 vertex, 1 fragment, 2 geometry, 3 tess control, 4 tess evaluation, 5 compute, 6 task, 7 mesh (NVN2)

typedef PnVkaRange vka_range;
// What the draw path keeps of the NVN bindings, by NVN stage (the stage field of the bind records, as rt-nvn record/mod.rs records them). tex, samp and img are raw guest
// handles, including patched and deferred binds; push is NVN2's pushed constants, graphics and compute
typedef PnVkaBstate vka_bstate;

// NVN stage ↔ ABI stage (DMSH_VK_STAGE_*: vertex 0, tess control 1, tess evaluation 2, geometry 3, fragment 4, compute 5, task 6, mesh 7). NVN2's task and mesh stages are 6 and 7
// in both numberings (nvnCommandBufferDrawMeshTasks; switch2mac nvn_mtl.m NVN_NSTAGE)
static inline int vka_vk_stage(int nvn) { static const int8_t m[8] = {DMSH_VK_STAGE_VS, DMSH_VK_STAGE_FS, DMSH_VK_STAGE_GS, DMSH_VK_STAGE_TCS, DMSH_VK_STAGE_TES, DMSH_VK_STAGE_CS, DMSH_VK_STAGE_TS, DMSH_VK_STAGE_MS}; return nvn >= 0 && nvn < 8 ? m[nvn] : -1; }
static inline int vka_nvn_stage(int vks) { static const int8_t m[8] = {0, 3, 4, 2, 1, 5, 6, 7}; return vks >= 0 && vks < 8 ? m[vks] : -1; }

enum {
    VKA_R_NULL,       // nothing bound there: a null descriptor (or a placeholder of the record's dim)
    VKA_R_BUF,        // guest memory [addr, addr + size) (size 0: to the end of its placed chunk); desc says uniform or storage
    VKA_R_C1,         // the shader's own c1 bytes
    VKA_R_SUPPORT,    // Ryujinx's support buffer
    VKA_R_DRV,        // a driver segment the replay fills (bank 0, 2 or DMSH_PUSH_BANK: pn_vkb_drv_fill)
    VKA_R_TEX,        // texture ID tid (0 = none) with sampler ID sid (0 = none), read through a view of shape dim
    VKA_R_IMG,        // image of texture ID tid, storage
    VKA_R_TBUF,       // buffer texture of texture ID tid
    VKA_R_GMEM_MAP,   // the guest → device address table of raw global memory
    VKA_R_GMEM_LOG,   // that memory's write log, cleared per draw or dispatch
    VKA_R_SHARED_SPILL,   // a compute program's shared memory past the device's limit (DMSH_VK_KIND_SHARED_SPILL): size = bytes of one workgroup's slice
};
typedef PnVkaRes vka_res;   // what: VKA_R_*, desc: VkDescriptorType, flags: DMSH_VK_BF_*, dim: DMSH_VK_DIM_*, bank: VKA_R_DRV, or CBUF register + 1 (0 if unknown)

// Reads guest memory for handles kept in uniform buffers (TEX_UBO, SAMP_UBO, SBUF_UBO, IMG_UBO): 1 = read, 0 = not readable (the value reads as 0)
typedef PnVkaReadFn vka_read_fn;

#define VKA_WALK_REFUSE PN_PSO_VKA_WALK_REFUSE
// An array of handles in a uniform buffer (TEX_UBO / SAMP_UBO, count > 1; BindlessToArray): element k is the handle at the array's base + 8k, as nvn_mtl.m fills it.
// 1 (default) = so; 0 = every element from the base (the old walk; DM_VK_TEXU_ELEM=0, live, for A/B). texu_elem of pn_pso_vka_walk, set by the replay (vka_draw.c walk_all)
// pn_pso_vka_walk walks one stage's binding records (e->bind_count of them from b) for NVN stage nvn_stage. Writes at most max results to out and returns their count, or VKA_WALK_REFUSE with
// *why set when the draw cannot run correctly. Storage buffers of global memory (SBUF, SBUF_UBO, UBO_PTR): with the library's ssbo_align (header; DMSH_VK_SSBO_ALIGN) they are
// bound at their address rounded down to it, the range grown by the difference (the shader adds it back); with 0 (an older library) at the exact address, and one off the
// device's dev_align refuses the draw. An UNKNOWN record refuses it too. *uses_pool is set when the shader reads set 1 (the texture or sampler pool)
// *uses_pool bits: VKA_POOL_READS the shader reads set 1 (pools); VKA_POOL_DYN it has dynamic handle arrays (DMSH_VK_KIND_TEX_DYN / SAMP_DYN), so c2 holds slot indices
#define VKA_RF_DYN PN_PSO_VKA_RF_DYN   // vka_res.flags: an element of a dynamic handle array (most elements hold nothing the shader reads: nothing is reported for them)
// dmsh_vk_bind.flags of a record the replay rewrote (rt-pso module/tables.rs): the one sampler of an array over a table of handles in a uniform buffer whose
// textures the module now reads through the texture pool (vka_spv_table_pool), so the shader reads set 1
#define VKA_BF_TABPOOL PN_PSO_VKA_BF_TABPOOL
// such a record keeps where its table is, so a draw makes the textures of the table's first entries as the array's bindings did (vka_draw.c make_images).
// Read only through the pool, a texture was made by the pool reads' feedback, a frame after its first read: Hogwarts Legacy drew a stone slab and ledge plants black for one
// frame when they first came into view on the cliff path. pn_pso_vka_tabpool_record turns an array's record (TEX_UBO with a count) into its sampler's (kind, reg, off from the
// sampler half; count 1; VKA_BF_TABPOOL) with the table in fields a sampler record leaves unused: step = uniform slot + 1 (a sampler record of count 1 reads no step; dmsh_abi_vk.h named the field reserved before bfd5b02e), bytes = element 0's byte offset | count << 16.
// pn_pso_vka_tabpool_ids gives the texture IDs in those entries (count of them, the translator's array length: entries past it are still made by the feedback alone), each table
// once however many records read it (Hogwarts Legacy: up to 15 arrays over one table, one per sampler); *dim the first such record's shape. Returns how many (at most max)

#define VKA_POOL_READS PN_PSO_VKA_POOL_READS
#define VKA_POOL_DYN PN_PSO_VKA_POOL_DYN
// pn_vkb_drv_fill fills a driver segment as the GPU's driver would (nvn_mtl.m encode_args NVN_RB_DRV0 / DRV2 / PUSH): DMSH_DRV_SIZE bytes for banks 0 and 2, DMSH_PUSH_SIZE for the push bank.
// pool: VKA_POOL_READS: the shader reads the pools (c2 then holds the handles without the pools' bases, as the game wrote them); VKA_POOL_DYN: c2 holds slot indices
// Ryujinx's support buffer (SupportBuffer.cs: 1,392 bytes): word 0 the alpha test reference (float bits, DMSH_VK_SPEC_ALPHA_FUNC), zeros, render_scale floats at 192 + 16 i set to 1.0
#define VKA_SUPPORT_SIZE 2048

// The values and records of the shader library's ABI, which the walker has its own copy of
_Static_assert(DMSH_C2_TEX + DMSH_C2_ROW * DMSH_C2_TEX_SLOTS == DMSH_C2_SEPTEX && DMSH_C2_SEPTEX + DMSH_C2_ROW * DMSH_C2_SEP_SLOTS == DMSH_C2_SAMP
               && DMSH_C2_SAMP + DMSH_C2_ROW * DMSH_C2_SEP_SLOTS <= DMSH_DRV_SIZE, "NVN driver handle tables");
_Static_assert(PN_PSO_VKA_DRV_SIZE == DMSH_DRV_SIZE, "DMSH_DRV_SIZE");
_Static_assert(PN_PSO_VKA_PUSH_BANK == DMSH_PUSH_BANK, "DMSH_PUSH_BANK");
_Static_assert(PN_PSO_VKA_PUSH_SIZE == DMSH_PUSH_SIZE, "DMSH_PUSH_SIZE");
_Static_assert(PN_PSO_VKA_BF_SAMP_RAW == DMSH_VK_BF_SAMP_RAW, "DMSH_VK_BF_SAMP_RAW");
_Static_assert(PN_PSO_VKA_KIND_SHARED_SPILL == DMSH_VK_KIND_SHARED_SPILL, "DMSH_VK_KIND_SHARED_SPILL");
_Static_assert(PN_PSO_VKA_KIND_IMG_UBO == DMSH_VK_KIND_IMG_UBO, "DMSH_VK_KIND_IMG_UBO");
_Static_assert(sizeof(((vka_bstate *)0)->tex) == VKA_NSTAGE * VKA_NTEX * sizeof(uint64_t), "vka_bstate");
#define VKA_AT(f) (offsetof(dmsh_vk_entry, f) == offsetof(PnVkaEntry, f))
_Static_assert(sizeof(dmsh_vk_entry) == sizeof(PnVkaEntry) && VKA_AT(key) && VKA_AT(stage) && offsetof(dmsh_vk_entry, mod) == offsetof(PnVkaEntry, module) && VKA_AT(bind)
               && VKA_AT(bind_count) && VKA_AT(c1_off) && VKA_AT(reserved), "PnVkaEntry");
#undef VKA_AT
#define VKA_AT(f) (offsetof(dmsh_vk_bind, f) == offsetof(PnVkaBind, f))
_Static_assert(sizeof(dmsh_vk_bind) == sizeof(PnVkaBind) && VKA_AT(kind) && VKA_AT(desc) && VKA_AT(binding) && VKA_AT(set) && VKA_AT(flags) && VKA_AT(count) && VKA_AT(reg) && VKA_AT(off)
               && VKA_AT(skind) && VKA_AT(dim) && VKA_AT(sreg) && VKA_AT(soff) && VKA_AT(step) && VKA_AT(bytes), "PnVkaBind");
#undef VKA_AT
