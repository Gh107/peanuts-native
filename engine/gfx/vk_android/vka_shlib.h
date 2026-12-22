// Vulkan shader library view (rt-pso/src/shader_library/reader.rs). Close only after the last use of any borrowed table.
#pragma once
#include "../nvn/dmsh_abi_vk.h"
#include "vka_abi_compat.h"
#include "../../include/pn_pso.h"

typedef struct {
    const uint8_t *base; size_t size;          // the whole file (mapped, or a caller's buffer)
    const dmsh_vk_header *h;
    const dmsh_vk_entry *ent; const dmsh_vk_bind *bind; const dmsh_vk_module *mod; const uint8_t *blob;
    int mapped;
    int by_abi;   // taken by its abi only: its chain or vk_chain is not the host's (an older library played while its update runs); 1 = the host's ABI, 2 = a compatible older one
    unsigned differs;   // taken by an older ABI of vka_abi_compat.h (by_abi too): what its modules do otherwise (VKA_ABI_*); 0 for the host's own ABI
} vka_shlib;
// Pass the build's ABI and compatibility table to the reader. NULL filters are ignored.
typedef int (*vka_compat_fn)(const char *);
int vka_shlib_check_abi(vka_shlib *, const void *, size_t, const char *chain, const char *vk_chain, const char *game, const char *abi, char *err, size_t, const char *, vka_compat_fn);
int vka_shlib_open_abi(vka_shlib *, const char *path, const char *chain, const char *vk_chain, const char *game, const char *abi, char *err, size_t, const char *, vka_compat_fn);
int vka_shlib_candidate_abi(const char *path, const char *chain, const char *vk_chain, const char *game, char *err, size_t, const char *, vka_compat_fn);
#define vka_shlib_check(...) vka_shlib_check_abi(__VA_ARGS__, DMSH_VK_ABI, vka_abi_compat_of)
#define vka_shlib_open(...) vka_shlib_open_abi(__VA_ARGS__, DMSH_VK_ABI, vka_abi_compat_of)
#define vka_shlib_candidate(...) vka_shlib_candidate_abi(__VA_ARGS__, DMSH_VK_ABI, vka_abi_compat_of)
void vka_shlib_advise_drop(const vka_shlib *L);
void vka_shlib_close(vka_shlib *L);
const dmsh_vk_entry *vka_shlib_find(const vka_shlib *L, uint64_t key);   // NULL = not in the library
const dmsh_vk_module *vka_shlib_module(const vka_shlib *L, const dmsh_vk_entry *e, int variant);   // NULL = no module of that variant
uint64_t vka_shlib_entry_hash(const vka_shlib *L, const dmsh_vk_entry *e);
static inline const dmsh_vk_bind *vka_shlib_binds(const vka_shlib *L, const dmsh_vk_entry *e) { return L->bind + e->bind; }
static inline uint64_t vka_shlib_c1_off(const dmsh_vk_entry *e) { return (uint64_t)e->c1_off_hi << 32 | e->c1_off; }
static inline uint64_t vka_shlib_mod_off(const dmsh_vk_module *m) { return (uint64_t)m->off_hi << 32 | m->off; }
static inline const uint8_t *vka_shlib_c1(const vka_shlib *L, const dmsh_vk_entry *e) { return e->c1_len ? L->blob + vka_shlib_c1_off(e) : NULL; }
void vka_shlib_str(const char field[16], char out[17]);
// The caller frees the returned words, including any HAL replacement.
size_t ZSTD_decompress(void *, size_t, const void *, size_t);
uint32_t *vka_shlib_decode(const vka_shlib *, const dmsh_vk_module *, size_t *, char *, size_t, size_t (*)(void *, size_t, const void *, size_t), uint32_t *(*)(uint32_t *, size_t *));
#if defined(PN_HAS_RT_GPU_HAL) && PN_HAS_RT_GPU_HAL
#include "../../include/pn_gpu_hal.h"
#define vka_shlib_spirv(...) vka_shlib_decode(__VA_ARGS__, ZSTD_decompress, pn_compat_spirv)
#else
#define vka_shlib_spirv(...) vka_shlib_decode(__VA_ARGS__, ZSTD_decompress, NULL)
#endif
