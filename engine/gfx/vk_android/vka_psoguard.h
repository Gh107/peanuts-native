// PEANUTS: the preparing step guard (vka_psoguard.h)
// The preparing step's guard (vka_pso.c pp_prepare), free of Vulkan so the unit tests (engine/host/tests/t_android_psoguard.c) can check it.
// One program's compile in the driver can take the process from 1 GB to 8 GB in seconds (Super Mario Odyssey's program 5641 on 12 GB Adreno 740 phones), and nothing
// in the process can end a compile once it has started: the low-memory killer ends the game first, and the next start resumes at the same program. So:
//  - before a thread compiles a program it writes the program's hash in its slot of a small file (<parts cache>.inflight) and clears the slot when the compile is done.
//    A slot still set at the next start is a program the last run was in when it ended: it goes into a list of programs the step leaves out (<parts cache>.skip, per
//    driver as the parts cache is), and the step goes on without it (the game compiles it at its first draw, as without the step);
//  - before each program the step checks MemAvailable, and stops (Play anyway) under a floor, so that the programs after a heavy one do not start on a phone that
//    has nothing left.
#ifndef VKA_PSOGUARD_H
#define VKA_PSOGUARD_H
#include <stddef.h>
#include <stdint.h>
#include <string.h>

enum { VKPG_SLOTS = 8,            // the step's threads at most (PP_MAXT)
       VKPG_SKIP_MAX = 256,       // programs left out at most (more would hide a step that fails for another reason)
       VKPG_MIN_AVAIL_MB = 1024 };// default floor of MemAvailable (DM_VK_PSO_PREP_MIN_AVAIL_MB; 0 = no check)
#define VKPG_MAGIC 0x3147505053504e50ull   // "PNPSPG1"-like tag of both files

// The in-flight file: magic, then one hash a slot
typedef struct { uint64_t magic; uint64_t slot[VKPG_SLOTS]; } vkpg_inflight;
// The skip file: magic, count, hashes
static inline int vkpg_has(const uint64_t *list, size_t n, uint64_t h) {
    for (size_t i = 0; i < n; i++) if (list[i] == h) return 1;
    return 0;
}
// Adds the slots still set in f to list (n entries, room for VKPG_SKIP_MAX); returns the new count and how many were new in *added. A file with another magic holds nothing
static inline size_t vkpg_absorb(const vkpg_inflight *f, uint64_t *list, size_t n, size_t *added) {
    size_t a = 0;
    if (f && f->magic == VKPG_MAGIC)
        for (int i = 0; i < VKPG_SLOTS; i++) if (f->slot[i] && !vkpg_has(list, n, f->slot[i]) && n < VKPG_SKIP_MAX) { list[n++] = f->slot[i]; a++; }
    if (added) *added = a;
    return n;
}
// 1 = stop the step: MemAvailable (MiB; 0 = not known) is under the floor (0 = no check)
static inline int vkpg_low_mem(uint64_t avail_mb, uint64_t floor_mb) { return floor_mb && avail_mb && avail_mb < floor_mb; }
#endif
