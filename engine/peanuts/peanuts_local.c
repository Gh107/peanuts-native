// Peanuts Local: the room's state up to the app and the host's kick (peanuts_local.h). Read from the co-op node of hle_coop.c; nothing here runs without one.
#include "peanuts_local.h"
#include "hle_coop.h"
#include "../include/pn_multiplayer.h"   // room formatting, UTF-8 name cleaning, kick validation and host-list parsing (crates/rt-multiplayer/src/local/room.rs)
#include <stdint.h>
#include <string.h>

#if NX_COOP_VENDOR
#include "coop_int.h"   // the node's state and NetworkInfo, read without the public call's side effect (snap)

_Static_assert(LDN_NETINFO == PN_LOCAL_NETINFO_LEN && LDN_NODES == PN_LOCAL_NODES, "LDN layout matches rt-multiplayer");
_Static_assert(COOP_ROLE_JOIN == 2 && COOP_LS_AP == 2 && COOP_LS_AP_CREATED == 3 && COOP_LS_STATION == 4 && COOP_LS_STATION_CONNECTED == 5 && COOP_DR_NONE == 0,
               "coop state enum values match rt-multiplayer");
_Static_assert(COOP_LDN_INVALID_STATE == PN_LOCAL_LDN_INVALID_STATE && COOP_LDN_DEVICE_DISABLED == PN_LOCAL_LDN_DEVICE_DISABLED
               && COOP_LDN_INVALID_ARGUMENT == PN_LOCAL_LDN_INVALID_ARGUMENT, "COOP_LDN_* error codes match rt-multiplayer");

// What the room is now, read in one go under the node's lock: its LDN state, disconnect reason, own node and NetworkInfo (when there is a network). Not through
// coop_ldn_network_info: that call also marks the NetworkInfo as read by the game, and on the host the mark releases a joining station's ACCEPT, which the module
// holds until the host's game has read a NetworkInfo listing the station (coop_mpnet.c:403, the JOIN case: "KTGL knows senders only from its member table", and the
// station sends its first datagram as soon as Connect returns). An app that polls the room would let that ACCEPT go before the game knows the new node, and the
// module would log "the game read the NetworkInfo" for a read the game never made
static void snap(coop_node *n, PnLocalRoomSnap *s) {
    cnode_lock(n);
    s->ls = n->ls; s->reason = n->reason; s->self_node = n->self; s->browse = n->browse;
    s->have = (n->ls == COOP_LS_AP_CREATED || n->ls == COOP_LS_STATION_CONNECTED) && n->have_info;
    if (s->have) memcpy(s->info, n->info, LDN_NETINFO);
    cnode_unlock(n);
    s->role = coop_role(n);
    s->port = coop_port(n);
}

static size_t local_room(coop_node *n, char *out, size_t cap) {
    if (!cap) return 0;
    out[0] = 0;
    if (!n) return 0;
    PnLocalRoomSnap s = {0};
    snap(n, &s);
    return pn_hz_local_format_room(&s, out, cap);
}

static int local_kick(coop_node *n, int node) {
    if (!n) return (int)COOP_LDN_DEVICE_DISABLED;
    if (node < 1 || node >= LDN_NODES) return (int)COOP_LDN_INVALID_ARGUMENT;
    PnLocalRoomSnap s = {0};
    snap(n, &s);
    uint32_t ip = 0;
    int rc = pn_hz_local_kick_target(&s, node, &ip);
    return rc ? rc : (int)coop_ldn_reject(n, ip);   // an address the station had a moment ago: the module finds its link by it, or does nothing
}

// "<name>\t<a.b.c.d>\t<port>" lines into the module's host set (coop_disc_set); a line that does not fit is left out
static int local_hosts(coop_node *n, const char *spec) {
    if (!n) return -1;
    PnLocalHostList list = {0};
    const char *names[PN_LOCAL_HOSTS_MAX];
    int k = pn_hz_local_parse_hosts(spec, &list);
    for (int i = 0; i < k; i++) names[i] = list.names[i];
    return coop_disc_set(n, names, list.ips, list.ports, k);
}

// dm_coop_node_made, never dm_coop_node: the app may ask before the start's environment holds DM_COOP (the room beacon's first poll, the game's
// notification), and making the node then would leave the whole run without one
size_t nxhost_peanuts_local_room(char *out, size_t cap) { return local_room(dm_coop_node_made(), out, cap); }
int nxhost_peanuts_local_kick(int node) { return local_kick(dm_coop_node_made(), node); }
int nxhost_peanuts_local_hosts(const char *spec) { return local_hosts(dm_coop_node_made(), spec); }
#else
// Built without the co-op module (NX_COOP_VENDOR=0): there is never a node
size_t nxhost_peanuts_local_room(char *out, size_t cap) { if (cap) out[0] = 0; return 0; }
int nxhost_peanuts_local_kick(int node) { (void)node; return (int)COOP_LDN_DEVICE_DISABLED; }
int nxhost_peanuts_local_hosts(const char *spec) { (void)spec; return -1; }
#endif
