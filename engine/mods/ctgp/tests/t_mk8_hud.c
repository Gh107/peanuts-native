// PEANUTS: Mario Kart 8 Deluxe 4.0.1's race HUD speedometer and main menu line (engine/mods/ctgp/mk8_hud.c): the second pane lookup of the lap and coin part's set-up,
// the text its update hands the game's text setter, and the main menu set-up's second pass for the port's line, against a synthetic part, stack and race manager chain.
#include "t_host.h"
#include "../mk8_hud.c"
#include <assert.h>


static void reg_frame(uint64_t *r) { memset(r, 0, 100 * sizeof *r); }
uint64_t mk8_cups_trophy_block(uint64_t block, int cup) { return cup >= 25 ? 0x7000 + (uint64_t)cup : block; }
int mk8_cups_trophy_cup(int cup) { return cup >= 25 ? cup - 25 : cup; }   // mk8_cups.c
int mk8_cups_sound_row(int id) { return id >= 123 ? 40 : id; }   // mk8_cups.c: an extra track reads its bank track's row (here 40)

// The music and map rows' reads: an extra track's index becomes its bank track's (the map's: the usual row's), in the register and in the stack slot it is read from again
static void test_bgm_row(void) {
    uint64_t r[100]; uint8_t stack[0x200] __attribute__((aligned(16))) = {0}, frame[0x80] __attribute__((aligned(16))) = {0};
    int32_t v = 124; memcpy(stack + 0x18c, &v, 4);
    int p = H_BGMROW | (0x18c & 0x3ff) << 4 | 10 << 14 | 1 << 19;   // the slot at [sp + 0x18c], index w10
    reg_frame(r); r[10] = 124; r[GATE_SP] = (uint64_t)(uintptr_t)stack - 16; g_gate(r, p);
    memcpy(&v, stack + 0x18c, 4); assert(r[10] == 40 && v == 40);
    v = 124; memcpy(frame + 0x80 - 0x44, &v, 4);
    p = H_BGMROW | (-0x44 & 0x3ff) << 4 | 11 << 14;   // [x29 - 0x44], index w11
    reg_frame(r); r[11] = 124; r[29] = (uint64_t)(uintptr_t)(frame + 0x80); g_gate(r, p);
    memcpy(&v, frame + 0x80 - 0x44, 4); assert(r[11] == 40 && v == 40);
    v = 30; memcpy(frame + 0x80 - 0x44, &v, 4);
    reg_frame(r); r[11] = 30; r[29] = (uint64_t)(uintptr_t)(frame + 0x80); g_gate(r, p);   // a track of the game's: as it is
    memcpy(&v, frame + 0x80 - 0x44, 4); assert(r[11] == 30 && v == 30);
    p = H_BGMROW | 0x24 << 4 | 10 << 14 | 1 << 19 | 1 << 20;   // the race map's row, [sp + 0x24]: an extra track reads the usual one, a track of the game's its own
    v = 138; memcpy(stack + 0x24, &v, 4);
    reg_frame(r); r[10] = 138; r[GATE_SP] = (uint64_t)(uintptr_t)stack - 16; g_gate(r, p);
    memcpy(&v, stack + 0x24, 4); assert(r[10] == MAP_TRACK && v == MAP_TRACK);
    v = 30; memcpy(stack + 0x24, &v, 4);
    reg_frame(r); r[10] = 30; r[GATE_SP] = (uint64_t)(uintptr_t)stack - 16; g_gate(r, p);
    memcpy(&v, stack + 0x24, 4); assert(r[10] == 30 && v == 30);
}

