// Online friends service (PN_ONLINE=1): thin trampolines delegating session, play history, friends, and presence state to crates/rt-multiplayer.
// When Peanuts Co-op (DM_COOP) shares the start, GetPlayHistoryRegistrationKey still forwards to upstream's hle_friends.c implementation.
#include "pn_net.h"
#include "../../host/hle_coop.h"
#include "../../include/pn_multiplayer.h"
#include <stdatomic.h>
#include <stdio.h>

#define WHY "online (engine/peanuts/net): friends, backed by rt-multiplayer"
#define SEEN(what) do { static _Atomic int n; if (atomic_fetch_add(&n, 1) < 3) LOG("online: friends %s", what); } while (0)
#define MET_LOG(what) do { static _Atomic int k; if (atomic_fetch_add(&k, 1) < 6) LOG("online: friends AddPlayHistory: %s", what); } while (0)
#define KEY "_ZN2nn7friends29GetPlayHistoryRegistrationKeyEPNS0_26PlayHistoryRegistrationKeyERKNS_7account3UidEb"

enum { NAME_B = 64 };
typedef struct { char name[NAME_B]; char lang[8]; } screen_name_t;

static void met(const void *other, const void *mine) {
    (void)mine;
    int now = 0;
    int rc = pn_mp_online_add_play_history(other ? ((const screen_name_t *)other)->name : NULL, NAME_B, &now);
    if (rc == 0) {
        MET_LOG("no name left after cleaning");
        return; }
    char what[64];
    snprintf(what, sizeof what, "%s, %d in the list", rc == 2 ? "a name already listed" : "a name kept", now);
    MET_LOG(what);
}

int pn_online_session(void) { return pn_mp_online_session(); }
size_t pn_online_players(char *out, size_t cap) { return pn_mp_online_players(out, cap); }

PN_FORCE_BIG("_ZN2nn7friends28DeclareOpenOnlinePlaySessionERKNS_7account3UidE", WHY, Result, pn_fr_Open, const void *u) {
    SEEN("DeclareOpenOnlinePlaySession");
    pn_mp_online_session_set(true);
    return RES_OK; }
PN_FORCE_BIG("_ZN2nn7friends29DeclareCloseOnlinePlaySessionERKNS_7account3UidE", WHY, Result, pn_fr_Close, const void *u) {
    SEEN("DeclareCloseOnlinePlaySession");
    pn_mp_online_session_set(false);
    return RES_OK; }
PN_FORCE_BIG(KEY, WHY, Result, pn_fr_Key, void *key, const void *u, unsigned local) {
    Result (*up)(void *, const void *, int) = dm_coop_node() ? (Result (*)(void *, const void *, int))pn_upstream(KEY) : NULL;
    if (up) {
        SEEN("GetPlayHistoryRegistrationKey (local wireless's)");
        return up(key, u, (int)local); }
    SEEN("GetPlayHistoryRegistrationKey");
    return RES_OK; }
PN_FORCE_BIG("_ZN2nn7friends14AddPlayHistoryERKNS_7account3UidERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameESA_", WHY, Result, pn_fr_AddU, const void *u, const void *k, const void *a, const void *b) {
    SEEN("AddPlayHistory");
    met(a, b);
    return RES_OK; }
PN_FORCE_BIG("_ZN2nn7friends14AddPlayHistoryERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameES6_", WHY, Result, pn_fr_Add, const void *k, const void *a, const void *b) {
    SEEN("AddPlayHistory");
    met(a, b);
    return RES_OK; }
PN_FORCE_BIG("_ZN2nn7friends13GetFriendListEPiPNS0_6FriendERKNS_7account3UidEiiRKNS0_12FriendFilterE", WHY, Result, pn_fr_ListU, int *n, void *f, const void *u, int off, int cap, const void *flt) {
    SEEN("GetFriendList");
    return (Result)pn_mp_online_friends_get_list(n, (uint8_t *)f, (const uint8_t *)u, off, cap, (const uint8_t *)flt); }
PN_FORCE_BIG("_ZN2nn7friends13GetFriendListEPiPNS0_6FriendEiiRKNS0_12FriendFilterE", WHY, Result, pn_fr_List, int *n, void *f, int off, int cap, const void *flt) {
    SEEN("GetFriendList");
    return (Result)pn_mp_online_friends_get_list(n, (uint8_t *)f, NULL, off, cap, (const uint8_t *)flt); }
PN_FORCE_BIG("_ZN2nn7friends13GetFriendListEPiPNS_7account23NetworkServiceAccountIdERKNS2_3UidEiiRKNS0_12FriendFilterE", WHY, Result, pn_fr_ListIdsU, int *n, void *ids, const void *u, int off, int cap, const void *flt) {
    SEEN("GetFriendList (ids)");
    return (Result)pn_mp_online_friends_get_ids(n, (uint64_t *)ids, off, cap, (const uint8_t *)flt); }
PN_FORCE_BIG("_ZN2nn7friends13GetFriendListEPiPNS_7account23NetworkServiceAccountIdEiiRKNS0_12FriendFilterE", WHY, Result, pn_fr_ListIds, int *n, void *ids, int off, int cap, const void *flt) {
    SEEN("GetFriendList (ids)");
    return (Result)pn_mp_online_friends_get_ids(n, (uint64_t *)ids, off, cap, (const uint8_t *)flt); }
PN_FORCE_BIG("_ZN2nn7friends16UpdateFriendInfoEPNS0_6FriendERKNS_7account3UidEPKNS3_23NetworkServiceAccountIdEi", WHY, Result, pn_fr_UpdateInfo, void *f, const void *u, const void *ids, int cnt) {
    SEEN("UpdateFriendInfo");
    return (Result)pn_mp_online_friends_update_info((uint8_t *)f, (const uint8_t *)u, (const uint64_t *)ids, cnt); }
PN_FORCE_BIG("_ZN2nn7friends12UserPresence10InitializeERKNS_7account3UidE", WHY, Result, pn_fr_PresInit, void *self, const void *u) {
    SEEN("UserPresence::Initialize");
    pn_mp_online_presence_init((uint8_t *)self, (const uint8_t *)u);
    return RES_OK; }
PN_FORCE_BIG("_ZN2nn7friends12UserPresence14SetDescriptionEPKc", WHY, Result, pn_fr_PresDesc, void *self, const char *d) {
    SEEN("UserPresence::SetDescription");
    pn_mp_online_presence_set_desc(d);
    return RES_OK; }
PN_FORCE_BIG("_ZN2nn7friends12UserPresence6CommitEv", WHY, Result, pn_fr_PresCommit, void *self) {
    SEEN("UserPresence::Commit");
    (void)pn_mp_online_presence_commit((const uint8_t *)self);
    return RES_OK; }
