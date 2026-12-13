// PEANUTS: Mario Kart 8 Deluxe 4.0.1: a speedometer in the race HUD, as CTGP Deluxe has it. CTGP's plugin (32-bit, it cannot run here) writes the player's
// speed into the text pane T_SOM_00 of its lap and coin layout (rc_L_LapCoin_00, the box right of the lap counter); its mod port brings that layout (a
// "member" row of dev.peanuts.mods.ModPort). Without a layout that has the pane, nothing changes: the lookup finds none and every frame's call does nothing.
// The game reaches the host through the observation gates of its patches.py (games/0100152000022000/patches.py says where), each of a kind below:
//   H_FIND   the lap and coin part's set-up (main+0x5128e0) looks its panes up by name (main+0x8ad8e8). Its lookup of T_Molec_00 (the lap number) runs again
//            for T_SOM_00 and the song's two lines (below), which the host keeps for the part; the game gets T_Molec_00 as before.
//   H_SPEED  the part's update (main+0x512e0c, every frame) ends in a tail call of the game's text setter (main+0x8adc54, pane x0, UTF-16 text x1); the host
//            gives it the speedometer's pane and the speed, or no pane (the setter then returns at once) while the number shown is still right.
// The song's title and composer (CTGP Deluxe's song box) show above the lap counter for some seconds when a race's music starts and when it is switched: two
// text panes the port adds to that layout (T_SongName_00, T_SongAuthor_00) and the texts of its romfs/Peanuts/songs.tsv (mk8_cups.c), set through H_SPEED's
// tail call, one text a frame.
// The main menu (after L+R at the title) shows a line of the port's, who made it, in the game's language: the cups table's "menutext <pane> <label>"
// (mk8_cups.c), a text pane the port added to the menu's layout (mn_TopMenuNX_00) and a game text it added in every language's message.sarc. The
// menu's set-up (main+0x4d7ba4) fills each small button's text with find (main+0x8ad8e8), text of a label (main+0x8adb88) and set (main+0x8adc54);
// its last such block runs a second time for the port's pane:
//   H_MENU_MAIN   after the set-up registers its own layout (bl main+0x8bbf04, x20 its handle): the host keeps the handle
//   H_MENU_LABEL  the label the block asks the text of (mov w0, #0x894): the port's on the second pass
//   H_MENU_NEXT   after the block (add x1, x19, #0x3f0, then b.ne back to the find): the second pass's find (the port's pane in the menu's own
//                 layout), or the replaced instructions and on
// The race music: the sound parameters' music rows (+0x78 of [[main+0x12f9d98]] + 0xa0, 32 bytes a track) are read by the track ID kept in a stack slot
// and checked against their count (cmp wI, wC): H_BGMROW gives an extra track its sound bank track's row (mk8_cups_sound_row), in the register and the slot;
// its own music is then served in that row's stream's place (cups_rom_redirect, mk8_cups.c). The race map's rows (place and size by track and view, Common/Mush/UI.bin,
// +0xf8) are read the same way; an extra track reads the row most tracks share (MAP_TRACK's): the default row, with no scale and no place, put its map big in the middle
// The race music's second version (CTGP Deluxe's B), live: D-pad down in a race switches between a track's music and its B (when the mod has one). The race
// music controller's update (main+0x9e148, every frame) returns through the music manager's play (main+0x79dfc: manager x0, music x1, flag w2), which plays a
// music only when it is not the sound playing. The manager holds the race's two musics (main+0x7fcb8 fills them: the laps' at +0x260, the last lap's at +0x328);
// a switch plays the other one first, the next frame the one that was playing (the files of the version chosen, cups_rom_redirect); every other frame the play
// gets a manager that is muted (it returns at once):
//   H_BGMCTRL    the update's start (mov x19, x0): the host keeps the controller (its manager at +0x880)
//   H_BGMSWITCH  the update's epilogue: the play's arguments
// The main menu's two play buttons are Peanuts' own: Online Play (game text 2105) shows "Peanuts Online" and Wireless Play (2108) "Peanuts Local", in every language
// and with or without a mod (LAN Play, 2109, stays the game's). The texts are set where a label's text (main+0x8adb88) goes to the text setter (mov x1, x0):
//   H_RENAME_LABEL  the big buttons' set-up (main+0x4383c4) loads the label of its button (mov w0, #label) before its shared text tail: the host keeps it
//   H_RENAME        mov x1, x0 after the text of a label: the label kept (the shared tail) or in w19 (the Wireless button's update, main+0x4d8ae4); a renamed one's text
// The cup select's trophy (main+0x479d98): its picture is 3 a cup, for the game's 24 cups (mn_L_Trophy_00's TrophyChange): H_TROPHY gives an extra cup (cup in w9)
// the pictures of one of them (mk8_cups_trophy_cup). H_TROPHY_BLOCK: the save's block (ldr xD, [x0, #0x188]) the won trophy is written to and the shown one read from, an
// extra cup's is the host's (mk8_cups_trophy_block)
#include "ctgp.h"
#include <pthread.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