// The cup select's trophy: an extra cup shows a cup of the game's pictures
static void test_trophy(void) {
    uint64_t r[100];
    reg_frame(r); r[9] = 28; g_gate(r, H_TROPHY); assert(r[9] == 3);
    reg_frame(r); r[9] = 23; g_gate(r, H_TROPHY); assert(r[9] == 23);
    // the block it is kept in: the user object's own, an extra cup's the host's
    uint64_t user[0x200 / 8] = {0}; user[0x188 / 8] = 0x4000; int32_t state[2] = {0, 28}, cup = 27;
    reg_frame(r); r[0] = (uint64_t)(uintptr_t)user; r[19] = (uint64_t)(uintptr_t)state; g_gate(r, H_TROPHY_BLOCK | 26 << 4 | 1 << 9); assert(r[26] == 0x7000 + 28);
    reg_frame(r); r[0] = (uint64_t)(uintptr_t)user; r[20] = (uint64_t)(uintptr_t)&cup; g_gate(r, H_TROPHY_BLOCK | 8 << 4); assert(r[8] == 0x7000 + 27);
    cup = 23; reg_frame(r); r[0] = (uint64_t)(uintptr_t)user; r[20] = (uint64_t)(uintptr_t)&cup; g_gate(r, H_TROPHY_BLOCK | 8 << 4); assert(r[8] == 0x4000);
}

static int g_switch_ok;   // player 1's buttons are t_buttons (t_host.h); whether the race's music has a second version (mk8_cups.c)
static unsigned g_serial = 1; static int g_version, g_has_song, g_has_last;   // the race, its music's version, whether the mod has its song and a last lap's own
unsigned mk8_cups_race_serial(void) { return g_serial; }
int mk8_cups_music_version(void) { return g_version; }
int mk8_cups_song(const char *playing, int own, uint16_t title[SONG_LEN], uint16_t author[SONG_LEN]) {
    if (!playing || !g_has_song || (own && !g_has_last)) return 0;
    memset(title, 0, SONG_LEN * 2); memset(author, 0, SONG_LEN * 2); title[0] = (uint16_t)(own ? 'L' : g_version ? 'B' : 'A'); author[0] = 'C';
    return 1;
}
int mk8_cups_music_switch(const char *playing) { return g_switch_ok && playing && !strcmp(playing, "pBGM_WU_OCEAN_N"); }

