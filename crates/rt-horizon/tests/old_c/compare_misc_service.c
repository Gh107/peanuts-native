// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/misc.rs and its parts against the C they were ported from (services.h): every hook many times with random arguments, the add-on list over real
// folders, the camera storages over a buffer of the game's, and the profanity filter over fake SDK tables. Built and run by tests/test_services_old_c.py.
#define coop_env_node no_coop_env_node   // this one has a node of its own
#include "services.h"
#undef coop_env_node
#define NX_COOP_VENDOR 1
#include <stdatomic.h>
#include <sys/stat.h>
#include "../include/pn_multiplayer.h"
#define dm_chat_camera_image old_dm_chat_camera_image
#include "../../../../archive/c-reference/engine/host/hle_misc.c"
#undef dm_chat_camera_image
int dm_chat_camera_image(uint32_t, uint8_t **, uint64_t *, uint32_t *, uint32_t *, uint32_t *);
extern const hle_force_ent pn_hle_misc_force[141];

// ---------- The rest of the host ----------
static _Alignas(16) uint8_t memory[8][0x200];   // what the pointers of a call point to
static uint8_t *pictures;                       // the buffer a camera storage gets
enum { PICTURES = 4 * 1920 * 1080 * 4 + 0x1000 };
static void arg(const void *p) {
    uintptr_t d = (uintptr_t)p - (uintptr_t)memory, c = (uintptr_t)p - (uintptr_t)pictures;
    if (d < sizeof memory) TRACE(" m%d+%d", (int)(d / 0x200), (int)(d % 0x200));
    else if (c < PICTURES) TRACE(" picture+%llx", (unsigned long long)c);
    else if (((uintptr_t)p >> 20) == 0) TRACE(" %llx", (unsigned long long)(uintptr_t)p);
    else TRACE(" host's, aligned to %d", (int)(1 << __builtin_ctzll((uintptr_t)p | 16)));   // an event of the host's own: each side has its own
}
coop_node *coop_env_node(const coop_hooks *h) { (void)h; TRACE("<node>"); return (coop_node *)0x40; }
void hle_bind_system_event(void *ev, int autoclear) { TRACE("<bind"); arg(ev); TRACE(" %d>", autoclear); }
void dm_applet_enter(const char *name) { TRACE("<%s opens>", name); }
void dm_applet_leave(void) { TRACE("<closes>"); }
static module_t main_module = {.name = "main", .build_id = "0123456789ABCDEF0123456789ABCDEF"};
module_t *g_mod = &main_module; int g_nmod = 1;
const char *dm_main_build_id(void) { return main_module.build_id; }

// The SDK's ProfanityFilter: its table and its methods, which are only addresses. Those the loader took over are the host's, in no module
typedef struct { const char *coop, *folder, *owned; const char *slots; const char *says; } setup;
static uint8_t sdk_code[0x100], other_code[0x100], host_code[0x100];   // three places for an address to be in
static void *sdk_table[50];
static const char *const methods[] = {"_ZN2nn3ngc15ProfanityFilterD1Ev", "_ZN2nn3ngc15ProfanityFilterD0Ev", "_ZN2nn3ngc15ProfanityFilter8FinalizeEv", "_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKcm",
    "_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKDsm", "_ZN2nn3ngc15ProfanityFilter19CheckProfanityWordsEPjjPPKtm", "_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPcj",
    "_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPDsj", "_ZN2nn3ngc15ProfanityFilter24MaskProfanityWordsInTextEPiPtj"};
static const char *slots;
void *guest_sym(const char *name) {
    TRACE("<sym %s>", name);
    if (!strcmp(name, "_ZTVN2nn3ngc15ProfanityFilterE")) return slots ? sdk_table : NULL;
    for (int i = 0; i < 9; i++) if (!strcmp(name, methods[i])) return i == 1 ? NULL : sdk_code + 16 * i;   // one the SDK does not export
    abort();
}
#define IN(place, p) ((uintptr_t)(p) - (uintptr_t)(place) < sizeof(place))
module_t *module_of(const void *p) { return IN(sdk_code, p) || IN(sdk_table, p) ? &main_module : IN(other_code, p) ? &main_module + 1 : NULL; }

