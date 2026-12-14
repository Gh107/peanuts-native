// The offline Epic Online Services stand-in (eos_standin.h, eos_exports.h), driven without the host: what each EOS_* call gives on a console with no network, every async family's
// completion (once, on the next Tick, with the offline result), the handles, Release, and a game's start that waits on its login completion.
#include "../eos_standin.h"
#include <assert.h>
#include <stdio.h>

static eos_state st;

// One call as the stub hands it over: x0-x7; the completions a Tick takes are called here, as hle_eos.c calls them outside its lock
static uint64_t call8(const char *name, uint64_t x0, uint64_t x1, uint64_t x2, uint64_t x3) {
    uint64_t args[8] = {x0, x1, x2, x3};
    eos_answer a = eos_standin_answer(name, args, &st);
    if (a.nrun) eos_standin_deliver(a.run, a.nrun);
    return a.value;
}
static uint64_t call(const char *name, uint64_t x0) { return call8(name, x0, 0, 0, 0); }
#define P(x) ((uint64_t)(uintptr_t)(x))

// Completion delegates: each records the info it got, by the ClientData's place (+8 for every family but Mods and DeleteSnapshot, +16 for those)
typedef struct { int calls; int32_t res; uint64_t at8; } seen;
static void cb8(const void *info) { const uint8_t *i = info; seen *s; memcpy(&s, i + 8, 8); s->calls++; memcpy(&s->res, i, 4); s->at8 = 0; }
static void cb16(const void *info) { const uint8_t *i = info; seen *s; memcpy(&s, i + 16, 8); s->calls++; memcpy(&s->res, i, 4); memcpy(&s->at8, i + 8, 8); }

// A game's start as Hades makes it: Initialize, Platform_Create, the Auth interface, Auth_Login, then Tick every frame until the login's completion has come, then Connect
typedef struct { int done, frames; int32_t res; } login_wait;
static void on_login(const void *info) { login_wait *w; memcpy(&w, (const uint8_t *)info + 8, 8); memcpy(&w->res, info, 4); w->done = 1; }

static int reentered;
static void cb_reenter(const void *info) {   // a completion that starts another call: its own completion waits for the next Tick
    (void)info; reentered++;
    static seen inner; uint64_t opt = 1;
    call8("EOS_Connect_Login", P(&st.ifs[0][0]), P(&opt), P(&inner), P(cb8));
}