// The race music's live switch: a press plays the manager's other race music, the next update the one that was playing; every other update a muted manager
static void test_bgm_switch(void) {
    uint64_t r[100]; static uint8_t ctrl[0x900] __attribute__((aligned(8))), mgr[0x400] __attribute__((aligned(8))); static char name[32] = "pBGM_WU_OCEAN_N";
    static uint8_t snd_n[8], snd_f[8];
    uint64_t m = (uint64_t)(uintptr_t)mgr, nm = (uint64_t)(uintptr_t)name, arch = 0xA4C4, sn = (uint64_t)(uintptr_t)snd_n, sf = (uint64_t)(uintptr_t)snd_f;
    memcpy(ctrl + CTRL_MGR, &m, 8); memcpy(mgr + MGR_MUSIC + 8, &nm, 8); memcpy(mgr + MGR_MUSIC + MUSIC_SOUND, &sn, 8);   // the laps' music plays
    memcpy(mgr + MGR_LAPS + MUSIC_ARCHIVE, &arch, 8); memcpy(mgr + MGR_LAPS + MUSIC_SOUND, &sn, 8);
    memcpy(mgr + MGR_LAST_LAP + MUSIC_ARCHIVE, &arch, 8); memcpy(mgr + MGR_LAST_LAP + MUSIC_SOUND, &sf, 8);
#define UPDATE() do { reg_frame(r); r[0] = (uint64_t)(uintptr_t)ctrl; g_gate(r, H_BGMCTRL); reg_frame(r); r[2] = 9; g_gate(r, H_BGMSWITCH); } while (0)
#define MUTED() (r[0] == (uint64_t)(uintptr_t)g_no_mgr && ((const uint8_t *)(uintptr_t)rd(r[0] + 0x28))[0xa8] && r[2] == 0)
    g_switch_ok = 1; t_buttons = 0; UPDATE(); assert(MUTED());
    t_buttons = BGM_BUTTON; UPDATE(); assert(r[0] == m && r[1] == m + MGR_LAST_LAP && r[2] == 0);   // the last lap's music first
    UPDATE(); assert(r[0] == m && r[1] == m + MGR_LAPS);   // still held: the laps' again, in the version chosen
    UPDATE(); assert(MUTED());   // held: no second switch
    t_buttons = 0; UPDATE(); assert(MUTED());
    memcpy(mgr + MGR_MUSIC + MUSIC_SOUND, &sf, 8);   // on the last lap: the laps' music first, then the last lap's
    t_buttons = BGM_BUTTON; UPDATE(); assert(r[0] == m && r[1] == m + MGR_LAPS); UPDATE(); assert(r[0] == m && r[1] == m + MGR_LAST_LAP);
    t_buttons = 0; UPDATE(); assert(MUTED());
    g_switch_ok = 0; t_buttons = BGM_BUTTON; UPDATE(); assert(MUTED());   // a music without a second version
    t_buttons = 0; UPDATE(); g_switch_ok = 1;
    uint64_t other = 0x5555; memcpy(mgr + MGR_MUSIC + MUSIC_SOUND, &other, 8); t_buttons = BGM_BUTTON; UPDATE(); assert(MUTED());   // not a race music (the start, the goal)
    t_buttons = 0; UPDATE(); memcpy(mgr + MGR_MUSIC + MUSIC_SOUND, &sn, 8);
    memset(mgr + MGR_LAST_LAP + MUSIC_SOUND, 0, 8); t_buttons = BGM_BUTTON; UPDATE(); assert(MUTED());   // the other music has no sound
    t_buttons = 0; UPDATE(); memcpy(mgr + MGR_LAST_LAP + MUSIC_SOUND, &sf, 8);
    t_buttons = BGM_BUTTON; UPDATE(); assert(r[0] == m && r[1] == m + MGR_LAST_LAP); t_buttons = 0;   // the race ends before the second play: it expires
    memset(ctrl + CTRL_MGR, 0, 8); for (int i = 0; i < 8; i++) { UPDATE(); assert(MUTED()); }
    memcpy(ctrl + CTRL_MGR, &m, 8); UPDATE(); assert(MUTED()); t_buttons = BGM_BUTTON; UPDATE(); assert(r[0] == m && r[1] == m + MGR_LAST_LAP); UPDATE(); assert(r[1] == m + MGR_LAPS); t_buttons = 0;
    memset(ctrl + CTRL_MGR, 0, 8); t_buttons = BGM_BUTTON; UPDATE(); assert(MUTED());   // no manager
    t_buttons = 0; UPDATE(); assert(MUTED());
}

// The main menu's play buttons: Online Play and Wireless Play show Peanuts' names; every other label's text is the game's
static int is16(uint64_t p, const char *ascii) { const uint16_t *t = (const uint16_t *)(uintptr_t)p; for (int i = 0; ; i++) { if (t[i] != (uint8_t)ascii[i]) return 0; if (!ascii[i]) return 1; } }
static void test_rename(void) {
    uint64_t r[100];
    reg_frame(r); g_gate(r, H_RENAME_LABEL | 2105 << 4); reg_frame(r); r[0] = 0x1000; g_gate(r, H_RENAME); assert(is16(r[0], "Peanuts Online"));   // the big buttons' tail
    reg_frame(r); g_gate(r, H_RENAME_LABEL | 2108 << 4); reg_frame(r); r[0] = 0x1000; g_gate(r, H_RENAME); assert(is16(r[0], "Peanuts Local"));
    reg_frame(r); g_gate(r, H_RENAME_LABEL | 2101 << 4); reg_frame(r); r[0] = 0x1000; g_gate(r, H_RENAME); assert(r[0] == 0x1000);   // Single Player: the game's
    reg_frame(r); r[0] = 0x1000; g_gate(r, H_RENAME); assert(r[0] == 0x1000);   // a label the host did not see (the others of the tail): the game's
    reg_frame(r); r[0] = 0x2000; r[19] = 2108; g_gate(r, H_RENAME | 1 << 4); assert(is16(r[0], "Peanuts Local"));   // the Wireless button's update
    reg_frame(r); r[0] = 0x2000; r[19] = 2109; g_gate(r, H_RENAME | 1 << 4); assert(r[0] == 0x2000);   // LAN Play: the game's
}

