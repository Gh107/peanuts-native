// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 davdxpx
// dumps FOLDER: the fixture's dumps (made-up keys, no game data) for the comparison of the importer with the C it was (tests/test_importer_old_c.py): a plain game
// with its update, two add-ons and compressed copies of all of them, one with LZ4 sections, one on a card.
#include "ncz_fixture.h"

int main(int argc, char **argv) {
    char p[700]; FxKeys k; FxGame g, lz4, card; FxAddon a, b;
    if (argc != 2) return 2;
    snprintf(p, sizeof p, "%s/prod.keys", argv[1]); fx_keys_make(&k, p);
    if (nximport_keys(p)) return 2;
    fx_game(&k, argv[1], "plain", 0x0100AAAA0000C000ull, 0, 0, &g);
    fx_game(&k, argv[1], "lz4", 0x0100BBBB0000C000ull, 1, 0, &lz4);
    fx_game(&k, argv[1], "card", 0x0100CCCC0000C000ull, 0, 1, &card);
    fx_addon(&k, argv[1], "dlc1", 0x0100AAAA0000C000ull, 1, FX_TIK_COMMON, 3, &a);
    fx_addon(&k, argv[1], "dlc2", 0x0100AAAA0000C000ull, 2, FX_TIK_PERSONAL, 3, &b);
    const struct { const char *from, *to; int bexp; } z[] = { { g.base, "z-base-blocks.nsz", 14 }, { g.base, "z-base-solid.nsz", 0 }, { g.upd, "z-update.nsz", 16 },
        { a.path, "z-dlc1.nsz", 12 }, { lz4.base, "z-lz4.nsz", 0 }, { card.base, "z-card.xcz", 20 } };
    for (size_t i = 0; i < sizeof z / sizeof *z; i++) {
        NzOpt o = { .bexp = z[i].bexp }; snprintf(p, sizeof p, "%s/%s", argv[1], z[i].to);
        if (nz_convert(z[i].from, p, &o)) return 3;
    }
    return 0;
}
