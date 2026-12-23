// Whether 2D_ARRAY and SPARSE plain-pool textures are tracked and their mip copies mirrored, as the profile says: vka_tex.c first_mode and vka_tex_mirror_mip hand it to
// crates/rt-texture src/content.rs and crates/rt-vk-backend src/texture/cpu_writes.rs. Free of Vulkan so engine/host/tests/t_android_sparse_plain.c can check it.
#ifndef VKA_SPARSE_PLAIN_H
#define VKA_SPARSE_PLAIN_H

// The profile's sparse_plain_all as DM_GAME_SPARSE_PLAIN_ALL (game.py): 0 not set (the replay's default, on for every game since 0.1.11), 1 on, 2 off.
// A profile.bin written before the default changed holds 0 for every game that did not set the key, so it takes the new default too.
enum { VKA_SPARSE_PLAIN_UNSET = 0, VKA_SPARSE_PLAIN_ON = 1, VKA_SPARSE_PLAIN_OFF = 2 };
// The default DM_VK_SPARSE_PLAIN_ALL falls back to (a set DM_VK_SPARSE_PLAIN_ALL=0 / 1 wins over it): on unless the profile says off.
static inline int sparse_plain_all_default(unsigned profile) {
    return profile != VKA_SPARSE_PLAIN_OFF ? 1 : 0;
}
#endif