static int g_menu_on;   // the cups table's menutext row (mk8_cups.c's answer)
int mk8_cups_menu_text(const char **pane, uint32_t *label) { if (!g_menu_on) return 0; *pane = "T_PortBy_00"; *label = 12600; return 1; }

// The main menu's set-up: the layout handle kept, the last button block once more for the port's pane and label, then the game's own way on
static void test_menu(void) {
    uint64_t r[100]; uint8_t stack[0x40] __attribute__((aligned(16))) = {0}; uint64_t screen = 0x50000;
    for (int on = 0; on < 2; on++) {
        g_menu_on = on;
        reg_frame(r); r[20] = 0x7770; g_gate(r, H_MENU_MAIN);
        reg_frame(r); g_gate(r, H_MENU_LABEL); assert(r[0] == 0x894);   // the first pass: the game's label
        reg_frame(r); r[19] = screen; r[21] = 0x2222; r[GATE_SP] = (uint64_t)(uintptr_t)stack - 16; g_gate(r, H_MENU_NEXT);
        if (!on) { assert(r[1] == screen + 0x3f0 && r[0] == screen && (r[NZCV] & Z)); continue; }   // no menutext: on as the game
        uint64_t vt, name; memcpy(&vt, stack, 8); memcpy(&name, stack + 8, 8);
        assert(r[0] == 0x7770 && r[1] == (uint64_t)(uintptr_t)stack && vt == 0x2222 && !strcmp((const char *)(uintptr_t)name, "T_PortBy_00") && !(r[NZCV] & Z));
        reg_frame(r); g_gate(r, H_MENU_LABEL); assert(r[0] == 12600);   // the second pass: the port's label
        reg_frame(r); r[19] = screen; g_gate(r, H_MENU_NEXT); assert(r[1] == screen + 0x3f0 && r[0] == screen && (r[NZCV] & Z));
        reg_frame(r); g_gate(r, H_MENU_LABEL); assert(r[0] == 0x894);
    }
    // a set-up whose layout the host did not see: the game's way
    g_menu_on = 1; t_menu_layout = 0;
    reg_frame(r); r[19] = screen; g_gate(r, H_MENU_NEXT); assert(r[0] == screen && (r[NZCV] & Z));
}

// The race manager chain: [[[main + 0x12fb388]] + 0x20] + 8 -> manager (bit 2 of +0x180), [[manager + 0x1b0] + 0x238] + 0x50 + i * 8 -> racer, [racer + 0x50] -> kart
static uint64_t root_slot, p2[1], p3[8], mgr[0x200 / 8], obj[0x240 / 8], list[(0x50 + 12 * 8) / 8], racer[0x60 / 8];
static uint8_t kart[0x580] __attribute__((aligned(8)));
static uint64_t test_main(void) { return (uint64_t)(uintptr_t)&root_slot - RACE_ROOT; }
static void race(int on, float speed) {
    root_slot = (uint64_t)(uintptr_t)p2; p2[0] = (uint64_t)(uintptr_t)p3; p3[4] = 0; p3[0x20 / 8] = 0;
    uint64_t q[2] = {0, (uint64_t)(uintptr_t)mgr}; static uint64_t holder[2]; memcpy(holder, q, sizeof q);
    p3[0x20 / 8] = (uint64_t)(uintptr_t)holder;   // [p3 + 0x20] -> holder; [holder + 8] -> manager
    ((uint8_t *)mgr)[0x180] = on ? 4 : 0;
    mgr[0x1b0 / 8] = (uint64_t)(uintptr_t)obj; obj[RACER_LIST / 8] = (uint64_t)(uintptr_t)list;
    list[(0x50 + 8 * 2) / 8] = (uint64_t)(uintptr_t)racer;   // the player is racer 2
    racer[KART / 8] = (uint64_t)(uintptr_t)kart;
    memcpy(kart + KART_SPEED, &speed, 4);
}

