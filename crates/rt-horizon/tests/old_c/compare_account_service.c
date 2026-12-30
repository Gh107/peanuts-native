// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/host_os/account.rs against the C it was ported from (services.h): random calls of every hook and of what hle_fs.c and the companion ask, for one user and
// for several, with a picker that answers, cancels or is missing, and with pictures of every kind; and, on both sides, whose save and picture it is. Built and run by
// tests/test_services_old_c.py.
#include "services.h"
void *guest_sym(const char *name) { TRACE("<sym %s>", name); abort(); }   // no module is asked here
#include <assert.h>
#include <sys/stat.h>
#define dm_account_save_dir old_dm_account_save_dir
#define dm_account_start_save_dir old_dm_account_start_save_dir
#define dm_account_start_uid old_dm_account_start_uid
#define dm_account_users old_dm_account_users
#include "front.h"
static int picker;   // what the player does: -2 no picker, -1 closes it, else the user
int front_user_select(const char *const *names, const int *offered, int n, int def) { TRACE("<pick of %d, %d first:", n, def); for (int i = 0; i < n; i++) TRACE(" %s %d", names[i], offered[i]); TRACE(">"); return picker; }
// the old C names it twice: for a front end without a picker, which is a function of its own here, and to ask, which both sides do of the one above
#define front_user_select PASTE(select_, __COUNTER__)
#define PASTE(a, b) PASTE_(a, b)
#define PASTE_(a, b) a##b
_Static_assert(__COUNTER__ == 0, "the first count");
#define select_2 (front_user_select_)
static int front_user_select_(const char *const *names, const int *offered, int n, int def) {
#undef front_user_select
    return front_user_select(names, offered, n, def);
#define front_user_select PASTE(select_, __COUNTER__)
}
#include "../../../../archive/c-reference/engine/host/hle_account.c"
#undef front_user_select
#undef dm_account_save_dir
#undef dm_account_start_save_dir
#undef dm_account_start_uid
#undef dm_account_users
int dm_account_save_dir(const void *, const char *, char *, size_t), dm_account_start_save_dir(const char *, char *, size_t), dm_account_start_uid(void *), dm_account_users(void);
extern const hle_force_ent pn_hle_account_force[42];

void hle_signal_system_event(void *g) { TRACE("<signal %d>", *(int *)g); }
void dm_applet_enter(const char *name) { TRACE("<%s opens>", name); }
void dm_applet_leave(void) { TRACE("<closes>"); }