// ---------- The scripts ----------
static void begin(int rust, const setup *s) {
    is_rust = rust; env("DM_COOP", s->coop); env("DM_AOC_DIR", s->folder); env("DM_AOC_OWNED", s->owned);
    slots = s->slots;
    sdk_table[0] = (void *)7, sdk_table[1] = (void *)0x1234567;
    for (int i = 0; slots && slots[i]; i++)   // a digit: that method; s: other SDK code; h: the host's; o: another module's; e: no address
        sdk_table[2 + i] = slots[i] >= '0' && slots[i] <= '8' ? (void *)(sdk_code + 16 * (slots[i] - '0')) : slots[i] == 's' ? sdk_code + 0xf0 : slots[i] == 'h' ? host_code + i : slots[i] == 'o' ? (void *)other_code : (void *)0xffff;
}
static int is(const char *name, const char *part) { return strstr(name, part) != NULL; }
static uint64_t of(uint64_t rare, int most) { return R(9) ? (uint64_t)R(most) : rare; }
static void every_hook(int rust, const void *a) {
    begin(rust, a);
    static const int widths[] = {31, 32, 33, 384, 640, 1920, 1921, 0, -1}, heights[] = {31, 32, 216, 1080, 1081, -5}, counts[] = {0, 1, 3, 4, 5, -1};
    for (int step = 0; step < 20000; step++) {
        int k = R(old_count); const char *name = old_hooks[k].name;
        if (is(name, "ProfanityFilterC1Ev")) continue;
        for (size_t i = 0; i < sizeof memory; i += 8) { uint64_t v = rnd(); memcpy((uint8_t *)memory + i, &v, 8); }
        uint64_t x[8];
        for (int i = 0; i < 8; i++) x[i] = !R(6) ? 0 : (uint64_t)(uintptr_t)memory[i];
#define HERE(i) x[i] = (uint64_t)(uintptr_t)memory[i]   // never null: neither side looks
        if (is(name, "ListAddOnContentEPiii") && is(name, "3aoc")) HERE(0), x[1] = (uint64_t)(int64_t)(R(9) - 2), x[2] = (uint64_t)(int64_t)(R(9) - 2);
        else if (is(name, "ShowAddOnContentLost")) x[1] = rnd();
        else if (is(name, "ShowErrorENS_6Result") || is(name, "NpadStyleTagEEE") || is(name, "SetGuestNpadJoyHoldType")) x[0] = rnd();
        else if (is(name, "CheckProfanityWords")) HERE(1), x[4] = (uint64_t)R(0x81);
        else if (is(name, "GetConnectionStateE") || is(name, "GetGuestVibrationDeviceInfo") || is(name, "GetRoomInfo") || is(name, "CameraImageEPNS_2gs")) HERE(0);
        else if (is(name, "CameraVideoBufferSize")) x[0] = (uint64_t)PICK(widths), x[1] = (uint64_t)PICK(heights), x[2] = (uint64_t)PICK(counts);
        else if (is(name, "CameraVideoStorageEP") && is(name, "Initialize")) {
            x[0] = (uint64_t)(uintptr_t)memory + (uint64_t)R(40); x[1] = (uint64_t)(R(5) ? 32 + R(200) : PICK(widths)); x[2] = (uint64_t)(R(5) ? 32 + R(200) : PICK(heights)); x[3] = (uint64_t)(R(5) ? 1 + R(4) : PICK(counts));
            x[4] = (uint64_t)(uintptr_t)(R(9) ? pictures + 0x100 * R(16) : NULL); x[5] = of(100, PICTURES - 0x1000);
        }
        else if (is(name, "CameraVideoStorageEP")) x[0] = (uint64_t)(uintptr_t)memory + (uint64_t)R(40);
        else if (is(name, "CameraImageHandle")) x[0] = (uint64_t)(uintptr_t)memory + (uint64_t)R(40), x[1] = of((uint64_t)-1, 5);
        TRACE("%s:", name); for (int i = 0; i < 6; i++) arg((void *)(uintptr_t)x[i]);
        if (is(name, "GetChattingUid")) { chat_uid_t u = ((chat_uid_t (*)(void))hook(name))(); TRACE(" = %llx %llx\n", (unsigned long long)u.a, (unsigned long long)u.b); continue; }
        uint64_t r = ((uint64_t (*)(uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t, uint64_t))hook(name))(x[0], x[1], x[2], x[3], x[4], x[5], x[6], x[7]);
        if (is(name, "ChangedEventEv") || is(name, "GetPurchasedEvent")) arg((void *)(uintptr_t)r);
        else if (is(name, "BufferSize") || is(name, "WindowHandle") || is(name, "GetErrorCode")) TRACE(" = %llx", (unsigned long long)r);
        else if (!old_hooks[k].nothing) TRACE(" = %x", (unsigned)r);
        if (is(name, "CameraImageHandle")) {
            uint8_t *at = memory[7]; uint64_t size = 1; uint32_t w = 2, h = 3, stride = 4, handle = R(4) ? (uint32_t)r : (uint32_t)(r ^ (1ull << R(32)));
            int got = (is_rust ? dm_chat_camera_image : old_dm_chat_camera_image)(handle, &at, &size, &w, &h, &stride);
            TRACE(" -> %d", got); arg(at); TRACE(" %llx %u %u %u", (unsigned long long)size, w, h, stride);
        }
        if (is(name, "CameraVideoStorageEP") && x[4]) { uint64_t sum = 0; for (int i = 0; i < 0x40000; i += 61) sum += pictures[i]; TRACE(" %llx", (unsigned long long)sum); memset(pictures, 0x33, 0x50000); }
        TRACE("\n"); for (int i = 0; i < 6; i++) { uint64_t h = 14695981039346656037ull; for (int j = 0; j < 0x200; j++) h = (h ^ memory[i][j]) * 1099511628211ull; TRACE(" %llx", (unsigned long long)h); }
        TRACE("\n");
    }
}
static void add_ons(int rust, const void *a) {
    begin(rust, a);
    int (*count)(void) = (int (*)(void))hook("_ZN2nn3aoc17CountAddOnContentEv"), (*list)(int *, int, int) = (int (*)(int *, int, int))hook("_ZN2nn3aoc16ListAddOnContentEPiii"), out[8];
    memset(out, 0x11, sizeof out);
    TRACE("%d %d %d\n", count(), list(out, 0, 8), count()); dump("", out, sizeof out);
}
static void profanity(int rust, const void *a) {
    begin(rust, a);
    void (*make)(void *) = (void (*)(void *))hook("_ZN2nn3ngc15ProfanityFilterC1Ev");
    void **objects[2] = {(void **)&memory[0][0], (void **)&memory[1][0]};
    make(NULL); make(objects[0]); make(objects[1]); make((uint8_t *)memory[2] + 3);
    TRACE("%d\n", objects[0][0] == objects[1][0]);
    if (!objects[0][0]) { TRACE("no table\n"); return; }
    void **vt = objects[0][0];
    TRACE("%p %p\n", vt[-2], vt[-1]);
    for (int i = 0; i < 40; i++) {
        TRACE("%d:", i);
        if (!vt[i]) { TRACE(" 0\n"); continue; }
        if (vt[i] == sdk_table[2 + i]) { TRACE(" kept\n"); continue; }
        uint32_t flags[8]; memset(flags, 0x22, sizeof flags);
        uint32_t r = ((uint32_t (*)(void *, void *, uint32_t, void *, uint64_t))vt[i])(objects[0], flags, 5, NULL, 6);
        if (slots[i] != '0' && slots[i] != '2') TRACE(" %x", r);   // (those two return nothing)
        ((uint32_t (*)(void *, void *, uint32_t, void *, uint64_t))vt[i])(objects[0], NULL, 5, NULL, 6);
        dump("", flags, sizeof flags);
    }
}