static int text_is(uint64_t p, const char *ascii) {   // full-width digits
    const uint16_t *t = (const uint16_t *)(uintptr_t)p;
    for (int i = 0; ; i++) { uint16_t want = ascii[i] ? (uint16_t)(0xFF10 + ascii[i] - '0') : 0; if (t[i] != want) return 0; if (!want) return 1; }
}

static int64_t g_now = 100;
static int64_t test_clock(void) { return g_now; }
static void speed_gate(uint8_t *part, uint64_t *r) { reg_frame(r); r[19] = (uint64_t)(uintptr_t)part; g_gate(r, H_SPEED); }
static void song_settle(uint8_t *part) {
    uint64_t r[100];
    speed_gate(part, r); assert(r[0] == 0x3344 && !*(const uint16_t *)(uintptr_t)r[1]);
    speed_gate(part, r); assert(r[0] == 0x3355 && !*(const uint16_t *)(uintptr_t)r[1]);
}
// The song's lines: one text a frame, for some seconds, when a race's music starts, is switched, or a last lap has a song of its own
static void test_song(uint8_t *part) {
    uint64_t r[100];
#define LINE(P, C) do { speed_gate(part, r); assert(r[0] == (P) && *(const uint16_t *)(uintptr_t)r[1] == (C)); } while (0)
#define NONE() do { speed_gate(part, r); assert(r[0] != 0x3344 && r[0] != 0x3355); } while (0)
    g_has_song = 1; g_serial++; song_update("pBGM_X_N", 0);
    LINE(0x3344, 'A'); LINE(0x3355, 'C'); NONE();
    song_update("pBGM_X_N", 0); NONE();   // the same music: shown once
    g_now += SONG_SECONDS; LINE(0x3344, 0); LINE(0x3355, 0); NONE();   // gone again
    g_version = 1; song_update("pBGM_X_N", 0); LINE(0x3344, 'B'); LINE(0x3355, 'C');   // switched
    song_update("pBGM_X_F", 1); NONE();   // the last lap's music is the same song
    g_has_last = 1; g_serial++; g_version = 0; song_update("pBGM_X_N", 0); LINE(0x3344, 'A'); LINE(0x3355, 'C');
    song_update("pBGM_X_F", 1); LINE(0x3344, 'L'); LINE(0x3355, 'C');   // a last lap with a song of its own
    g_now += SONG_SECONDS; LINE(0x3344, 0); LINE(0x3355, 0);
    g_has_song = 0; g_serial++; song_update("pBGM_X_N", 0); NONE();   // a music the mod has no song of
    song_update(NULL, 0);
}