typedef Result (*call)(void *, void *, void *, void *, void *);
static Result ask(const char *name, void *a, void *b, void *c, void *d, void *e) { return ((call)hook(name))(a, b, c, d, e); }
#define A "_ZN2nn7account"
#define N(x) ((void *)(uintptr_t)(x))
static const Uid anna = {{0x78626c0000000001ull, 0x53574e4154495645ull}}, ben = {{0xa, 0xb}}, nobody = {{1, 2}}, zero;
static const Uid *some_uid(void) { static const Uid *const u[] = {&anna, &ben, &nobody, &zero}; return PICK(u); }
typedef struct { const char *users, *user, *images, *says; } setup;
static void begin(int rust, const setup *s) { is_rust = rust; env("DM_USERS", s->users); env("DM_USER", s->user); env("DM_USER_IMAGES", s->images); }
static void random_calls(int rust, const void *arg) {
    begin(rust, arg); static uint8_t b[0x24000], b2[0x100];
    int (*save_dir)(const void *, const char *, char *, size_t) = rust ? dm_account_save_dir : old_dm_account_save_dir, (*start_dir)(const char *, char *, size_t) = rust ? dm_account_start_save_dir : old_dm_account_start_save_dir;
    static const char *const quiet[] = {   // the ones that look at nothing but the places for an answer
        A "10InitializeEv", A "13PushOpenUsersEv", A "36EnsureNetworkServiceAccountAvailableERKNS0_10UserHandleE", A "26GetNetworkServiceAccountIdEPNS0_23NetworkServiceAccountIdERKNS0_10UserHandleE",
        A "37LoadNetworkServiceAccountIdTokenCacheEPmPcmRKNS0_10UserHandleE", A "40ShowLicenseRequirementsForNetworkServiceERKNS0_10UserHandleE", A "29LoadCachedNintendoAccountInfoEPNS0_25CachedNintendoAccountInfoERKNS0_10UserHandleEPvm",
        A "12AsyncContextC1Ev", A "44EnsureNetworkServiceAccountIdTokenCacheAsyncEPNS0_12AsyncContextERKNS0_10UserHandleE", A "12AsyncContext9GetResultEv", A "42NintendoAccountAuthorizationRequestContextC1Ev",
        A "42NintendoAccountAuthorizationRequestContextD1Ev", A "41CreateNintendoAccountAuthorizationRequestEPNS0_42NintendoAccountAuthorizationRequestContextERKNS0_10UserHandleERKNS0_45NintendoAccountAuthorizationRequestParametersEPvm",
        A "42NintendoAccountAuthorizationRequestContext34GetResultWithInteractionIfRequiredEv", A "42NintendoAccountAuthorizationRequestContext10GetIdTokenEPmPcm", A "42NintendoAccountAuthorizationRequestContext20GetAuthorizationCodeEPmPcm",
        A "42NintendoAccountAuthorizationRequestContext8GetStateEPmPcm", A "27StoreSaveDataThumbnailImageERKNS0_3UidEPKvm", A "28DeleteSaveDataThumbnailImageERKNS0_3UidE", A "32IsNetworkServiceAccountAvailableEPbRKNS0_10UserHandleE",
        A "9CloseUserERKNS0_10UserHandleE", A "12AsyncContext6CancelEv", A "12AsyncContext7HasDoneEPb", A "12AsyncContextD1Ev", A "15ShowUserCreatorEv"};
    static const char *const lists[] = {A "13ListOpenUsersEPiPNS0_3UidEi", A "12ListAllUsersEPiPNS0_3UidEi", A "18ListQualifiedUsersEPiPNS0_3UidEi"};
    for (int step = 0; step < 1500; step++) {
        memset(b, 0x5a, 0x200); memset(b2, 0x5a, sizeof b2); int what = R(14); Uid u = *some_uid(); TRACE("%d: ", what);
        switch (what) {
            case 0: case 1: case 2: { const char *name = PICK(quiet); Result r = ask(name, b, b2, N(8), b2 + 0x40, N(16)); int nothing = 0; for (int i = 0; i < old_count; i++) if (!strcmp(old_hooks[i].name, name)) nothing = old_hooks[i].nothing; TRACE("%s %x", name, nothing ? 0 : r); } break;
            case 3: { int max = R(10) - 1; TRACE("%x", ask(PICK(lists), b, b2, N(max), 0, 0)); } break;
            case 4: case 5: { picker = R(11) - 2; if (R(4)) { memset(b2, 0, 0x90); for (int i = 0; i < 8; i++) if (!R(4)) memcpy(b2 + 16 * i, some_uid(), 16); b2[0x80] = (uint8_t)R(2); } TRACE("%x", ask(A "16ShowUserSelectorEPNS0_3UidERKNS0_21UserSelectionSettingsE", b, R(6) ? b2 : NULL, 0, 0, 0)); } break;
            case 6: ask(A "12PopOpenUsersEPiPNS0_10UserHandleEi", b, b2, N(4), 0, 0); TRACE("%x %x", ask(A "22TryOpenPreselectedUserEPNS0_10UserHandleE", b2, 0, 0, 0, 0), ask(A "19OpenPreselectedUserEPNS0_10UserHandleE", b2 + 0x40, 0, 0, 0, 0)); break;
            case 7: TRACE("%x %x", ask(A "17GetLastOpenedUserEPNS0_3UidE", b, 0, 0, 0, 0), ask(A "8OpenUserEPNS0_10UserHandleERKNS0_3UidE", b2, &u, 0, 0, 0)); break;
            case 8: TRACE("%x", ask(A "9GetUserIdEPNS0_3UidERKNS0_10UserHandleE", b, &(UserHandle){{rnd(), rnd(), rnd()}}, 0, 0, 0)); break;
            case 9: TRACE("%x %x %x", ask(A "11GetNicknameEPNS0_8NicknameERKNS0_3UidE", b, &u, 0, 0, 0), ask(A "12GetUserCountEPi", b2, 0, 0, 0, 0), ask(A "16GetUserExistenceEPbRKNS0_3UidE", b2 + 8, &u, 0, 0, 0)); break;
            case 10: { static const int sizes[] = {0, 1, 16, 666, 667, 668, 1 << 17}; uint64_t n = 77; int size = PICK(sizes), no = R(8);
                Result r = ask(A "16LoadProfileImageEPmPvmRKNS0_3UidE", no == 0 ? NULL : &n, no == 1 ? NULL : b, N(size), no == 2 ? NULL : &u, 0); TRACE("image %x %llu", r, (unsigned long long)n); dump("", b, 0x2c0); } break;
            case 11: { char to[80]; memset(to, 0x33, sizeof to); size_t cap = R(3) ? sizeof to : (size_t)R(60); int own = save_dir(R(8) ? &u : NULL, "/data/save", to, cap); TRACE("%d %.79s ", own, cap ? to : ""); memset(to, 0x33, sizeof to); own = start_dir("/s", to, sizeof to); TRACE("%d %s", own, to); } break;
            case 12: TRACE("%d %d", (rust ? dm_account_start_uid : old_dm_account_start_uid)(b), (rust ? dm_account_users : old_dm_account_users)()); break;
            case 13: { int ev = R(9); TRACE("%x %x %d", ask(A "12AsyncContext14GetSystemEventEPNS_2os11SystemEventE", b, &ev, 0, 0, 0), ask(A "42NintendoAccountAuthorizationRequestContext14GetSystemEventEPNS_2os11SystemEventE", b, &ev, 0, 0, 0), ((void *(*)(void *, void *))hook(A "12AsyncContextaSEOS1_"))(b, b2) == b); } break;
        }
        dump("", b, 0xa0); dump("", b2, sizeof b2);
    }
}
static void what_holds(int rust, const void *arg) {   // two users of whom the second plays
    begin(rust, arg); static uint8_t img[1 << 17]; uint64_t n = 0; char text[80]; Uid out[3]; struct { Uid left_out[8]; uint8_t rest[32]; } settings; memset(&settings, 0, sizeof settings); picker = -2;
    int (*start_dir)(const char *, char *, size_t) = rust ? dm_account_start_save_dir : old_dm_account_start_save_dir;
    CHECK(!start_dir("/save", text, sizeof text) && !strcmp(text, "/save_user_000000000000000a000000000000000b"), "the save directory of the user who plays");
#define SELECT() ask(A "16ShowUserSelectorEPNS0_3UidERKNS0_21UserSelectionSettingsE", out, &settings, 0, 0, 0)
    CHECK(!SELECT() && !memcmp(out, &ben, 16), "without a picker the user who plays"); settings.left_out[0] = ben;
    CHECK(!SELECT() && !memcmp(out, &anna, 16), "or the one the game offers"); settings.left_out[1] = anna;
    CHECK(SELECT() == RES_ACC_CANCELLED, "or nobody");
#define LOAD(uid) ask(A "16LoadProfileImageEPmPvmRKNS0_3UidE", &n, img, N(sizeof img), (void *)(uid), 0)
    CHECK(LOAD(&anna) == 0 && n == 667 && img[0] == 0xff && img[1] == 0xd8 && img[665] == 0xff && img[666] == 0xd9 && !memcmp(img, k_default_image, 667), "the default picture (#2046)");
    CHECK(LOAD(&nobody) == RES_FAIL && n == 0, "none for a user who is none"); TRACE("done\n");
}
static void put(const char *dir, const char *uid, const void *p, size_t n) { char path[300]; snprintf(path, sizeof path, "%s/%s.jpg", dir, uid); FILE *f = fopen(path, "wb"); assert(f && fwrite(p, 1, n, f) == n); fclose(f); }

