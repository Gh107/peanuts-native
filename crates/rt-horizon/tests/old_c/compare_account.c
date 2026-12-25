// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/account.rs against the C it was ported from (old_account.h): random DM_USERS and DM_USER, whole and damaged, with the same users and log lines from each;
// then every user's index and save directory, the user selector with random settings and answers of the picker, and random pictures. It also fails when a case was never
// reached. Built and run by tests/test_account_old_c.py.
#include "old_account.h"
#include "pn_horizon.h"

static uint64_t rs = 88172645463325252ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
#define R(n) ((unsigned)(rnd() % (n)))
#define PICK(a) ((a)[R(sizeof(a) / sizeof *(a))])
static long failed;
#define SAME(c, ...) do { if (!(c) && failed++ < 10) { printf("DIFF line %d: ", __LINE__); printf(__VA_ARGS__); puts(""); } } while (0)

enum { NONE_SET, BAD_ENTRY, TWICE, FULL, BAD_START, OTHER_START, NO_NAME, LONG_NAME, FIRST_USER, OTHER_SAVE, CUT_SAVE, NOBODY, NOT_ASKED, ASKED, CLOSED, NO_PICKER, PICTURE, SEEN };
static const char *const seen_name[SEEN] = {"no list", "bad entry", "twice", "eight users", "bad start", "another start", "no name", "long name", "the first user", "another save", "cut save", "nobody",
    "not asked", "asked", "closed", "no picker", "a good picture"};
static long seen[SEEN];

static char new_log[8192]; static size_t new_nlog;
static void new_say(const char *line) { new_nlog += (size_t)snprintf(new_log + new_nlog, sizeof new_log - new_nlog, "%s\n", line); }

// The front end's picker: a scripted answer, and what it was asked
static int answer, asked, asked_offered[8], asked_def; static char asked_names[8][33];
static int front_user_select(const char *const *names, const int *offered, int n, int def) {
    asked = n; asked_def = def;
    for (int k = 0; k < n; k++) { asked_offered[k] = offered[k]; snprintf(asked_names[k], sizeof asked_names[k], "%s", names[k]); }
    return answer;
}

static void a_uid(char *out) {   // few of them, so that they come twice; 32 characters, most of them digits
    static const char *const some[] = {"78626c000000000153574e4154495645", "78626C000000000153574E4154495645", "00000000000000000000000000000001", "00000000000000010000000000000000",
        "00000000000000000000000000000000", "ffffffffffffffffffffffffffffffff"};
    if (R(4)) snprintf(out, 33, "%s", PICK(some)); else snprintf(out, 33, "%032x", R(12));
    if (!R(25)) out[R(32)] = PICK("gG/:@`%, x\xe9");
    if (!R(40)) out[R(32)] = 0;
}
static void a_name(char *out) {
    static const char *const some[] = {"a", "Mia", "%41", "%2C", "%3a", "%", "%4", "%%41", "%g1", "%1g", "%00", "%C3%A9", "\xc3\xa9", ":", " ", "%0a", "%s", "\xff", "0123456789", "0123456789012345678901234567890"};
    size_t n = 0; out[0] = 0;
    for (unsigned k = R(5) ? R(4) : R(40); k > 0 && n < 400; k--) n += (size_t)snprintf(out + n, 500 - n, "%s", PICK(some));
}
static char *copy(const char *s) { size_t n = strlen(s) + 1; char *c = malloc(n); memcpy(c, s, n); return c; }   // of its own size, for a run with AddressSanitizer