int main(void) {
    same_table(pn_hle_misc_force, sizeof pn_hle_misc_force);
    pictures = calloc(1, PICTURES);
    char folder[] = "/tmp/compare_misc.XXXXXX", p[200]; if (!pictures || !mkdtemp(folder)) return 2;
    static const char *const names[] = {"1", "2.nup", "3", "12", "7", "notes.txt", "x7.img", "0", "2001"};   // (whether one opens is host_os/fs/content.rs on both sides)
    for (int i = 0; i < 9; i++) { snprintf(p, sizeof p, "%s/%s", folder, names[i]); if (strchr(names[i], '.') || names[i][0] == '0') { FILE *f = fopen(p, "w"); if (f) fclose(f); } else mkdir(p, 0755); }
    const setup every[] = {{.folder = folder, .says = "[dm] aoc: reporting 4 add-on contents {1,3,7,12} ("}, {.coop = "auto", .says = "[dm] err::ShowError Result=0x"}, {.says = "[dm] [RED] GameChat: more than 16 camera video storages"}};
    for (size_t i = 0; i < sizeof every / sizeof *every; i++) { rng += i * 977; same_trace("every hook", every_hook, &every[i], every[i].says, 0); }
    const setup lists[] = {{.says = "{} (no DM_AOC_DIR)"}, {.folder = "", .says = "{} (no DM_AOC_DIR)"}, {.folder = folder, .owned = "0", .says = "{} (DM_AOC_OWNED=0)"}, {.folder = folder, .owned = "1", .says = "{1,3,7,12} (/tmp"},
                           {.folder = folder, .owned = "00", .says = "{1,3,7,12}"}, {.folder = "/tmp/compare_misc.none", .says = "{} (/tmp/compare_misc.none)"}};
    for (size_t i = 0; i < sizeof lists / sizeof *lists; i++) same_trace("add-ons", add_ons, &lists[i], lists[i].says, 0);
    static const setup tables[] = {{.slots = NULL, .says = "objects keep none"}, {.slots = "02hh3s678e", .says = "of 9 slots"}, {.slots = "012345678sse", .says = "of 11 slots (8 matched"}, {.slots = "0ss678o12", .says = "of 6 slots"}, {.slots = "e", .says = "of 0 slots"},
                                   {.slots = "0ssssssssssssssssssssssssssssssssssssssssssssse", .says = "of 40 slots"}, {.slots = "o", .says = "of 0 slots"}};
    for (size_t i = 0; i < sizeof tables / sizeof *tables; i++) same_trace("profanity", profanity, &tables[i], tables[i].says, 0);
    for (int i = 0; i < 9; i++) { snprintf(p, sizeof p, "%s/%s", folder, names[i]); remove(p); }
    rmdir(folder);
    return done("misc");
}