enum { H_FIND, H_SPEED, H_MENU_MAIN, H_MENU_LABEL, H_MENU_NEXT, H_BGMROW, H_BGMCTRL, H_BGMSWITCH, H_RENAME_LABEL, H_RENAME, H_TROPHY, H_TROPHY_BLOCK };
enum { MENU_LABEL = 0x894, MENU_X1 = 0x3f0 };   // the last button's text label; the instruction H_MENU_NEXT stands for: add x1, x19, #0x3f0
int mk8_cups_menu_text(const char **pane, uint32_t *label);   // mk8_cups.c
int mk8_cups_sound_row(int id);                                // mk8_cups.c
int mk8_cups_trophy_cup(int cup);                              // mk8_cups.c, as the next
uint64_t mk8_cups_trophy_block(uint64_t block, int cup);
enum { MAP_TRACK = 75 };   // the first Booster track: the map row 43 of the game's 99 race tracks have
int mk8_cups_music_switch(const char *playing);   // mk8_cups.c
enum { SONG_LEN = 64 };
int mk8_cups_song(const char *playing, int own, uint16_t title[SONG_LEN], uint16_t author[SONG_LEN]);   // mk8_cups.c, as the next two
unsigned mk8_cups_race_serial(void);
int mk8_cups_music_version(void);
#define SONG_SECONDS 6
// The music manager: the music playing at +0x100, the race's at +0x260 and +0x328. A music: a sead::BufferedSafeString (its text at +8), the sound archive's at +0x98
// and the sound's entry at +0xa8 (the play compares the sounds, main+0x7b2994). Muted when the byte +0xa8 of [manager + 0x28] is set
enum { CTRL_MGR = 0x880, MGR_MUSIC = 0x100, MGR_LAPS = 0x260, MGR_LAST_LAP = 0x328, MUSIC_ARCHIVE = 0x98, MUSIC_SOUND = 0xa8 };
#define BGM_BUTTON DM_BTN_DOWN
static const uint8_t g_mute[0xb0] = {[0xa8] = 1};
static const uint8_t *const g_no_mgr[6] = {[5] = g_mute};
static uint64_t g_bgm_mgr, g_bgm_music; static int g_bgm_next, g_bgm_held;   // g_bgm_next: updates left for the second play (a manager gone by then: none)
static __thread uint64_t t_bgm_ctrl;
static const struct { uint32_t label; const uint16_t *text; } g_rename[] = {{2105, u"Peanuts Online"}, {2108, u"Peanuts Local"}};
static __thread uint32_t t_rename_label;
enum { NZCV = 768 / 8, GATE_SP = 792 / 8, Z = 1u << 30 };
enum { PART_PANE_MOLEC = 0xc8, PART_ANIMS = 0x70, PART_LAYOUT = 0x30, PART_PLAYER = 0xd3, MAX_PARTS = 8, MAX_RACERS = 12 };
// The race manager (main+0x7e7434): [[[main+0x12fb388]] + 0x20] + 8, when bit 2 of its byte +0x180 is set; its racers (main+0x508310, the minimap):
// [[manager + 0x1b0] + 0x238] + 0x50 + index * 8; a racer's kart at +0x50, its speed (float, distance a frame) at +0x574
enum { RACE_ROOT = 0x12fb388, RACER_LIST = 0x238, KART = 0x50, KART_SPEED = 0x574 };
#define SPEED_SCALE 10.0f   // the number shown: the game's speed times this (no unit; CTGP's box has room for 3 digits)

