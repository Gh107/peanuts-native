// The CTGP Deluxe mod library (libpn_mod_ctgp.so): Mario Kart 8 Deluxe 4.0.1's extra cups (mk8_cups.c) and race HUD additions (mk8_hud.c), behind the
// observation gates of that game's patches.py. The host opens it only when the loaded modules name one of its gates (engine/host/hle_mod.c); it reaches the host
// only through the table dm_mod_init is given (engine/host/dm_mod.h).
#pragma once
#include "dm_input.h"   // the button bits (only those: its functions are the host's, reached through ctgp_host)
#include "dm_mod.h"
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// The gate numbers of the game's patches.py rows, pinned in release/obs-gates.tsv: a pack keeps the numbers it was rewritten with
enum { OBS_MK8_CUPS = 35, OBS_MK8_HUD = 36 };

extern const dm_mod_host_t *ctgp_host;   // mod_ctgp.c (the tests give their own)
#define LOG(...) ctgp_host->log(__VA_ARGS__)
#define dm_slot_get(s) ((void *)(uintptr_t)ctgp_host->guest_x18())   // only x18's slot is read (s = 18)
#define dm_aoc_usable(i) ctgp_host->aoc_usable(i)
#define dm_pad_raw(n, b, a) ctgp_host->pad_raw(n, b, a)
static inline uint8_t *ctgp_main(uint64_t *size) { return ctgp_host->module_base("main", size); }

void mk8_cups_attach(void);   // mk8_cups.c: its gate and the host hooks
void mk8_hud_attach(void);    // mk8_hud.c: its gate