int main(int argc, char **argv) {
    (void)argc; same_table(pn_hle_account_force, sizeof pn_hle_account_force);
    static const char two[] = "78626c000000000153574e4154495645:Anna,000000000000000a000000000000000b:Ben%2C Jr", uid_a[] = "78626c000000000153574e4154495645", uid_b[] = "000000000000000a000000000000000b";
    char dirs[8][270]; static uint8_t big[(1 << 17) + 1], bad[sizeof k_default_image];
    size_t sof = 2; while (k_default_image[sof + 1] != 0xc0) sof += 2 + (size_t)(k_default_image[sof + 2] << 8 | k_default_image[sof + 3]);
    for (int k = 0; k < 8; k++) {   // Anna's own picture, then ones a game's decoder may refuse: progressive, arithmetic, 256 x 128, 12-bit, no JPEG, cut short; a folder in its place
        snprintf(dirs[k], sizeof dirs[k], "%.250s.images%d", argv[0], k); assert(!mkdir(dirs[k], 0755)); memcpy(bad, k_default_image, sizeof bad); size_t n = sizeof bad;
        if (k == 0) bad[sizeof bad - 3] ^= 1;
        if (k == 1) bad[sof + 1] = 0xc2;
        if (k == 2) bad[sof + 1] = 0xc9;
        if (k == 3) bad[sof + 8] = 0x80;
        if (k == 4) bad[sof + 4] = 12;
        if (k == 5) bad[0] = 0x89;
        if (k == 6) n = 3;
        if (k == 7) { char path[320]; snprintf(path, sizeof path, "%s/%s.jpg", dirs[k], uid_a); assert(!mkdir(path, 0755)); } else put(dirs[k], uid_a, bad, n);
        memcpy(big, k_default_image, sizeof bad); put(dirs[k], uid_b, big, k % 2 ? sizeof big : sizeof big - 1);   // over the console's 128 KiB, and just that
    }
    setup runs[] = {{0}, {.users = two}, {.users = two, .user = uid_b, .says = "Ben, Jr"}, {.users = "nonsense,000000000000000a000000000000000b:B%C3%B6", .user = "x"}, {.users = "", .user = uid_a, .images = "/nowhere"}, {.images = ""}};
    for (size_t i = 0; i < sizeof runs / sizeof *runs; i++) { rng = 88172645463325252ull + i * 977; same_trace("random calls", random_calls, &runs[i], runs[i].says ? runs[i].says : "every user is on the game's list", 0); }
    for (int k = 0; k < 8; k++) { setup s = {.users = two, .images = dirs[k]}; rng = 1234567891011ull + (uint64_t)k * 977; same_trace("pictures", random_calls, &s, k ? ": the default picture" : "image 0 667", 0); }
    setup s = {.users = two, .user = uid_b}; same_trace("two users", what_holds, &s, "done", 0);
    return done("account");
}