enum { P_SOM, P_TITLE, P_AUTHOR, PANES };
static const char *const PANE_NAMES[PANES] = {"T_SOM_00", "T_SongName_00", "T_SongAuthor_00"};
static struct { uint64_t part, pane[PANES]; int shown; uint16_t text[4]; unsigned song[PANES]; uint16_t line[PANES][SONG_LEN]; } g_part[MAX_PARTS];
// The song shown: its two lines (empty: none), a number that changes with them, and when they go
static pthread_mutex_t g_song_lock = PTHREAD_MUTEX_INITIALIZER;
static struct { uint16_t line[PANES][SONG_LEN]; unsigned n; int64_t until; } g_song = {.n = 1};
static __thread int t_pass;
static int64_t (*g_clock)(void) = NULL;   // the tests give a clock of their own
static int64_t seconds(void) { if (g_clock) return g_clock(); struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec; }
static __thread uint64_t t_pending_part, t_pending_molec;   // between the two passes of a part's lookup
static __thread uint64_t t_menu_layout; static __thread uint32_t t_menu_label; static __thread int t_menu_pass;   // the main menu's set-up

static uint8_t *main_base(void) { return ctgp_main(NULL); }
static uint64_t (*g_main)(void) = NULL;   // the tests give main's base of their own
static uint64_t base(void) { return g_main ? g_main() : (uint64_t)(uintptr_t)main_base(); }
static uint64_t rd(uint64_t a) { return a && !(a & 7) ? *(const uint64_t *)(uintptr_t)a : 0; }

// The speed of racer index (the part's player), or -1 when there is no race or no such racer
static float racer_speed(int index) {
    uint64_t b = base(), m = b ? rd(rd(rd(rd(b + RACE_ROOT)) + 0x20) + 8) : 0;
    if (!m || !(*(const uint8_t *)(uintptr_t)(m + 0x180) & 4) || index < 0 || index >= MAX_RACERS) return -1;
    uint64_t kart = rd(rd(rd(rd(m + 0x1b0) + RACER_LIST) + 0x50 + 8 * (uint64_t)index) + KART);
    return kart && !(kart & 3) ? *(const float *)(uintptr_t)(kart + KART_SPEED) : -1;
}

static int slot(uint64_t part, int make) {
    for (int i = 0; i < MAX_PARTS; i++) if (g_part[i].part == part) return i;
    if (!make) return -1;
    for (int i = 0; i < MAX_PARTS; i++) if (!g_part[i].part) { g_part[i].part = part; return i; }
    memmove(&g_part[0], &g_part[1], sizeof g_part[0] * (MAX_PARTS - 1));   // the oldest part goes (a part of a race long over)
    memset(&g_part[MAX_PARTS - 1], 0, sizeof g_part[0]); g_part[MAX_PARTS - 1].part = part;
    return MAX_PARTS - 1;
}

// Shows the song of the race music playing when it is another race's, another version or (a last lap's own song) another music than the one shown last
static void song_update(const char *playing, int last_lap) {
    static unsigned serial; static int version, lap;   // of the music looked at last (the music controllers' updates run on one thread)
    unsigned s = mk8_cups_race_serial(); int v = mk8_cups_music_version();
    if (s == serial && v == version && last_lap == lap) return;
    int own = s == serial && v == version;   // only the last lap began: its song shows when it has one of its own
    serial = s; version = v; lap = last_lap;
    uint16_t title[SONG_LEN], author[SONG_LEN];
    if (!mk8_cups_song(playing, own, title, author)) return;
    pthread_mutex_lock(&g_song_lock);
    memcpy(g_song.line[P_TITLE], title, sizeof title); memcpy(g_song.line[P_AUTHOR], author, sizeof author);
    g_song.n++; g_song.until = seconds() + SONG_SECONDS;
    pthread_mutex_unlock(&g_song_lock);
}

// The next of the song's lines a part does not show yet: 1 with its pane and text
static int song_line(int i, uint64_t *pane, const uint16_t **text) {
    int found = 0;
    pthread_mutex_lock(&g_song_lock);
    if (g_song.line[P_TITLE][0] && seconds() >= g_song.until) { memset(g_song.line, 0, sizeof g_song.line); g_song.n++; }
    for (int k = P_TITLE; k < PANES && !found; k++) {
        if (g_part[i].song[k] == g_song.n || !g_part[i].pane[k]) continue;
        g_part[i].song[k] = g_song.n;
        memcpy(g_part[i].line[k], g_song.line[k], sizeof g_part[i].line[k]);
        *pane = g_part[i].pane[k]; *text = g_part[i].line[k]; found = 1;
    }
    pthread_mutex_unlock(&g_song_lock);
    return found;
}