static void read_both(PnUsers *u, long run) {
    static char list[8192]; char id[40], name[512], start[80]; size_t n = 0; list[0] = 0;
    for (unsigned k = R(4) ? R(4) : R(14); k > 0; k--) {
        a_uid(id); a_name(name);
        n += (size_t)snprintf(list + n, sizeof list - n, "%s%s%s%s", id, R(30) ? ":" : PICK(((const char *const[]){"", ";", ",", "::"})), name, k > 1 || !R(8) ? "," : "");
    }
    if (!R(30)) for (unsigned k = 1 + R(20); k > 0 && n; k--) list[R((unsigned)n)] = (char)(1 + R(255));
    a_uid(start);
    if (!R(10)) snprintf(start + strlen(start), 40, "%s", PICK(((const char *const[]){"x", ":Mia", "0", ","})));
    if (!R(15)) start[R(33)] = 0;
    char *e = R(12) ? copy(list) : NULL, *d = R(5) ? copy(start) : NULL;
    g_env_users = e; g_env_user = d;
    memset(g_users, 0, sizeof g_users); g_nusers = g_def = 0; g_nlog = new_nlog = 0; g_log[0] = new_log[0] = 0;
    users_load();
    *u = pn_hz_users_read(e, d, new_say);
    SAME(u->count == g_nusers && u->start == g_def, "run %ld: %d users, %d starts; %d, %d", run, g_nusers, g_def, u->count, u->start);
    SAME(!strcmp(g_log, new_log), "run %ld: the log\n%s---\n%s", run, g_log, new_log);
    for (int k = 0; k < g_nusers; k++) {
        SAME(!memcmp(&u->user[k].uid, &g_users[k].uid, 16) && !strcmp(u->user[k].name, g_users[k].name), "run %ld: user %d \"%s\" \"%s\"", run, k, g_users[k].name, u->user[k].name);
        seen[NO_NAME] += e && !strncmp(g_users[k].name, "Player ", 7);
        seen[LONG_NAME] += strlen(g_users[k].name) == 32;
    }
    seen[NONE_SET] += !e;
    seen[BAD_ENTRY] += strstr(g_log, "left out") != NULL;
    seen[TWICE] += strstr(g_log, "twice") != NULL;
    seen[FULL] += g_nusers == USERS_MAX;
    seen[BAD_START] += strstr(g_log, "is none of") != NULL;
    seen[OTHER_START] += g_def > 0;
    free(e); free(d);
}

static Uid some_uid(void) {
    Uid u = {{0, 0}};
    if (R(3)) u = g_users[R((unsigned)g_nusers)].uid;
    else if (R(2)) u = (Uid){{rnd(), rnd()}};
    if (!R(12)) u.v[R(2)] ^= 1ull << R(64);
    if (!R(12)) u = k_uid;
    return u;
}

static void saves(const PnUsers *users_read, long run) {
    Uid u = some_uid(); const Uid *p = R(12) ? &u : NULL;
    char hex[33], h[33]; uid_hex(&u, hex); pn_hz_uid_hex((const PnUid *)&u, h);
    SAME(!strcmp(hex, h), "run %ld: hex %s %s", run, hex, h);
    SAME(user_index(p) == pn_hz_users_index(users_read, (const PnUid *)p), "run %ld: the index of %s", run, hex);
    static const char *const bases[] = {"", "/", "/data/save", "/caf\xc3\xa9/\xff save", "0123456789012345678901234567890123456789012345678901234567890123456789"};
    const char *base = PICK(bases); size_t cap = R(130);
    char *a = malloc(cap + 1), *b = malloc(cap + 1); memset(a, 0x55, cap + 1); memset(b, 0x55, cap + 1);
    int own = dm_account_save_dir(p, base, a, cap);
    SAME(own == pn_hz_user_save_dir((const PnUid *)p, base, b, cap), "run %ld: whose save", run);
    SAME(b[cap] == 0x55 && (!cap || !strcmp(a, b)), "run %ld: the save directory", run);
    seen[FIRST_USER] += own; seen[OTHER_SAVE] += !own; seen[CUT_SAVE] += cap && strlen(a) == cap - 1;
    free(a); free(b);
}

// h_acc_ShowSel as it is now
static Result new_select(const PnUsers *u, PnUid *out, const void *settings) {
    PnUserOffer offer = pn_hz_users_offer(u, settings);
    int pick = offer.pick;
    if (pick == PN_USER_NOBODY) { new_say("account: user selector: every user is on the game's list of users not to offer: cancelled"); return RES_ACC_CANCELLED; }
    if (pick == PN_USER_ASK) {
        const char *names[PN_USERS_MAX]; for (int k = 0; k < u->count; k++) names[k] = u->user[k].name;
        pick = pn_hz_users_picked(u, &offer, front_user_select(names, offer.offered, u->count, u->start));
        if (pick == PN_USER_NOBODY) { new_say("account: user selector cancelled"); return RES_ACC_CANCELLED; }
    }
    char line[200]; snprintf(line, sizeof line, "account: user selector: %s (%d of %d offered)", u->user[pick].name, offer.count, u->count); new_say(line);
    *out = u->user[pick].uid; return RES_OK;
}
static void selector(const PnUsers *u, long run) {
    uint8_t *settings = R(10) ? calloc(1, 0x88) : NULL;
    if (settings) {
        for (unsigned k = R(9); k > 0; k--) { Uid x = some_uid(); memcpy(settings + 16 * R(8), &x, 16); }
        if (!R(4)) for (int k = 0; k < g_nusers && k < 8; k++) if (k != (int)R(20)) memcpy(settings + 16 * k, &g_users[k].uid, 16);
        settings[0x80] = (uint8_t)(R(2) ? 0 : 1 + R(255));
    }
    answer = R(3) ? (int)R((unsigned)g_nusers + 1) : R(2) ? -2 : R(2) ? -1 : (int)R(40) - 20;
    Uid a = {{1, 1}}; PnUid b = {{1, 1}};
    g_nlog = new_nlog = 0; g_log[0] = new_log[0] = 0;
    asked = 0; Result ra = old_select(&a, settings);
    int n = asked, def = asked_def, offered[8]; char names[8][33]; memcpy(offered, asked_offered, sizeof offered); memcpy(names, asked_names, sizeof names);
    asked = 0; Result rb = new_select(u, &b, settings);
    SAME(ra == rb && !memcmp(&a, &b, 16) && !strcmp(g_log, new_log), "run %ld: the selector, %d %d\n%s---\n%s", run, ra, rb, g_log, new_log);
    SAME(n == asked && (!n || def == asked_def), "run %ld: the picker, %d %d", run, n, asked);
    for (int k = 0; k < n && k < asked; k++) SAME(offered[k] == asked_offered[k] && !strcmp(names[k], asked_names[k]), "run %ld: the picker's user %d", run, k);
    seen[NOBODY] += strstr(g_log, "every user") != NULL;
    seen[NOT_ASKED] += !n && ra == RES_OK && g_nusers > 1;
    seen[ASKED] += n && answer >= 0 && ra == RES_OK;
    seen[CLOSED] += n && ra != RES_OK;
    seen[NO_PICKER] += n && answer == -2;
    free(settings);
}

