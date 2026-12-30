// SPDX-License-Identifier: GPL-3.0-only
// The layouts and numbers crates/rt-companion writes down (src/host/c.rs, src/nup.rs) of the host's and the companion runtime's headers. Compiled by
// tests/test_companion_abi.py; nothing in it runs.
#include <stddef.h>
#include "dm.h"
#include "dm_input.h"
#include "plat/plat.h"
#include "../../engine/peanuts/rt/peanuts_rt.h"
#define AT(type, field, at) _Static_assert(offsetof(type, field) == (at), #type " " #field)
#define IS(what, value) _Static_assert((what) == (value), #what)

// loader.c's modules
IS(sizeof(module_t), 792);
AT(module_t, name, 0);
AT(module_t, base, 16);
AT(module_t, size, 24);
AT(module_t, text_end, 32);
AT(module_t, patch_off, 536);
AT(module_t, patch_len, 560);
AT(module_t, build_id, 584);
AT(module_t, nro, 720);
AT(module_t, loaded, 724);
IS(PLAT_SLOT_K18, 0);
IS(DM_STICK_MAX, 32767);
IS(PN_RT_TICK_HZ, 60);

IS(sizeof(PnRtMemory), 40);
AT(PnRtMemory, user, 0);
AT(PnRtMemory, read, 8);
AT(PnRtMemory, write, 16);
AT(PnRtMemory, pointer_at, 24);
AT(PnRtMemory, heap_range, 32);
IS(sizeof(PnRtUiSink), 32);
AT(PnRtUiSink, user, 0);
AT(PnRtUiSink, publish_ui, 8);
AT(PnRtUiSink, publish_ui_partial, 16);
AT(PnRtUiSink, clear_ui, 24);
IS(sizeof(PnRtPad), 32);
AT(PnRtPad, user, 0);
AT(PnRtPad, set_button, 8);
AT(PnRtPad, set_stick, 16);
AT(PnRtPad, read, 24);
IS(sizeof(PnRtHaptics), 16);
AT(PnRtHaptics, user, 0);
AT(PnRtHaptics, pulse, 8);
IS(sizeof(PnRtRomfs), 40);
AT(PnRtRomfs, user, 0);
AT(PnRtRomfs, open, 8);
AT(PnRtRomfs, read, 16);
AT(PnRtRomfs, close, 24);
AT(PnRtRomfs, list, 32);
IS(sizeof(PnRtCode), 48);
AT(PnRtCode, code_rewritten, 8);
AT(PnRtCode, slot18_offset, 16);
AT(PnRtCode, code_block, 24);
AT(PnRtCode, text_end, 32);
AT(PnRtCode, sites_tsv, 40);
IS(sizeof(PnRtGuest), 32);
AT(PnRtGuest, stop, 8);
AT(PnRtGuest, resume, 16);
AT(PnRtGuest, stopped_in, 24);
IS(sizeof(PnRtConfig), 344);
AT(PnRtConfig, package_dir, 0);
AT(PnRtConfig, romfs_dir, 8);
AT(PnRtConfig, romfs_overlay_dirs, 16);
AT(PnRtConfig, data_dir, 24);
AT(PnRtConfig, save_dir, 32);
AT(PnRtConfig, sysfont_dir, 40);
AT(PnRtConfig, title_id, 48);
AT(PnRtConfig, build_id_hex, 56);
AT(PnRtConfig, main_base, 64);
AT(PnRtConfig, main_size, 72);
AT(PnRtConfig, panel_w, 80);
AT(PnRtConfig, panel_h, 84);
AT(PnRtConfig, memory, 88);
AT(PnRtConfig, ui, 128);
AT(PnRtConfig, pad, 160);
AT(PnRtConfig, haptics, 192);
AT(PnRtConfig, log, 208);
AT(PnRtConfig, log_level, 216);
AT(PnRtConfig, language, 220);
AT(PnRtConfig, romfs, 224);
AT(PnRtConfig, helper, 264);
AT(PnRtConfig, guest, 312);