int main(void) {
    uint64_t r[100];
    mk8_hud_attach(); assert(g_gate && t_gate_number == OBS_MK8_HUD);   // as the library's init: its gate
    g_main = test_main; g_clock = test_clock;
    static uint8_t part[0x100] __attribute__((aligned(8))), part2[0x100] __attribute__((aligned(8)));
    uint64_t anims = 0xA11A; memcpy(part + PART_ANIMS, &anims, 8); part[PART_PLAYER] = 2;
    uint8_t stack[0x40] __attribute__((aligned(16))) = {0};

    // the set-up's lookup: the first pass asks for T_SOM_00 (x0 the layout at +0x30, x1 a SafeString {x21, name} at sp), b.ne once more
    reg_frame(r); r[19] = (uint64_t)(uintptr_t)part; r[0] = 0x1111; r[21] = 0x2222; r[GATE_SP] = (uint64_t)(uintptr_t)stack - 16;
    g_gate(r, H_FIND);
    uint64_t vt, name; memcpy(&vt, stack, 8); memcpy(&name, stack + 8, 8);
    assert(r[0] == (uint64_t)(uintptr_t)part + PART_LAYOUT && r[1] == (uint64_t)(uintptr_t)stack && vt == 0x2222 && !strcmp((const char *)(uintptr_t)name, "T_SOM_00"));
    assert(!(r[NZCV] & Z));
    // the next passes look the song's two lines up
    r[0] = 0x3333; g_gate(r, H_FIND); memcpy(&name, stack + 8, 8); assert(!(r[NZCV] & Z) && !strcmp((const char *)(uintptr_t)name, "T_SongName_00") && r[0] == (uint64_t)(uintptr_t)part + PART_LAYOUT);
    r[0] = 0x3344; g_gate(r, H_FIND); memcpy(&name, stack + 8, 8); assert(!(r[NZCV] & Z) && !strcmp((const char *)(uintptr_t)name, "T_SongAuthor_00"));
    // the last pass: the panes are kept, the game gets T_Molec_00 at +0xc8 and x8 = [x19 + 0x70], and goes on (Z)
    r[0] = 0x3355; g_gate(r, H_FIND);
    uint64_t molec; memcpy(&molec, part + PART_PANE_MOLEC, 8);
    assert(r[0] == 0x1111 && molec == 0x1111 && r[8] == anims && (r[NZCV] & Z) && g_part[slot((uint64_t)(uintptr_t)part, 0)].pane[P_SOM] == 0x3333
           && g_part[slot((uint64_t)(uintptr_t)part, 0)].pane[P_TITLE] == 0x3344 && g_part[slot((uint64_t)(uintptr_t)part, 0)].pane[P_AUTHOR] == 0x3355);
    song_settle(part);   // a new part's two lines are set once (empty: no song)
    // a layout without T_SOM_00 (the game's own): no pane, the game's values as before
    reg_frame(r); r[19] = (uint64_t)(uintptr_t)part2; r[0] = 0x4444; r[GATE_SP] = (uint64_t)(uintptr_t)stack - 16; g_gate(r, H_FIND);
    for (int k = 0; k < PANES; k++) { r[0] = 0; g_gate(r, H_FIND); }
    memcpy(&molec, part2 + PART_PANE_MOLEC, 8); assert(r[0] == 0x4444 && molec == 0x4444 && g_part[slot((uint64_t)(uintptr_t)part2, 0)].pane[P_SOM] == 0);

    // the update: the speed of the part's player (racer 2) times 10, in full-width digits, only when the number changes
    race(1, 5.33f);
    reg_frame(r); r[19] = (uint64_t)(uintptr_t)part; g_gate(r, H_SPEED);
    assert(r[0] == 0x3333 && text_is(r[1], "53"));
    reg_frame(r); r[19] = (uint64_t)(uintptr_t)part; g_gate(r, H_SPEED); assert(r[0] == 0);   // the same number: nothing to set
    race(1, 0.0f); reg_frame(r); r[19] = (uint64_t)(uintptr_t)part; g_gate(r, H_SPEED); assert(r[0] == 0x3333 && text_is(r[1], "0"));
    race(1, 250.0f); reg_frame(r); r[19] = (uint64_t)(uintptr_t)part; g_gate(r, H_SPEED); assert(r[0] == 0x3333 && text_is(r[1], "999"));
    race(0, 6.0f); reg_frame(r); r[19] = (uint64_t)(uintptr_t)part; g_gate(r, H_SPEED); assert(r[0] == 0x3333 && text_is(r[1], "0"));   // no race: 0
    race(1, 6.0f); reg_frame(r); r[19] = (uint64_t)(uintptr_t)part2; g_gate(r, H_SPEED); assert(r[0] == 0);   // no pane: the setter returns at once
    reg_frame(r); r[19] = 0x12345678; g_gate(r, H_SPEED); assert(r[0] == 0);   // a part the set-up never saw
    reg_frame(r); r[19] = (uint64_t)(uintptr_t)part; g_gate(r, H_SPEED); assert(r[0] == 0x3333 && text_is(r[1], "60"));
    part[PART_PLAYER] = 12; reg_frame(r); r[19] = (uint64_t)(uintptr_t)part; g_gate(r, H_SPEED); assert(r[0] == 0x3333 && text_is(r[1], "0"));   // no such racer
    part[PART_PLAYER] = 2; test_song(part);
    test_menu();
    test_bgm_row();
    test_trophy();
    test_bgm_switch();
    test_rename();
    puts("t_mk8_hud: ok");
    return 0;
}