int main(void) {
    assert(eos_is_name("EOS_Platform_Create") && !eos_is_name("nnMain") && !eos_is_name("EOSX") && !eos_is_name(NULL));
    // The table: 684 exports in strcmp order, each found by name
    assert(EOS_NEXPORTS == 684);
    unsigned fam[EK_SPECIAL + 1] = {0};
    for (unsigned i = 0; i < EOS_NEXPORTS; i++) {
        if (i) assert(strcmp(eos_exports[i - 1].name, eos_exports[i].name) < 0);
        assert(eos_export_find(eos_exports[i].name) == &eos_exports[i] && eos_exports[i].kind <= EK_SPECIAL);
        fam[eos_exports[i].kind]++;
    }
    assert(fam[EK_ASYNC] == 123 && fam[EK_NOTIFY] == 63 && fam[EK_GETIF] == 27 && fam[EK_RESULT] == 219 && fam[EK_CREATE] == 5 && fam[EK_ZERO] == 134 && fam[EK_RELEASE] == 48
           && fam[EK_STUB] == 53 && fam[EK_SPECIAL] == 12);
    assert(!eos_export_find("EOS_NotAnExport") && !eos_export_find("EOS_"));

    // No platform before EOS_Initialize; Initialize succeeds once, then reports EOS_AlreadyConfigured, as the SDK does; no platform without options
    uint64_t opts[16] = {1};
    assert(call("EOS_Platform_Create", P(opts)) == 0);
    assert(call("EOS_Initialize", P(opts)) == EOS_R_Success && st.initialized);
    assert(call("EOS_Initialize", P(opts)) == EOS_R_AlreadyConfigured);
    assert(call("EOS_Platform_Create", 0) == 0);
    uint64_t plat = call("EOS_Platform_Create", P(opts));
    assert(plat == P(st.platform[0]));

    // Every interface getter: a handle of its own, the same on every call; null for a handle that is not a platform
    uint64_t ifh[EOS_NEXPORTS] = {0}; unsigned nif = 0;
    for (unsigned i = 0; i < EOS_NEXPORTS; i++) {
        if (eos_exports[i].kind != EK_GETIF) continue;
        uint64_t h = call(eos_exports[i].name, plat);
        assert(h && h == call(eos_exports[i].name, plat) && !call(eos_exports[i].name, 0) && !call(eos_exports[i].name, P(opts)));
        for (unsigned j = 0; j < nif; j++) assert(ifh[j] != h);
        ifh[nif++] = h;
    }
    assert(nif == 27);
    uint64_t auth = call("EOS_Platform_GetAuthInterface", plat), connect = call("EOS_Platform_GetConnectInterface", plat), pds = call("EOS_Platform_GetPlayerDataStorageInterface", plat);
    assert(call("EOS_Platform_GetSomeFutureInterface", plat) != 0);   // a name the table lacks: by its pattern

    assert(call("EOS_Platform_GetNetworkStatus", plat) == EOS_NS_Offline && EOS_NS_Offline == 1);
    assert(call("EOS_Platform_SetNetworkStatus", plat) == EOS_R_Success);
    assert(call("EOS_Platform_GetApplicationStatus", plat) == EOS_AS_Foreground);
    char cc[8] = "xx"; int32_t ccn = 5;
    assert(call8("EOS_Platform_GetActiveCountryCode", plat, 0, P(cc), P(&ccn)) == EOS_R_NotFound);
    assert(call("EOS_Platform_GetOverrideLocaleCode", plat) == EOS_R_NotFound);
    assert(call("EOS_Platform_CheckForLauncherAndRestart", plat) == EOS_R_NoChange);   // never EOS_Success, which tells the game to exit for a restart
    assert(call("EOS_Logging_SetLogLevel", 0) == EOS_R_Success && call("EOS_Logging_SetCallback", 0) == EOS_R_Success);
    assert(!strcmp((const char *)(uintptr_t)call("EOS_ENetworkStatus_ToString", 1), "EOS_NS_Offline") && !call("EOS_ENetworkStatus_ToString", 9));
    assert(!strcmp((const char *)(uintptr_t)call("EOS_EApplicationStatus_ToString", 3), "EOS_AS_Foreground"));
    assert(!strcmp((const char *)(uintptr_t)call("EOS_GetVersion", 0), "1.17.0"));

    // Result helpers
    assert(!strcmp((const char *)(uintptr_t)call("EOS_EResult_ToString", EOS_R_InvalidParameters), "EOS_InvalidParameters"));
    assert(!strcmp((const char *)(uintptr_t)call("EOS_EResult_ToString", EOS_R_NoConnection), "EOS_NoConnection"));
    assert(call("EOS_EResult_IsOperationComplete", EOS_R_NoConnection) == 1 && call("EOS_EResult_IsOperationComplete", EOS_R_OperationWillRetry) == 0);

    // Not logged in: counts 0, null IDs, EOS_LS_NotLoggedIn (0), no account
    assert(call("EOS_Auth_GetLoggedInAccountsCount", auth) == 0 && call("EOS_Auth_GetLoggedInAccountByIndex", auth) == 0 && call("EOS_Auth_GetLoginStatus", auth) == 0);
    assert(call("EOS_Connect_GetLoggedInUsersCount", connect) == 0 && call("EOS_Connect_GetLoginStatus", connect) == 0);
    assert(call("EOS_ProductUserId_IsValid", 0) == 0 && call("EOS_EpicAccountId_FromString", 0) == 0);
    assert(call("EOS_EpicAccountId_ToString", 0) == EOS_R_InvalidParameters);
    // A Copy* fails EOS_NotFound and clears its output; a 4-byte output clears 4 bytes
    uint64_t tok = 0x1234; assert(call8("EOS_Auth_CopyUserAuthToken", auth, P(opts), 0, P(&tok)) == EOS_R_NotFound && tok == 0);
    uint64_t md = 0x55; assert(call8("EOS_PlayerDataStorage_CopyFileMetadataAtIndex", pds, P(opts), P(&md), 0) == EOS_R_NotFound && md == 0);
    uint32_t cnt2[2] = {7, 0xabcd}; assert(call8("EOS_PlayerDataStorage_GetFileMetadataCount", pds, P(opts), P(cnt2), 0) == EOS_R_NotFound && cnt2[0] == 0 && cnt2[1] == 0xabcd);
    assert(call8("EOS_Auth_CopyUserAuthToken", auth, P(opts), 0, 0) == EOS_R_NotFound);   // no output: nothing written
    assert(call("EOS_P2P_SendPacket", 0) == EOS_R_NoConnection);
    assert(call("EOS_SomeIface_CopyThing", 0) == EOS_R_NotFound);   // a name the table lacks: by its pattern
    assert(call("EOS_Audio_StartInputStream", 0) == 0);              // an export with no public declaration: 0, as the stub

    // AddNotify*: a notification ID of its own (none without a handle or a function); RemoveNotify* does nothing
    uint64_t n1 = call8("EOS_UI_AddNotifyDisplaySettingsUpdated", call("EOS_Platform_GetUIInterface", plat), P(opts), 0, P(cb8));
    uint64_t n2 = call8("EOS_Connect_AddNotifyAuthExpiration", connect, P(opts), 0, P(cb8));
    assert(n1 && n2 && n1 != n2 && !call8("EOS_Connect_AddNotifyAuthExpiration", 0, P(opts), 0, P(cb8)) && !call8("EOS_Connect_AddNotifyAuthExpiration", connect, P(opts), 0, 0));
    assert(call8("EOS_Connect_RemoveNotifyAuthExpiration", connect, n2, 0, 0) == 0);
    unsigned nnotify = 0;
    for (unsigned i = 0; i < EOS_NEXPORTS; i++) if (eos_exports[i].kind == EK_NOTIFY) { assert(call8(eos_exports[i].name, connect, P(opts), 0, P(cb8)) > n2); nnotify++; }
    assert(nnotify == 63 && st.nq == 0);   // nothing notifies offline

    // Every async export: nothing is called before Tick, then each delegate once, with the offline result and its ClientData in its family's place
    static seen s[EOS_NEXPORTS];
    unsigned nasync = 0;
    for (unsigned i = 0; i < EOS_NEXPORTS; i++) {
        const eos_export *e = &eos_exports[i];
        if (e->kind != EK_ASYNC) continue;
        uint64_t r = call8(e->name, connect, P(opts), P(&s[i]), e->flags & EF_CD16 ? P(cb16) : P(cb8));
        if (e->flags & EF_RETOBJ) assert(r != 0);                 // a file transfer request
        else if (e->flags & EF_RETOK) assert(r == EOS_R_Success);  // DeleteCache
        else assert(r == 0);
        nasync++;
    }
    assert(nasync == 123 && st.nq == 123);
    for (unsigned i = 0; i < EOS_NEXPORTS; i++) assert(s[i].calls == 0);   // no completion before Tick
    call("EOS_Platform_Tick", 0); call("EOS_Platform_Tick", P(opts));      // not a platform: nothing
    for (unsigned i = 0; i < EOS_NEXPORTS; i++) assert(s[i].calls == 0);
    call("EOS_Platform_Tick", plat);
    for (unsigned i = 0; i < EOS_NEXPORTS; i++) {
        const eos_export *e = &eos_exports[i];
        if (e->kind != EK_ASYNC) continue;
        assert(s[i].calls == 1);
        assert(s[i].res == (eos_ends(e->name, "_DeleteCache") ? EOS_R_Success : EOS_R_NoConnection));
        assert(s[i].at8 == 0);   // Mods / DeleteSnapshot: LocalUserId at +8, null offline
    }
    call("EOS_Platform_Tick", plat);   // exactly once: a second Tick calls nothing again
    for (unsigned i = 0; i < EOS_NEXPORTS; i++) assert(s[i].calls == (eos_exports[i].kind == EK_ASYNC));
    assert(st.queued == 123 && st.delivered == 123 && st.nq == 0);

    // A null handle or null options: EOS_InvalidParameters through the delegate, as the SDK; no delegate: nothing queued
    seen bad = {0}, bad2 = {0};
    call8("EOS_Auth_Login", 0, P(opts), P(&bad), P(cb8)); call8("EOS_Auth_Login", auth, 0, P(&bad2), P(cb8));
    call8("EOS_Auth_Login", auth, P(opts), 0, 0);
    assert(st.nq == 2 && bad.calls == 0);
    call("EOS_Platform_Tick", plat);
    assert(bad.calls == 1 && bad.res == EOS_R_InvalidParameters && bad2.calls == 1 && bad2.res == EOS_R_InvalidParameters);

    // A completion that makes another call: that one waits for the next Tick
    call8("EOS_Auth_Logout", auth, P(opts), 0, P(cb_reenter));
    call("EOS_Platform_Tick", plat);
    assert(reentered == 1 && st.nq == 1);
    call("EOS_Platform_Tick", plat);
    assert(st.nq == 0);

    // Local objects: Create* gives a handle that Release frees; Release of a freed, foreign or null handle does nothing
    uint64_t search = 0, mod = 0;
    assert(call8("EOS_Sessions_CreateSessionSearch", call("EOS_Platform_GetSessionsInterface", plat), P(opts), P(&search), 0) == EOS_R_Success && search);
    assert(call8("EOS_Sessions_CreateSessionModification", call("EOS_Platform_GetSessionsInterface", plat), P(opts), P(&mod), 0) == EOS_R_Success && mod && mod != search);
    assert(call8("EOS_Sessions_CreateSessionSearch", plat, P(opts), 0, 0) == EOS_R_InvalidParameters);
    assert(call8("EOS_SessionSearch_SetMaxResults", search, P(opts), 0, 0) == EOS_R_Success);
    seen found = {0}; call8("EOS_SessionSearch_Find", search, P(opts), P(&found), P(cb8));
    assert(call("EOS_SessionSearch_GetSearchResultCount", search) == 0);
    call("EOS_Platform_Tick", plat); assert(found.calls == 1 && found.res == EOS_R_NoConnection);
    unsigned used = 0; for (int i = 0; i < EOS_MAX_OBJ; i++) used += st.used[i];
    call("EOS_SessionSearch_Release", search); call("EOS_SessionSearch_Release", search); call("EOS_SessionModification_Release", mod);
    call("EOS_SessionSearch_Release", 0); call("EOS_Auth_Token_Release", P(opts)); call("EOS_SessionSearch_Release", P(st.obj[0]) + 1);
    unsigned left = 0; for (int i = 0; i < EOS_MAX_OBJ; i++) left += st.used[i];
    assert(left == used - 2);
    // The file transfers ReadFile / WriteFile gave are objects too: their Release frees them
    for (int i = 0; i < EOS_MAX_OBJ; i++) if (st.used[i]) call("EOS_PlayerDataStorageFileTransferRequest_Release", P(st.obj[i]));
    for (int i = 0; i < EOS_MAX_OBJ; i++) assert(!st.used[i]);
    assert(call("EOS_PlayerDataStorageFileTransferRequest_GetFileRequestState", 0) == EOS_R_NoConnection);
    // Pool exhausted: EOS_LimitExceeded, never an object twice
    for (int i = 0; i < EOS_MAX_OBJ; i++) { uint64_t h = 0; assert(call8("EOS_Lobby_CreateLobbySearch", plat, P(opts), P(&h), 0) == EOS_R_Success && h); }
    { uint64_t h = 7; assert(st.exhausted == 0 && call8("EOS_Lobby_CreateLobbySearch", plat, P(opts), P(&h), 0) == EOS_R_LimitExceeded && h == 0 && st.exhausted == 1); }   // counted: hle_eos.c logs the first
    for (int i = 0; i < EOS_MAX_OBJ; i++) call("EOS_LobbySearch_Release", P(st.obj[i]));

    // A game's start that waits on its login completion: it completes on the first Tick, offline, and the game goes on to its offline path
    login_wait w = {0};
    uint64_t lopt[4] = {1};
    call8("EOS_Auth_Login", auth, P(lopt), P(&w), P(on_login));
    while (!w.done && w.frames < 600) { call("EOS_Platform_Tick", plat); w.frames++; }
    assert(w.done && w.frames == 1 && w.res == EOS_R_NoConnection);
    assert(call("EOS_Auth_GetLoggedInAccountsCount", auth) == 0);

    // Two platforms: a Tick calls its own platform's completions (an interface's, or a local object's made through one) and those of no platform (a null handle's), never the
    // other platform's
    uint64_t plat2 = call("EOS_Platform_Create", P(opts)); assert(plat2 && plat2 != plat);
    uint64_t connect2 = call("EOS_Platform_GetConnectInterface", plat2), srch2 = 0;
    assert(call8("EOS_Sessions_CreateSessionSearch", call("EOS_Platform_GetSessionsInterface", plat2), P(opts), P(&srch2), 0) == EOS_R_Success && srch2);
    seen a1 = {0}, a2 = {0}, anull = {0}, aobj2 = {0};
    call8("EOS_Connect_Login", connect, P(opts), P(&a1), P(cb8));
    call8("EOS_Connect_Login", connect2, P(opts), P(&a2), P(cb8));
    call8("EOS_Connect_Login", 0, P(opts), P(&anull), P(cb8));
    call8("EOS_SessionSearch_Find", srch2, P(opts), P(&aobj2), P(cb8));
    assert(st.nq == 4);
    call("EOS_Platform_Tick", plat);
    assert(a1.calls == 1 && anull.calls == 1 && anull.res == EOS_R_InvalidParameters && a2.calls == 0 && aobj2.calls == 0 && st.nq == 2);
    call("EOS_Platform_Tick", plat);
    assert(a2.calls == 0 && aobj2.calls == 0 && st.nq == 2);   // another Tick of the first platform: still not the second's
    call("EOS_Platform_Tick", plat2);
    assert(a1.calls == 1 && a2.calls == 1 && a2.res == EOS_R_NoConnection && aobj2.calls == 1 && st.nq == 0);
    // Platform_Release drops that platform's completions only; a call on an interface of the released platform queues nothing
    seen b1 = {0}, b2 = {0};
    call8("EOS_Connect_Login", connect, P(opts), P(&b1), P(cb8));
    call8("EOS_Connect_Login", connect2, P(opts), P(&b2), P(cb8));
    unsigned d0 = st.dropped;
    call("EOS_Platform_Release", plat2);
    assert(st.nq == 1 && st.dropped == d0 + 1);
    call8("EOS_Connect_Login", connect2, P(opts), P(&b2), P(cb8));
    assert(st.nq == 1 && st.dropped == d0 + 2);
    call("EOS_Platform_Tick", plat); call("EOS_Platform_Tick", plat2);
    assert(b1.calls == 1 && b2.calls == 0 && st.nq == 0);
    call("EOS_SessionSearch_Release", srch2);

    // Release: the platform goes, its interfaces with it, queued completions are dropped (none called), and a second Release is safe
    seen dropped = {0};
    call8("EOS_Connect_Login", connect, P(opts), P(&dropped), P(cb8));
    unsigned d1 = st.dropped;
    call("EOS_Platform_Release", plat); call("EOS_Platform_Release", plat); call("EOS_Platform_Release", 0);
    assert(st.nq == 0 && st.dropped == d1 + 1 && !call("EOS_Platform_GetAuthInterface", plat));
    call("EOS_Platform_Tick", plat); assert(dropped.calls == 0);
    // A new platform after the release; four at once, a fifth is null
    uint64_t p2[EOS_MAX_PLATFORM];
    for (int i = 0; i < EOS_MAX_PLATFORM; i++) { p2[i] = call("EOS_Platform_Create", P(opts)); assert(p2[i]); }
    assert(call("EOS_Platform_Create", P(opts)) == 0);
    assert(call("EOS_Platform_GetAuthInterface", p2[0]) != call("EOS_Platform_GetAuthInterface", p2[1]));
    // EOS_Shutdown drops every queued completion, a platform's and those of no platform: nothing is called after it
    seen late = {0}, late0 = {0};
    call8("EOS_Connect_Login", call("EOS_Platform_GetConnectInterface", p2[1]), P(opts), P(&late), P(cb8));
    call8("EOS_Connect_Login", 0, P(opts), P(&late0), P(cb8));
    unsigned d2 = st.dropped;
    assert(st.nq == 2 && call("EOS_Shutdown", 0) == EOS_R_Success && st.nq == 0 && st.dropped == d2 + 2);
    for (int i = 0; i < EOS_MAX_PLATFORM; i++) call("EOS_Platform_Tick", p2[i]);
    assert(!late.calls && !late0.calls);
    for (int i = 0; i < EOS_MAX_PLATFORM; i++) call("EOS_Platform_Release", p2[i]);
    assert(call("EOS_Shutdown", 0) == EOS_R_NotConfigured && call("EOS_Platform_Create", P(opts)) == 0);
    free(st.q);
    printf("EOS stand-in: %u exports (%u async, %u notify, %u interfaces), offline answers and completions OK\n", (unsigned)EOS_NEXPORTS, fam[EK_ASYNC], fam[EK_NOTIFY], fam[EK_GETIF]);
    return 0;
}