// The number in the game's own digits (full-width, as main+0x8bf59c writes them for this font)
static void digits(uint16_t *out, int v) {
    char s[8]; snprintf(s, sizeof s, "%d", v < 0 ? 0 : v > 999 ? 999 : v);
    int n = 0; for (; s[n]; n++) out[n] = (uint16_t)(0xFF10 + s[n] - '0');
    out[n] = 0;
}

static void hud_gate(uint64_t *regs, int param) {
    switch (param & 15) {
    case H_FIND: {   // nop after `bl main+0x8ad8e8` (x0 = the pane found), before `fmov s8, wzr; b.ne <the bl>`; it stands for `ldr x8, [x19, #0x70]` and `str x0, [x19, #0xc8]`
        uint64_t part = regs[19];
        if (t_pending_part != part) { t_pending_part = part; t_pending_molec = regs[0]; t_pass = 0; }   // the first pass: x0 is T_Molec_00
        else { int i = slot(part, 1); g_part[i].pane[t_pass] = regs[0]; g_part[i].song[t_pass] = 0; t_pass++; }   // the next ones: x0 is the pane looked up, or null
        if (t_pass < PANES) {   // look the next pane up the same way (x0 the layout, x1 a sead::SafeString at sp: {vtable x21, name})
            uint8_t *sp = (uint8_t *)(uintptr_t)(regs[GATE_SP] + 16);
            uint64_t name = (uint64_t)(uintptr_t)PANE_NAMES[t_pass];
            memcpy(sp, &regs[21], 8); memcpy(sp + 8, &name, 8);
            regs[0] = part + PART_LAYOUT; regs[1] = (uint64_t)(uintptr_t)sp;
            regs[NZCV] = 0;   // b.ne: once more
            return;
        }
        int i = slot(part, 1);
        g_part[i].shown = -1;
        if (g_part[i].pane[P_SOM]) LOG("mk8 hud: a speedometer in the race HUD (%s of part %#llx)%s", PANE_NAMES[P_SOM], (unsigned long long)part, g_part[i].pane[P_TITLE] ? ", and the song's lines" : "");
        regs[0] = t_pending_molec; t_pending_part = 0;
        memcpy((uint8_t *)(uintptr_t)part + PART_PANE_MOLEC, &regs[0], 8);
        regs[8] = rd(part + PART_ANIMS);
        regs[NZCV] = Z;
        return;
    }
    case H_SPEED: {   // `ldp x29, x30, [sp, #0x70]` of the part's update; the update returns through `b main+0x8adc54` (x0 pane, x1 text)
        uint64_t part = regs[19];
        int i = slot(part, 0);
        regs[0] = 0;
        if (i < 0) return;
        uint64_t pane; const uint16_t *text;
        if (song_line(i, &pane, &text)) { regs[0] = pane; regs[1] = (uint64_t)(uintptr_t)text; return; }   // one text a frame: the song's lines first
        if (!g_part[i].pane[P_SOM]) return;
        float s = racer_speed(*(const uint8_t *)(uintptr_t)(part + PART_PLAYER));
        int v = s < 0 ? 0 : (int)(s * SPEED_SCALE + 0.5f);
        if (v == g_part[i].shown) return;   // the number shown is still right
        g_part[i].shown = v;
        digits(g_part[i].text, v);
        regs[0] = g_part[i].pane[P_SOM]; regs[1] = (uint64_t)(uintptr_t)g_part[i].text;
        return;
    }
    case H_BGMROW: {   // cmp wI, wC of a music (map: bit 20) row read: the index wI, also in the slot at [base + offset]. Bits 4-13 the offset (signed), 14-18 I, 19 base sp (else x29)
        int ri = param >> 14 & 31, rb = param >> 19 & 1 ? 31 : 29; int32_t off = (int32_t)((uint32_t)(param >> 4 & 0x3ff) << 22) >> 22;
        int32_t id = (int32_t)regs[ri], row = mk8_cups_sound_row(id);
        if (row == id) return;
        if (param >> 20 & 1) row = MAP_TRACK;
        regs[ri] = (uint32_t)row;
        memcpy((uint8_t *)(uintptr_t)((rb == 31 ? regs[GATE_SP] + 16 : regs[rb]) + (uint64_t)(int64_t)off), &row, 4);
        return;
    }
    case H_TROPHY:   // add w9, w9, w9, lsl #1: the cup whose trophy pictures show
        regs[9] = (uint32_t)mk8_cups_trophy_cup((int)(uint32_t)regs[9]);
        return;
    case H_TROPHY_BLOCK: {   // ldr xD, [x0, #0x188]. Bits 4-8 D, 9: the cup at [x19 + 4] (else [x20])
        int32_t cup; memcpy(&cup, (const void *)(uintptr_t)(param >> 9 & 1 ? regs[19] + 4 : regs[20]), 4);
        regs[param >> 4 & 31] = mk8_cups_trophy_block(rd(regs[0] + 0x188), cup);
        return;
    }
    case H_BGMCTRL:   // mov x19, x0: the controller
        t_bgm_ctrl = regs[0];
        return;
    case H_BGMSWITCH: {   // `ldp x29, x30, [sp, #0x20]` of the controller's update; it returns through `b main+0x79dfc`
        regs[0] = (uint64_t)(uintptr_t)g_no_mgr; regs[2] = 0;
        uint64_t btn = 0, mgr = rd(t_bgm_ctrl + CTRL_MGR); dm_pad_raw(NULL, &btn, NULL);
        int press = (btn & BGM_BUTTON) && !g_bgm_held; g_bgm_held = !!(btn & BGM_BUTTON);
        if (g_bgm_next) {   // the frame after the other music: the one that was playing, now in the version chosen
            g_bgm_next--;
            if (mgr && mgr == g_bgm_mgr) { regs[0] = mgr; regs[1] = g_bgm_music; g_bgm_next = 0; }
            return;
        }
        if (!mgr) return;
        uint64_t sound = rd(mgr + MGR_MUSIC + MUSIC_SOUND), laps = mgr + MGR_LAPS, last = mgr + MGR_LAST_LAP;
        uint64_t own = sound && sound == rd(laps + MUSIC_SOUND) ? laps : sound && sound == rd(last + MUSIC_SOUND) ? last : 0, other = own == laps ? last : laps;
        if (own) song_update((const char *)(uintptr_t)rd(mgr + MGR_MUSIC + 8), own == last);
        if (!press || !own || !rd(other + MUSIC_ARCHIVE) || !rd(other + MUSIC_SOUND) || !mk8_cups_music_switch((const char *)(uintptr_t)rd(mgr + MGR_MUSIC + 8))) return;   // no race music playing
        g_bgm_mgr = mgr; g_bgm_music = own; g_bgm_next = 8;
        regs[0] = mgr; regs[1] = other;
        return;
    }
    case H_RENAME_LABEL:   // mov w0, #label (bits 4-19 of the parameter) before the big buttons' shared text tail
        t_rename_label = (uint32_t)param >> 4 & 0xffff;
        return;
    case H_RENAME: {   // mov x1, x0 after the text of a label (x0): bit 4 of the parameter, the label in w19; else the one kept
        uint32_t label = param >> 4 & 1 ? (uint32_t)regs[19] : t_rename_label;
        t_rename_label = 0;
        for (size_t i = 0; i < sizeof g_rename / sizeof g_rename[0]; i++) if (label == g_rename[i].label) regs[0] = (uint64_t)(uintptr_t)g_rename[i].text;
        return;
    }
    case H_MENU_MAIN:   // the menu's own layout handle, in x20 after its registration
        t_menu_layout = regs[20]; t_menu_pass = 0;
        return;
    case H_MENU_LABEL:   // nop for `mov w0, #0x894`
        regs[0] = t_menu_pass ? t_menu_label : MENU_LABEL;
        return;
    case H_MENU_NEXT: {   // nop for `add x1, x19, #0x3f0`, before `b.ne <the block's find>` (the cut `mov x0, x19`)
        const char *pane; uint32_t label;
        if (!t_menu_pass && t_menu_layout && mk8_cups_menu_text(&pane, &label)) {   // once more: find the port's pane in the menu's own layout (a SafeString {x21, name} at sp)
            uint8_t *sp = (uint8_t *)(uintptr_t)(regs[GATE_SP] + 16);
            uint64_t name = (uint64_t)(uintptr_t)pane;
            memcpy(sp, &regs[21], 8); memcpy(sp + 8, &name, 8);
            regs[0] = t_menu_layout; regs[1] = (uint64_t)(uintptr_t)sp;
            t_menu_pass = 1; t_menu_label = label;
            regs[NZCV] = 0;
            return;
        }
        t_menu_pass = 0; t_menu_layout = 0;
        regs[1] = regs[19] + MENU_X1; regs[0] = regs[19];
        regs[NZCV] = Z;
        return;
    }
    }
}

void mk8_hud_attach(void) { ctgp_host->gate("OBS_MK8_HUD", OBS_MK8_HUD, hud_gate); }   // mod_ctgp.c's init
