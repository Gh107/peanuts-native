// SPDX-License-Identifier: GPL-3.0-only
// The hooks of nn::account with two users of whom the second plays (engine/host/hle_account.c, with rt-horizon's account): the save directory, the open user, the names and the user
// selector are that user's. engine/host/tests/t_account.c has the one user without DM_USERS. Built and run by tests/test_account_old_c.py.
#include "engine/host/hle.h"
#undef HLE_FORCE
#undef HLE_FORCE_BIG
#define HLE_FORCE(mangled, why, ret, cname, ...) static ret cname(__VA_ARGS__) __attribute__((used)); static ret cname(__VA_ARGS__)   // (without the table and the stubs, which are arm64 code)
#define HLE_FORCE_BIG HLE_FORCE
#include "engine/host/hle_account.c"

static int fails;
#define CHECK(c, what) do { if (!(c)) { fails++; printf("wrong (line %d): %s\n", __LINE__, what); } } while (0)

void hle_signal_system_event(void *g) { (void)g; }
void dm_applet_enter(const char *name) { (void)name; }
void dm_applet_leave(void) {}

static int same(const void *a, const Uid *b) { return !memcmp(a, b, sizeof *b); }

int main(void) {
    const Uid anna = {{0x78626c0000000001ull, 0x53574e4154495645ull}};   // the first user's fixed Uid
    const Uid ben = {{0xa, 0xb}};
    setenv("DM_USERS", "78626c000000000153574e4154495645:Anna,000000000000000a000000000000000b:Ben%2C Jr", 1);
    setenv("DM_USER", "000000000000000a000000000000000b", 1);

    char text[64];
    CHECK(!dm_account_start_save_dir("/save", text, sizeof text), "another user's save directory is not the application's own");
    CHECK(!strcmp(text, "/save_user_000000000000000a000000000000000b"), "the save directory of the user who plays");
    CHECK(dm_account_save_dir(&anna, "/save", text, sizeof text), "the first user's save directory is the application's own");
    CHECK(!strcmp(text, "/save"), "and stays where it was");

    UserHandle h;
    Uid out[3];
    int n = 0;
    CHECK(dm_account_users() == 2, "two users");
    CHECK(h_acc_ListAll(&n, out, 3) == RES_OK && n == 2 && same(&out[0], &anna) && same(&out[1], &ben), "both, in order");
    CHECK(h_acc_ListOpen(&n, out, 3) == RES_OK && n == 1 && same(&out[0], &ben), "the open user");
    CHECK(h_acc_TryOpenPre(&h) && same(&h, &ben), "the preselected user");
    CHECK(h_acc_LastOpened(out) == RES_OK && same(&out[0], &ben), "the last opened user");
    CHECK(dm_account_start_uid(out) && same(&out[0], &ben), "the Uid for the play history");
    CHECK(h_acc_GetNick(text, &ben) == RES_OK && !strcmp(text, "Ben, Jr"), "the name with its comma");
    CHECK(h_acc_GetNick(text, &anna) == RES_OK && !strcmp(text, "Anna"), "the other name");

    // the selector without a picker: the user who plays, else the one the game offers, else cancelled
    struct { Uid not_offered[8]; uint8_t rest[32]; } settings;
    memset(&settings, 0, sizeof settings);
    CHECK(h_acc_ShowSel(out, &settings) == RES_OK && same(&out[0], &ben), "everybody offered");
    settings.not_offered[0] = ben;
    CHECK(h_acc_ShowSel(out, &settings) == RES_OK && same(&out[0], &anna), "only the first user offered");
    settings.not_offered[1] = anna;
    CHECK(h_acc_ShowSel(out, &settings) == RES_ACC_CANCELLED, "nobody offered");

    if (!fails) puts("t_account_users: OK");
    return fails != 0;
}
