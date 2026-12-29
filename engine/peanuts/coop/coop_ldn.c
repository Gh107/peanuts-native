// Peanuts Co-op, ldn: nn::ldn state machine (0..5), 0x480 NetworkInfo, scan/connect, config and addresses (switchbrew layout).
// Host is node 0 (169.254.S.1); station k is 169.254.S.(k+1).
#include "coop_int.h"
#include "../../include/pn_rt_env.h"
#include <stdio.h>

#define SCAN_LINK_MS 500     // a Scan waits this long for its links to the hosts, then this long again for their answers
#define SCAN_LINK_INET_MS 1500   // internet play: round trips are longer and each link proves the room code (a relay pairs it first)
#define BROWSE_GRACE_MS 1500 // the first scans after DNS-SD browsing starts wait up to this long from its start for hosts to be found
#define CONNECT_MS 4000      // nn::ldn's connect timeout is about this

void coop_logf(coop_node *n, const char *fmt, ...) {
    if (!n->cfg.hooks.log) return;
    char b[640]; va_list ap; va_start(ap, fmt); vsnprintf(b, sizeof b, fmt, ap); va_end(ap);
    n->cfg.hooks.log(n->cfg.hooks.user, b);
}
void cnode_lock(coop_node *n) { cplat_lock(&n->lk); }
void cnode_unlock(coop_node *n) {
    int owed = n->notify, st = n->ls; n->notify = 0;
    cplat_unlock(&n->lk);
    if (owed && n->cfg.hooks.on_state) n->cfg.hooks.on_state(n->cfg.hooks.user, st);
}
void cldn_notify(coop_node *n) { n->notify = 1; }
void cldn_set_state(coop_node *n, int st) {
    int scan = (n->ls == 1 && st == 4) || (n->ls == 4 && st == 1);   // a game that looks for rooms opens and closes the station several times a second: not logged
    if (n->ls != st && !scan) coop_logf(n, "ldn: state %d -> %d", n->ls, st);
    n->ls = st; n->notify = 1;
}
void cldn_wait(coop_node *n, int64_t ns) {
    cplat_unlock(&n->lk);
    if (n->cfg.hooks.sleep_ns) n->cfg.hooks.sleep_ns(n->cfg.hooks.user, ns); else cplat_sleep_ns(ns);
    cplat_lock(&n->lk);
}
// SecurityConfig hash, MACs, names, address classes, config parsing, NetworkInfo and ScanFilter live in crates/rt-multiplayer/src/local/ldn.rs.
void cldn_name(char *out, const uint8_t *p, size_t n) { pn_coop_ldn_name(out, p, n); }
void cldn_ident(coop_node *n) {   // what peers compare: main's build (16 hex digits, lower case) and the mods fingerprint
    const char *b = n->cfg.hooks.build ? n->cfg.hooks.build(n->cfg.hooks.user) : NULL;
    int k = 0;
    if (b) for (; k < 16 && b[k]; k++) { char ch = b[k]; if (ch >= 'A' && ch <= 'F') ch = (char)(ch - 'A' + 'a'); if (!((ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f'))) { k = 0; break; } n->build[k] = ch; }
    n->build[k == 16 ? 16 : 0] = 0;
    char what[64] = "";
    uint64_t m = n->cfg.hooks.mods ? n->cfg.hooks.mods(n->cfg.hooks.user, what, sizeof what) : 0;
    if (m != n->mods || strcmp(what, n->mods_what)) {
        if (m) coop_logf(n, "compat: gameplay mods active (%s): fingerprint %016llx; only players with the same mods can join", what[0] ? what : "?", (unsigned long long)m);
        else if (n->mods) coop_logf(n, "compat: no gameplay mods active now");
    }
    n->mods = m; snprintf(n->mods_what, sizeof n->mods_what, "%s", what);
}

// ---------- addresses ----------
int coop_addr4_class(uint32_t ip) { return pn_coop_ldn_addr4_class(ip); }
const char *coop_addr4_vpn(uint32_t ip) { return pn_coop_ldn_addr4_vpn(ip); }
int coop_addr6_class(const uint8_t a[16]) { return pn_coop_ldn_addr6_class(a); }
int coop_addr_allowed(int scope, int cls) { return pn_coop_ldn_addr_allowed(scope, cls); }

// ---------- configuration ----------
int coop_cfg_parse(coop_cfg *c, const char *coop, const char *uid, char *err, size_t errn) { return coop_cfg_parse_ex(c, coop, uid, NULL, NULL, NULL, err, errn); }
int coop_cfg_parse_ex(coop_cfg *c, const char *coop, const char *uid, const char *internet, const char *room, const char *relay, char *err, size_t errn) {
    memset(c, 0, sizeof *c);
    PnCoopCfgParsed p;
    int r = pn_coop_ldn_cfg_parse(&p, coop, uid, internet, room, relay, cplat_random, err, errn);
    c->role = p.role; c->scope = p.scope; c->addr = p.addr; c->port = p.port; c->discovery = p.discovery;
    memcpy(c->uid, p.uid, sizeof c->uid); c->platform = p.platform;
    c->auth = p.auth; memcpy(c->room, p.room, sizeof c->room); c->room_new = p.room_new;
    c->relay_ip = p.relay_ip; c->relay_port = p.relay_port;
    return r;
}
int coop_env_uid(uint8_t out[16]) {
    const char *c = pn_env_get("DM_COOP"), *u = pn_env_get("DM_UID");
    return c && *c && strcmp(c, "off") && strcmp(c, "0") && u && !pn_coop_ldn_parse_uid(u, out);
}
coop_node *coop_env_node(const coop_hooks *hooks) {
    static cmutex once = CMUTEX_INIT; static int done; static coop_node *node;
    cplat_lock(&once);
    if (!done) {
        done = 1;
        coop_cfg c; char err[320] = "", jm[96], msg[360];
        const char *mode = pn_env_get("DM_COOP"), *inet = pn_env_get("DM_COOP_INTERNET"), *room = pn_env_get("DM_COOP_ROOM"), *relay = pn_env_get("DM_COOP_RELAY");
#ifndef COOP_INTERNET_PLAY
        if (inet && *inet && strcmp(inet, "0") && hooks && hooks->log) hooks->log(hooks->user, "DM_COOP_INTERNET ignored: this build plays on the LAN only");
        inet = NULL; relay = NULL;
#endif
        const char *join = pn_env_get("DM_COOP_JOIN");   // the launcher's "Join address" under its Link Play switch: auto becomes join:<it>
        int joined = join && *join && mode && !strcmp(mode, "auto") && strlen(join) < 64;
        if (joined) { snprintf(jm, sizeof jm, "join:%s", join); mode = jm; }
        int r = coop_cfg_parse_ex(&c, mode, pn_env_get("DM_UID"), inet, room, relay, err, sizeof err);
        const char *t = pn_env_get("DM_COOP_TCP"), *d = pn_env_get("DM_COOP_DISCOVERY");
        c.tcp_only = t && *t && strcmp(t, "0");
        if (d && !strcmp(d, "0")) c.discovery = 0;
        if (hooks) c.hooks = *hooks;
        if (r < 0 && joined) { snprintf(msg, sizeof msg, "DM_COOP_JOIN (the Join address): %s", err); snprintf(err, sizeof err, "%s", msg); }
        if (r < 0 && hooks && hooks->log) hooks->log(hooks->user, err);
        if (join && *join && !joined && r > 0 && hooks && hooks->log) hooks->log(hooks->user, "DM_COOP_JOIN ignored: it goes with DM_COOP=auto (the launcher's Link Play switch)");
        if (r == 0 && mode && *mode && hooks && hooks->log) hooks->log(hooks->user, "DM_COOP=off: Link Play stays offline");
        if (r > 0 && (node = coop_create(&c))) {
            uint8_t *u = c.uid; char a[16]; snprintf(a, sizeof a, "%u.%u.%u.%u", c.addr >> 24, c.addr >> 16 & 0xFF, c.addr >> 8 & 0xFF, c.addr & 0xFF);
            coop_logf(node, "DM_COOP %s%s%s, port %u, peers: %s, Uid %016llx%016llx%s%s", c.role == COOP_ROLE_HOST ? "host" : c.role == COOP_ROLE_JOIN ? "join " : "auto",
                      c.role == COOP_ROLE_JOIN ? a : "", c.role == COOP_ROLE_AUTO && !c.discovery ? " (DNS-SD off)" : "", c.port,
                      c.scope == COOP_SCOPE_LOOPBACK ? "loopback only" : c.scope == COOP_SCOPE_INTERNET ? "any address that proves the room code" : "loopback, private and link-local addresses only",
                      (unsigned long long)get64(u), (unsigned long long)get64(u + 8), pn_env_get("DM_UID") ? "" : " (the constant: DM_UID unset)",
                      c.tcp_only ? ", game datagrams over the control link (DM_COOP_TCP)" : "");
            if (c.auth) {
                char shown[COOP_ROOM_SHOWN]; coop_room_format(c.room, shown);
                if (c.room_new) coop_logf(node, "internet play: this session's room code is %s; visitors need it (set DM_COOP_ROOM to keep one code across sessions)", shown);
                else coop_logf(node, "internet play: room code %s", shown);
                if (c.relay_ip) coop_logf(node, "internet play: through the relay %u.%u.%u.%u:%u (hosting opens the room there, scanning asks it for the room's host)",
                                          c.relay_ip >> 24, c.relay_ip >> 16 & 0xFF, c.relay_ip >> 8 & 0xFF, c.relay_ip & 0xFF, c.relay_port);
                coop_logf(node, "internet play: every link proves the room code and every message is tagged against changes, but nothing is encrypted: "
                                "anyone on the way (a relay too) can read the game's traffic");
            } else if ((room && *room) || (relay && *relay)) coop_logf(node, "DM_COOP_ROOM / DM_COOP_RELAY ignored: internet play is off (DM_COOP_INTERNET=1 turns it on)");
        }
    }
    cplat_unlock(&once);
    return node;
}

coop_node *coop_create(const coop_cfg *c) {
    if (cplat_init()) return NULL;
    coop_node *n = calloc(1, sizeof *n);
    if (!n) { cplat_fini(); return NULL; }
    n->cfg = *c;
    cplat_mutex_init(&n->lk); cplat_mutex_init(&n->life); cplat_mutex_init(&n->dlk);
    n->lsock = n->husock = n->susock = CSOCK_BAD; n->upi = -1; n->join_peer = -1;
    n->proto = c->auth ? MP_PROTO_INET : MP_PROTO; n->uhdr = c->auth ? MP_UDP_HDR3 : MP_UDP_HDR;
    if (c->auth) croom_keys(n->cfg.room, n->k_auth, n->room_id);
    n->rc.s = CSOCK_BAD;
    for (int i = 0; i < HOST_CONNS; i++) n->hc[i].s = CSOCK_BAD;
    for (int i = 0; i < PEERS; i++) n->pr[i].c.s = CSOCK_BAD;
    n->next_eph = 49152;
    cdisc_init(n);
    return n;
}
void coop_destroy(coop_node *n) {
    if (!n) return;
    coop_ldn_finalize(n);
    cdisc_fini(n);
    cvnet_reset(n);
    cplat_mutex_destroy(&n->lk); cplat_mutex_destroy(&n->life); cplat_mutex_destroy(&n->dlk);
    cwipe(n, sizeof *n);   // the room code and keys
    free(n);
    cplat_fini();
}
uint16_t coop_port(coop_node *n) { cnode_lock(n); uint16_t p = n->hosting ? n->bound_port : 0; cnode_unlock(n); return p; }
int coop_role(coop_node *n) { return n->cfg.role; }
_Static_assert(LDN_NETINFO == PN_LOCAL_NETINFO_LEN && LDN_NODES == PN_LOCAL_NODES && COOP_ROLE_JOIN == 2 && COOP_LS_AP == 2 && COOP_LS_AP_CREATED == 3 && COOP_LS_STATION == 4 && COOP_LS_STATION_CONNECTED == 5 && COOP_DR_NONE == 0 && COOP_LDN_INVALID_STATE == PN_LOCAL_LDN_INVALID_STATE && COOP_LDN_DEVICE_DISABLED == PN_LOCAL_LDN_DEVICE_DISABLED && COOP_LDN_INVALID_ARGUMENT == PN_LOCAL_LDN_INVALID_ARGUMENT, "LDN layout matches rt-multiplayer");
// Reads state and NetworkInfo under n->lk without marking info_seen (avoids releasing a held ACCEPT on poll).
void coop_room_snap(coop_node *n, PnLocalRoomSnap *s) {
    if (!n || !s) return;
    cnode_lock(n);
    s->ls = n->ls; s->reason = n->reason; s->self_node = n->self; s->browse = n->browse;
    s->have = (n->ls == COOP_LS_AP_CREATED || n->ls == COOP_LS_STATION_CONNECTED) && n->have_info;
    if (s->have) memcpy(s->info, n->info, LDN_NETINFO);
    s->port = n->hosting ? n->bound_port : 0; cnode_unlock(n);
    s->role = n->cfg.role;
}
void cldn_host_rebuild(coop_node *n) {
    PnCoopLdnNode nodes[LDN_NODES];
    size_t ncnt = 0;
    nodes[ncnt].node = 0; nodes[ncnt].platform = n->cfg.platform; nodes[ncnt].lcv = n->self_lcv;
    memcpy(nodes[ncnt].uid, n->cfg.uid, 16); memcpy(nodes[ncnt].user, n->user, 0x30);
    ncnt++;
    for (int i = 0; i < HOST_CONNS && ncnt < LDN_NODES; i++) {
        conn *c = &n->hc[i];
        if (c->state != CONN_READY || c->node <= 0) continue;
        nodes[ncnt].node = c->node; nodes[ncnt].platform = c->platform; nodes[ncnt].lcv = c->lcv;
        memcpy(nodes[ncnt].uid, c->uid, 16); memcpy(nodes[ncnt].user, c->user, 0x30);
        ncnt++;
    }
    PnCoopLdnHostInput in = {
        .netcfg = n->netcfg, .session = n->session, .server_random = n->server_random,
        .adv = n->adv, .advn = n->advn, .sec_mode = n->sec_mode, .policy = n->policy,
        .subnet = n->subnet, .challenge = n->challenge, .nodes = nodes, .node_count = ncnt,
    };
    pn_coop_ldn_host_rebuild(&in, n->info);
    n->have_info = 1; n->info_gen++;
}
// A NetworkInfo from a host is validated before the game reads it; unused slots and trailing advertise bytes are zeroed.
int cldn_info_sane(uint8_t *p, char *why, size_t wn) { return pn_coop_ldn_info_sane(p, why, wn); }
static void host_teardown(coop_node *n, int reason) {
    for (int i = 0; i < HOST_CONNS; i++) if (n->hc[i].state == CONN_READY && n->hc[i].node > 0) cmp_host_kick(n, &n->hc[i], reason);
    cmp_host_close(n); n->have_info = 0; n->subnet = 0;
}
uint32_t cldn_host_join(coop_node *n, conn *c, const uint8_t *netid, const uint8_t *user, uint16_t lcv, uint64_t sec_hash, const char *build, uint64_t mods) {
    if (n->ls != COOP_LS_AP_CREATED || memcmp(netid, n->info, 0x20)) return COOP_LDN_CONNECT_NOT_FOUND;
    if (sec_hash != n->sec_hash || n->policy == 1) return COOP_LDN_CONNECT_REJECTED;
    if (n->policy == 2 || n->policy == 3) {   // BlackList, WhiteList: the station's device against AddAcceptFilterEntry's
        uint8_t mac[6]; pn_coop_ldn_node_mac(n->subnet, c->uid, 0, mac); int listed = 0;
        for (int i = 0; i < n->nfilter; i++) listed |= !memcmp(n->filter[i], mac, 4);
        if (listed == (n->policy == 2)) { coop_logf(n, "ldn: a station refused by the accept filter (%s)", n->policy == 2 ? "BlackList" : "WhiteList"); return COOP_LDN_CONNECT_REJECTED; }
    }
    if (lcv < n->self_lcv) return COOP_LDN_VERSION_TOO_LOW;
    if (lcv > n->self_lcv) return COOP_LDN_VERSION_TOO_HIGH;
    if (n->build[0] && build[0] && strncmp(n->build, build, 16)) {
        coop_logf(n, "compat: a station runs another game build (%s; this host %s)", build, n->build);
        return COOP_LDN_CONNECT_REJECTED;
    }
    if (mods != n->mods) {
        coop_logf(n, "compat: a station's mods or cheats differ (fingerprint %016llx; this host %016llx%s%s)", (unsigned long long)mods, (unsigned long long)n->mods,
                  n->mods_what[0] ? ": " : "", n->mods_what);
        return COOP_LDN_CONNECT_REJECTED;
    }
    int used = 1, taken[LDN_NODES] = {1};
    for (int i = 0; i < HOST_CONNS; i++) if (n->hc[i].state == CONN_READY && n->hc[i].node > 0) { used++; taken[n->hc[i].node] = 1; }
    if (used >= n->netcfg[0x12] || used >= LDN_NODES) return COOP_LDN_TOO_MANY_PLAYERS;
    int id = 1; while (taken[id]) id++;
    c->node = id; c->lcv = lcv; memcpy(c->user, user, 0x30); c->user[0x20] = 0;
    cplat_random(&c->token, sizeof c->token);
    cldn_host_rebuild(n); cldn_notify(n); return 0;
}
void cldn_station_lost(coop_node *n, int reason) {
    if (n->ls != COOP_LS_STATION_CONNECTED) return;
    coop_logf(n, "ldn: left the network (disconnect reason %d)", reason);
    n->reason = reason; n->have_info = 0; n->subnet = 0; n->token = 0; n->udp_ok = 0; n->self = 0; n->upi = -1;
    cldn_set_state(n, COOP_LS_STATION);
}
static uint32_t move(coop_node *n, int from_mask, int to) {
    if (!(from_mask >> n->ls & 1)) { cnode_unlock(n); return COOP_LDN_INVALID_STATE; }
    cldn_set_state(n, to); cnode_unlock(n); return 0;
}
#define S(x) (1 << COOP_LS_##x)
static void browse(coop_node *n, int on) {   // auto: DNS-SD browsing from the first OpenStation or Scan to OpenAccessPoint or Finalize
    if (n->cfg.role != COOP_ROLE_AUTO || n->browse == on) return;
    n->browse = on; n->disc.browse_want = on && n->cfg.discovery;
    if (on) n->browse_t0 = cplat_now_ms();
}
uint32_t coop_ldn_initialize(coop_node *n) {
    cplat_lock(&n->life); cnode_lock(n);
    uint32_t r = 0;
    if (n->ls == COOP_LS_NONE) {
        cldn_ident(n);
        if (cmp_start(n)) { coop_logf(n, "ldn: Initialize: the transport did not start"); r = COOP_LDN_DEVICE_DISABLED; }
        else { n->reason = COOP_DR_NONE; cldn_set_state(n, COOP_LS_INITIALIZED); }
    }
    cnode_unlock(n); cplat_unlock(&n->life); return r;
}
void coop_ldn_finalize(coop_node *n) {
    cplat_lock(&n->life); cnode_lock(n);
    int was = n->ls;
    if (was == COOP_LS_AP_CREATED) host_teardown(n, COOP_DR_DESTROYED_BY_USER);
    if (was == COOP_LS_STATION_CONNECTED) cmp_station_leave(n);
    browse(n, 0);
    if (was != COOP_LS_NONE) { n->have_info = 0; n->subnet = 0; cldn_set_state(n, COOP_LS_NONE); }
    cnode_unlock(n);
    if (was != COOP_LS_NONE) cmp_stop(n);
    cplat_unlock(&n->life);
}
int coop_ldn_state(coop_node *n) { cnode_lock(n); int s = n->ls; cnode_unlock(n); return s; }
uint32_t coop_ldn_open_ap(coop_node *n) {
    cnode_lock(n);
    if (n->ls == COOP_LS_INITIALIZED) { n->advn = 0; n->policy = 0; n->nfilter = 0; browse(n, 0); }
    return move(n, S(INITIALIZED), COOP_LS_AP);
}
uint32_t coop_ldn_close_ap(coop_node *n) {
    cnode_lock(n);
    if (n->ls == COOP_LS_AP_CREATED) host_teardown(n, COOP_DR_DESTROYED_BY_USER);
    return move(n, S(AP) | S(AP_CREATED), COOP_LS_INITIALIZED);
}
static uint32_t create(coop_node *n, const void *netcfg, const void *sec, const void *user, const uint8_t *secparam) {
    cnode_lock(n);
    if (n->ls != COOP_LS_AP) { cnode_unlock(n); return COOP_LDN_INVALID_STATE; }
    const uint8_t *cf = netcfg;
    if (!cf[0x12] || cf[0x12] > LDN_NODES) { cnode_unlock(n); return COOP_LDN_INVALID_ARGUMENT; }
    cldn_ident(n);
    if (n->cfg.role != COOP_ROLE_JOIN && cmp_host_open(n)) { cnode_unlock(n); return COOP_LDN_DEVICE_DISABLED; }   // nothing can reach a network nobody listens for
    memcpy(n->netcfg, cf, 0x20); memcpy(n->user, user, 0x30);
    if (n->cfg.lcid && get64(n->netcfg) == ~0ull) put64(n->netcfg, n->cfg.lcid);
    n->sec_mode = get16(sec); n->sec_hash = pn_coop_ldn_sec_config_hash(sec);   // the passphrase is compared as a hash and never leaves the node
    if (secparam) { memcpy(n->server_random, secparam, 16); memcpy(n->session, secparam + 16, 16); }   // CreateNetworkPrivate: the stations know them
    else { cplat_random(n->session, 16); cplat_random(n->server_random, 16); }
    cplat_random(&n->challenge, 8);
    n->subnet = VIP_PREFIX | (uint32_t)(1 + n->session[0] % 254) << 8;
    n->self = 0; n->self_lcv = get16(cf + 0x14);
    cldn_host_rebuild(n);
    coop_logf(n, "ldn: CreateNetwork%s: NodeCountMax %u, LocalCommunicationVersion %u, network 169.254.%u.0/24%s", secparam ? "Private" : "", cf[0x12],
              n->self_lcv, n->subnet >> 8 & 0xFF, n->cfg.role == COOP_ROLE_JOIN ? " (DM_COOP is join: nobody can reach this network)" : "");
    return move(n, S(AP), COOP_LS_AP_CREATED);
}
uint32_t coop_ldn_create_network(coop_node *n, const void *netcfg, const void *sec, const void *user) { return create(n, netcfg, sec, user, NULL); }
uint32_t coop_ldn_create_network_private(coop_node *n, const void *netcfg, const void *sec, const void *secparam, const void *user, int count, const void *addrs) {
    (void)count; (void)addrs;
    return secparam ? create(n, netcfg, sec, user, secparam) : COOP_LDN_INVALID_ARGUMENT;
}
uint32_t coop_ldn_destroy_network(coop_node *n) {
    cnode_lock(n);
    if (n->ls == COOP_LS_AP_CREATED) host_teardown(n, COOP_DR_DESTROYED_BY_USER);
    return move(n, S(AP_CREATED), COOP_LS_AP);
}
uint32_t coop_ldn_set_advertise(coop_node *n, const void *data, uint64_t size) {
    if (size > LDN_ADV_MAX) return COOP_LDN_INVALID_ARGUMENT;
    cnode_lock(n);
    if (n->ls != COOP_LS_AP && n->ls != COOP_LS_AP_CREATED) { cnode_unlock(n); return COOP_LDN_INVALID_STATE; }
    if (size) memcpy(n->adv, data, (size_t)size);
    n->advn = (uint16_t)size;
    if (n->ls == COOP_LS_AP_CREATED) { cldn_host_rebuild(n); cmp_host_sync(n); cldn_notify(n); }
    cnode_unlock(n);
    return 0;
}
uint32_t coop_ldn_open_station(coop_node *n) {
    cnode_lock(n);
    if (n->ls == COOP_LS_INITIALIZED) { n->reason = COOP_DR_NONE; browse(n, 1); }
    return move(n, S(INITIALIZED), COOP_LS_STATION);
}
uint32_t coop_ldn_close_station(coop_node *n) {
    cnode_lock(n);
    if (n->ls == COOP_LS_STATION_CONNECTED) { cmp_station_leave(n); n->have_info = 0; n->subnet = 0; }
    return move(n, S(STATION) | S(STATION_CONNECTED), COOP_LS_INITIALIZED);
}
// Every host the station knows is asked for its NetworkInfo: the configured one (join), or the ones DNS-SD found (auto). A host whose build or
// mods differ, or that speaks another coop protocol, is not listed (coop_mpnet.c logs why once)
uint32_t coop_ldn_scan(coop_node *n, void *out, int *count, int max, const void *filter, int channel) {
    (void)channel;
    if (count) *count = 0;
    cnode_lock(n);
    if (!((S(AP) | S(AP_CREATED) | S(STATION) | S(STATION_CONNECTED)) >> n->ls & 1)) { cnode_unlock(n); return COOP_LDN_INVALID_STATE; }
    if (n->cfg.role == COOP_ROLE_HOST || max <= 0 || !out || n->ls == COOP_LS_AP || n->ls == COOP_LS_AP_CREATED) { cnode_unlock(n); return 0; }
    browse(n, 1);
    cldn_ident(n);   // cheats turned on or off since the last scan change which hosts match
    while (n->scan_busy && n->io_on) cldn_wait(n, 1000000);
    if (!n->io_on) { cnode_unlock(n); return 0; }
    n->scan_busy = 1;
    int64_t t0 = cplat_now_ms(), until = t0 + (n->cfg.auth ? SCAN_LINK_INET_MS : SCAN_LINK_MS);
    if (n->cfg.role == COOP_ROLE_AUTO && n->cfg.discovery && n->browse_t0 + BROWSE_GRACE_MS > until) until = n->browse_t0 + BROWSE_GRACE_MS;
    for (;;) {   // links: every host that is not known to be down or incompatible, or the deadline
        int ready = 0, waiting = 0; int64_t now = cplat_now_ms();
        for (int i = 0; i < PEERS; i++) {
            peer *p = &n->pr[i];
            if (!p->used || p->compat == -2) continue;
            if (p->c.state == CONN_READY && !p->c.closing) ready++;
            else if (now >= p->dead_until) waiting++;
        }
        int grace = n->cfg.role == COOP_ROLE_AUTO && n->cfg.discovery && now < n->browse_t0 + BROWSE_GRACE_MS;   // DNS-SD may still find one
        if ((ready && !waiting) || (!ready && !waiting && !grace) || now >= until || !n->io_on) break;
        cldn_wait(n, 2000000);
    }
    int asked = 0;
    for (int i = 0; i < PEERS; i++) {
        peer *p = &n->pr[i];
        p->scan_wait = 0;
        if (!p->used || p->compat == -2 || p->c.state != CONN_READY || p->c.closing) continue;
        p->scan_wait = 1; p->scan_done = 0; p->scan_has = 0;
        cmp_send_frame(n, &p->c, M_SCAN_REQ, NULL, 0);
        asked++;
    }
    int64_t until2 = cplat_now_ms() + (n->cfg.auth ? SCAN_LINK_INET_MS : SCAN_LINK_MS);
    while (asked && cplat_now_ms() < until2 && n->io_on) {
        int open = 0;
        for (int i = 0; i < PEERS; i++) open += n->pr[i].used && n->pr[i].scan_wait && !n->pr[i].scan_done;
        if (!open) break;
        cldn_wait(n, 1000000);
    }
    int found = 0, hidden = 0, filtered = 0;
    for (int i = 0; i < PEERS; i++) {
        peer *p = &n->pr[i];
        if (!p->used || !p->scan_wait) continue;
        p->scan_wait = 0;
        if (!p->scan_done || !p->scan_has) continue;
        if (p->compat < 0) { hidden++; continue; }
        if (filter && !pn_coop_ldn_filter_match(p->scan_info, filter, n->cfg.lcid)) { filtered++; continue; }
        if (found < max) memcpy((uint8_t *)out + (size_t)found * LDN_NETINFO, p->scan_info, LDN_NETINFO), found++;
    }
    if (count) *count = found;
    int code = found | hidden << 8 | filtered << 16;
    if (code != n->scan_logged) {
        coop_logf(n, "ldn: Scan: %d network(s) found, %d host(s) asked%s%s", found, asked, hidden ? ", some hidden (another build or other mods)" : "",
                  filtered ? ", some not matching the game's filter" : "");
        n->scan_logged = code;
    }
    n->scan_busy = 0;
    cnode_unlock(n);
    return 0;
}
uint32_t coop_ldn_connect(coop_node *n, const void *info, const void *sec, const void *user, int version, int option) {
    (void)option;
    cnode_lock(n);
    if (n->ls != COOP_LS_STATION) { cnode_unlock(n); return COOP_LDN_INVALID_STATE; }
    while (n->join_wait && n->io_on) cldn_wait(n, 1000000);
    peer *p = NULL;
    for (int i = 0; i < PEERS && !p; i++) if (n->pr[i].used && n->pr[i].scan_has && !memcmp(n->pr[i].scan_info, info, 0x20)) p = &n->pr[i];   // NetworkId
    if (n->cfg.role == COOP_ROLE_HOST || !p || !n->io_on) {
        coop_logf(n, "ldn: Connect: no known host has that network");
        cnode_unlock(n); return COOP_LDN_CONNECT_NOT_FOUND;
    }
    if (p->compat < 0) { coop_logf(n, "ldn: Connect: that host runs another build or other mods"); cnode_unlock(n); return COOP_LDN_CONNECT_REJECTED; }
    int64_t until = cplat_now_ms() + (n->cfg.auth ? SCAN_LINK_INET_MS : SCAN_LINK_MS);
    while ((p->c.state != CONN_READY || p->c.closing) && n->io_on && cplat_now_ms() < until) cldn_wait(n, 2000000);
    if (p->c.state != CONN_READY || p->c.closing) { cnode_unlock(n); return COOP_LDN_CONNECT_NOT_FOUND; }
    cldn_ident(n);   // cheats may have changed since the scan
    uint8_t m[MP_JOIN_LEN];
    memcpy(m, info, 0x20);
    if (n->cfg.lcid && get64(m) == ~0ull) put64(m, n->cfg.lcid);
    memcpy(m + 0x20, user, 0x30);
    put16(m + 0x50, (uint32_t)version);
    put64(m + 0x52, pn_coop_ldn_sec_config_hash(sec));
    memset(m + 0x5A, 0, 16); memcpy(m + 0x5A, n->build, strlen(n->build)); put64(m + 0x6A, n->mods);
    n->join_wait = 1; n->join_done = 0; n->join_result = COOP_LDN_CONNECT_TIMEOUT; n->join_peer = (int)(p - n->pr);
    cmp_send_frame(n, &p->c, M_JOIN, m, sizeof m);
    until = cplat_now_ms() + CONNECT_MS;
    while (!n->join_done && p->c.state == CONN_READY && cplat_now_ms() < until) cldn_wait(n, 1000000);
    uint32_t r = n->join_done ? n->join_result : p->c.state == CONN_READY ? COOP_LDN_CONNECT_TIMEOUT : COOP_LDN_CONNECT_NOT_FOUND;
    n->join_wait = 0; n->join_peer = -1;
    coop_logf(n, "ldn: Connect (LocalCommunicationVersion %d) -> %#x%s", version, r, r ? "" : ", joined");
    cnode_unlock(n);
    return r;
}
uint32_t coop_ldn_connect_private(coop_node *n, const void *netcfg, const void *sec, const void *secparam, const void *user, int version, int option) {
    if (!netcfg || !secparam) return COOP_LDN_INVALID_ARGUMENT;
    const uint8_t *cf = netcfg, *sp = secparam;
    uint8_t *found = malloc((size_t)LDN_NODES * LDN_NETINFO);   // not on the game's stack: a game thread's can be small
    if (!found) return COOP_LDN_CONNECT_NOT_FOUND;
    uint64_t lcid = get64(cf) == ~0ull ? n->cfg.lcid : get64(cf);   // ~0: the game's own (DM_COOP's, when set), else any
    int count = 0; uint32_t r, at = (uint32_t)-1;
    int64_t until = cplat_now_ms() + CONNECT_MS;   // a host that just opened its network again (its links were closed) is dialled meanwhile: the game asks once
    while (!(r = coop_ldn_scan(n, found, &count, LDN_NODES, NULL, 0)) && !count && cplat_now_ms() < until) { cnode_lock(n); cldn_wait(n, 100000000); cnode_unlock(n); }
    for (int i = 0; !r && i < count && at == (uint32_t)-1; i++) {   // NetworkId: IntentId (local communication id first), SessionId
        const uint8_t *info = found + (size_t)i * LDN_NETINFO;
        if (!memcmp(info + 0x10, sp + 16, 16) && (!lcid || get64(info) == lcid)) at = (uint32_t)i;
    }
    if (!r && at == (uint32_t)-1) { coop_logf(n, "ldn: ConnectPrivate: no host has a network of that session"); r = COOP_LDN_CONNECT_NOT_FOUND; }
    if (!r) r = coop_ldn_connect(n, found + (size_t)at * LDN_NETINFO, sec, user, version, option);
    free(found);
    return r;
}
uint32_t coop_ldn_disconnect(coop_node *n) {
    cnode_lock(n);
    if (n->ls == COOP_LS_STATION_CONNECTED) { cmp_station_leave(n); n->have_info = 0; n->subnet = 0; n->reason = COOP_DR_BY_USER; }
    return move(n, S(STATION_CONNECTED), COOP_LS_STATION);
}
uint32_t coop_ldn_network_info(coop_node *n, void *out) {
    cnode_lock(n);
    uint32_t r = COOP_LDN_INVALID_STATE;
    if ((n->ls == COOP_LS_AP_CREATED || n->ls == COOP_LS_STATION_CONNECTED) && n->have_info) {
        memcpy(out, n->info, LDN_NETINFO); r = 0;
        if (n->info_seen != n->info_gen) {   // the game polls this every frame (a game may bind no state event): a reader of a new node list is worth a line
            if (n->info[0x67] != n->seen_count) coop_logf(n, "ldn: the game read the NetworkInfo: %u of %u nodes", n->info[0x67], n->info[0x66]);
            n->seen_count = n->info[0x67]; n->info_seen = n->info_gen;
            if (n->ls == COOP_LS_AP_CREATED) cmp_host_accepts(n);
        }
    }
    cnode_unlock(n);
    return r;
}
uint32_t coop_ldn_ipv4(coop_node *n, uint32_t *ip, uint32_t *mask) {
    cnode_lock(n);
    int ok = (n->ls == COOP_LS_AP_CREATED || n->ls == COOP_LS_STATION_CONNECTED) && n->subnet;
    if (ip) *ip = ok ? vip_of(n, n->self) : 0;
    if (mask) *mask = ok ? 0xFFFFFF00u : 0;
    cnode_unlock(n);
    return ok ? 0 : COOP_LDN_INVALID_STATE;
}
uint32_t coop_ldn_network_config(coop_node *n, void *out) {
    uint8_t *o = out; uint32_t r = 0;
    cnode_lock(n);
    if (n->ls == COOP_LS_AP_CREATED) memcpy(o, n->netcfg, 0x20);
    else if (n->ls == COOP_LS_STATION_CONNECTED && n->have_info) {
        memset(o, 0, 0x20); memcpy(o, n->info, 0x10);
        put16(o + 0x10, get16(n->info + 0x48)); o[0x12] = n->info[0x66]; put16(o + 0x14, get16(n->info + 0x68 + 0x2E));
    } else r = COOP_LDN_INVALID_STATE;
    cnode_unlock(n);
    return r;
}
uint32_t coop_ldn_security_parameter(coop_node *n, void *out) {
    uint8_t *o = out; uint32_t r = 0;
    cnode_lock(n);
    if ((n->ls == COOP_LS_AP_CREATED || n->ls == COOP_LS_STATION_CONNECTED) && n->have_info) { memcpy(o, n->info + 0x50, 16); memcpy(o + 16, n->info + 0x10, 16); }
    else r = COOP_LDN_INVALID_STATE;
    cnode_unlock(n);
    return r;
}
int coop_ldn_disconnect_reason(coop_node *n) { cnode_lock(n); int r = n->reason; cnode_unlock(n); return r; }
uint32_t coop_ldn_set_accept_policy(coop_node *n, int policy) {
    if (policy < 0 || policy > 3) return COOP_LDN_INVALID_ARGUMENT;
    cnode_lock(n);
    if (n->ls != COOP_LS_AP && n->ls != COOP_LS_AP_CREATED) { cnode_unlock(n); return COOP_LDN_INVALID_STATE; }
    n->policy = policy;
    if (n->ls == COOP_LS_AP_CREATED) { cldn_host_rebuild(n); cmp_host_sync(n); cldn_notify(n); }
    cnode_unlock(n);
    return 0;
}
uint32_t coop_ldn_add_accept_filter(coop_node *n, const uint8_t mac[6]) {
    cnode_lock(n);
    if (n->ls != COOP_LS_AP && n->ls != COOP_LS_AP_CREATED) { cnode_unlock(n); return COOP_LDN_INVALID_STATE; }
    uint32_t r = n->nfilter < COOP_FILTER_MAX ? 0 : COOP_LDN_INVALID_ARGUMENT;
    if (!r) memcpy(n->filter[n->nfilter++], mac, 4);
    cnode_unlock(n);
    return r;
}
uint32_t coop_ldn_reject(coop_node *n, uint32_t ip) {
    cnode_lock(n);
    if (n->ls != COOP_LS_AP_CREATED) { cnode_unlock(n); return COOP_LDN_INVALID_STATE; }
    conn *c = cmp_host_conn_by_ip(n, ip);
    if (c) { coop_logf(n, "ldn: Reject %u.%u.%u.%u (node %d)", ip >> 24, ip >> 16 & 0xFF, ip >> 8 & 0xFF, ip & 0xFF, c->node); cmp_host_kick(n, c, COOP_DR_REJECTED); cmp_host_drop(n, c); }
    cnode_unlock(n);
    return 0;
}