static long whys[8];
static void picture(long run) {
    static const char *const said[8] = {"not a readable JPEG", "a JPEG with no frame header", "a progressive JPEG", "a JPEG that is not baseline", "a JPEG of more than 8 bits", "a JPEG that is not 256 x 256",
        "a JPEG with neither one nor three components", NULL};
    static const uint8_t markers[] = {0xc4, 0xdb, 0xe0, 0xfe, 0xc8, 0xcc, 0xff, 0xd8, 0x01, 0xd0, 0xd7, 0x00, 0xdd, 0xbf};
    uint8_t b[600]; size_t n = 0;
    b[n++] = 0xff; b[n++] = 0xd8;
    for (unsigned k = R(5); k > 0; k--) {
        uint8_t m = R(40) ? PICK(markers) : (uint8_t)rnd(); unsigned len = R(20) ? 2 + R(30) : R(3);
        b[n++] = 0xff; b[n++] = m;
        if (m == 0xff) { n--; continue; }
        if (m == 0xd8 || m == 0x01 || (m >= 0xd0 && m <= 0xd7)) continue;
        b[n++] = 0; b[n++] = (uint8_t)len;
        for (unsigned i = 2; i < len; i++) b[n++] = (uint8_t)rnd();
    }
    if (R(12)) {
        const uint8_t sof[] = {0xff, R(3) ? 0xc0 : (uint8_t)(0xc0 + R(27)), 0, R(12) ? 17 : (uint8_t)R(12), R(9) ? 8 : 12, R(9) ? 1 : (uint8_t)R(3), R(12) ? 0 : 1, R(9) ? 1 : (uint8_t)R(3), R(12) ? 0 : 1, R(5) ? R(3) ? 3 : 1 : (uint8_t)R(6)};
        memcpy(b + n, sof, sizeof sof); n += sizeof sof;
        for (unsigned i = R(12) ? 9 : R(9); i > 0; i--) b[n++] = (uint8_t)rnd();
    }
    if (!R(10)) for (unsigned k = 1 + R(3); k > 0; k--) b[R((unsigned)n)] = (uint8_t)rnd();
    if (!R(10)) n = R((unsigned)n + 1);
    uint8_t *own = malloc(n ? n : 1); memcpy(own, b, n);
    const char *x = user_image_why(own, n), *y = pn_hz_user_image_why(own, n);
    SAME(x && y ? !strcmp(x, y) : x == y, "run %ld: the picture, %s, %s", run, x ? x : "good", y ? y : "good");
    for (int k = 0; k < 8; k++) whys[k] += said[k] ? x && !strcmp(x, said[k]) : !x;
    seen[PICTURE] += !x;
    free(own);
}

int main(void) {
    for (long run = 0; run < 200000; run++) {
        PnUsers u; read_both(&u, run);
        for (int k = 0; k < 3; k++) { saves(&u, run); selector(&u, run); picture(run); }
    }
    for (int k = 0; k < SEEN; k++) if (!seen[k]) { printf("never reached: %s\n", seen_name[k]); failed++; }
    for (int k = 0; k < 8; k++) if (!whys[k]) { printf("never reached: picture %d\n", k); failed++; }
    printf("Users: %ld differences;", failed);
    for (int k = 0; k < SEEN; k++) printf(" %s %ld,", seen_name[k], seen[k]);
    puts("");
    return failed != 0;
}
