// Peanuts Local: the room's state up to the app and the host's kick (peanuts_local.h). Read from the co-op node of hle_coop.c; nothing here runs without one.
#include "peanuts_local.h"
#include "hle_coop.h"
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#if NX_COOP_VENDOR
#include "coop_int.h"   // the node's state and NetworkInfo, read without the public call's side effect (snap)

// One line and its '\n' at out + at when they fit with the final NUL; else nothing, now or later (it returns cap): a reader never sees half a line or a gap
static size_t add_line(char *out, size_t cap, size_t at, const char *line) {
    size_t k = strlen(line);
    if (at >= cap || at + k + 2 > cap) return cap;
    memcpy(out + at, line, k); out[at + k] = '\n'; out[at + k + 1] = 0;
    return at + k + 1;
}

// A NodeInfo userName (n bytes, at most 32) as one field of a line: to the first NUL, a control character (the line's own tab and newline among them) as a
// space, a byte that does not start a well-formed UTF-8 sequence as '?', and a sequence the end of the field cut off dropped. Never longer than the input
static size_t clean_name(char *out, const uint8_t *in, size_t n) {
    size_t len = 0, k = 0, o = 0;
    while (len < n && in[len]) len++;
    while (k < len) {
        uint8_t c = in[k];
        if (c < 0x80) { out[o++] = c < 0x20 || c == 0x7F ? ' ' : (char)c; k++; continue; }
        // the sequence's length and the range of its second byte (RFC 3629: no overlong forms, no surrogates, nothing past U+10FFFF)
        size_t need = c >= 0xC2 && c <= 0xDF ? 2 : c >= 0xE0 && c <= 0xEF ? 3 : c >= 0xF0 && c <= 0xF4 ? 4 : 0;
        uint8_t lo = c == 0xE0 ? 0xA0 : c == 0xF0 ? 0x90 : 0x80, hi = c == 0xED ? 0x9F : c == 0xF4 ? 0x8F : 0xBF;
        size_t got = need ? 1 : 0;
        while (got && got < need && k + got < len && in[k + got] >= (got == 1 ? lo : 0x80) && in[k + got] <= (got == 1 ? hi : 0xBF)) got++;
        if (need && got == need) { memcpy(out + o, in + k, need); o += need; k += need; }
        else if (need && k + got == len) break;   // cut off by the end of the field
        else { out[o++] = '?'; k++; }
    }
    out[o] = 0;
    return o;
}

// What the room is now, read in one go under the node's lock: its LDN state, disconnect reason, own node and NetworkInfo (when there is a network). Not through
// coop_ldn_network_info: that call also marks the NetworkInfo as read by the game, and on the host the mark releases a joining station's ACCEPT, which the module
// holds until the host's game has read a NetworkInfo listing the station (coop_mpnet.c:403, the JOIN case: "KTGL knows senders only from its member table", and the
// station sends its first datagram as soon as Connect returns). An app that polls the room would let that ACCEPT go before the game knows the new node, and the
// module would log "the game read the NetworkInfo" for a read the game never made
typedef struct { int ls, reason, self, have, browse; uint8_t info[LDN_NETINFO]; } room_snap;
static void snap(coop_node *n, room_snap *s) {
    cnode_lock(n);
    s->ls = n->ls; s->reason = n->reason; s->self = n->self; s->browse = n->browse;
    s->have = (n->ls == COOP_LS_AP_CREATED || n->ls == COOP_LS_STATION_CONNECTED) && n->have_info;
    if (s->have) memcpy(s->info, n->info, LDN_NETINFO);
    cnode_unlock(n);
}
static const uint8_t *node_at(const room_snap *s, int i) { return s->info + 0x68 + 0x40 * i; }   // NodeInfo i: u32 Ipv4 (host order), MAC, NodeId, IsConnected (+0xB), UserName (+0xC)

static size_t local_room(coop_node *n, char *out, size_t cap) {
    if (!cap) return 0;
    out[0] = 0;
    if (!n) return 0;
    room_snap s; snap(n, &s);
    int station = s.ls == COOP_LS_STATION || s.ls == COOP_LS_STATION_CONNECTED || (s.ls != COOP_LS_AP && s.ls != COOP_LS_AP_CREATED && coop_role(n) == COOP_ROLE_JOIN);
    const char *phase = s.have ? (s.ls == COOP_LS_AP_CREATED ? "open" : "joined") : s.reason != COOP_DR_NONE ? "left" : "none";
    int max = 0, count = 0;
    for (int i = 0; s.have && i < LDN_NODES; i++) count += node_at(&s, i)[0xB] != 0;
    if (s.have) max = s.info[0x66] > LDN_NODES ? LDN_NODES : s.info[0x66];
    char line[96]; size_t at = add_line(out, cap, 0, "v=1");
    snprintf(line, sizeof line, "role=%s", station ? "station" : "host"); at = add_line(out, cap, at, line);
    snprintf(line, sizeof line, "phase=%s", phase); at = add_line(out, cap, at, line);
    if (!s.have && s.reason != COOP_DR_NONE) { snprintf(line, sizeof line, "reason=%d", s.reason); at = add_line(out, cap, at, line); }
    // an auto node's game looks for rooms: from its first OpenStation or Scan to OpenAccessPoint or Finalize (coop_ldn.c browse), between its scans too
    // (Mario Kart 8 Deluxe closes the station after each Scan), so the app hands it the rooms it found (local_hosts) the whole time
    if (s.browse && s.ls != COOP_LS_STATION_CONNECTED) at = add_line(out, cap, at, "looking=1");
    snprintf(line, sizeof line, "port=%u", (unsigned)coop_port(n)); at = add_line(out, cap, at, line);
    snprintf(line, sizeof line, "max=%d", max); at = add_line(out, cap, at, line);
    snprintf(line, sizeof line, "count=%d", count); at = add_line(out, cap, at, line);
    snprintf(line, sizeof line, "self=%d", s.have ? s.self : -1); at = add_line(out, cap, at, line);
    for (int i = 0; s.have && i < LDN_NODES; i++) {
        const uint8_t *nd = node_at(&s, i);
        if (!nd[0xB]) continue;
        uint32_t a = get32(nd);
        char name[33];
        clean_name(name, nd + 0xC, 32);
        snprintf(line, sizeof line, "node=%d\t%u.%u.%u.%u\t%s", i, a >> 24, a >> 16 & 0xFF, a >> 8 & 0xFF, a & 0xFF, name);
        at = add_line(out, cap, at, line);
    }
    return strlen(out);
}

static int local_kick(coop_node *n, int node) {
    if (!n) return (int)COOP_LDN_DEVICE_DISABLED;
    if (node < 1 || node >= LDN_NODES) return (int)COOP_LDN_INVALID_ARGUMENT;
    room_snap s; snap(n, &s);
    if (s.ls != COOP_LS_AP_CREATED || !s.have) return (int)COOP_LDN_INVALID_STATE;
    if (!node_at(&s, node)[0xB]) return (int)COOP_LDN_INVALID_ARGUMENT;
    return (int)coop_ldn_reject(n, get32(node_at(&s, node)));   // an address the station had a moment ago: the module finds its link by it, or does nothing
}

// "<name>\t<a.b.c.d>\t<port>" lines into the module's host set (coop_disc_set); a line that does not fit is left out
static int local_hosts(coop_node *n, const char *spec) {
    if (!n) return -1;
    enum { MAX = 16 };
    char name[MAX][64]; const char *names[MAX]; uint32_t ips[MAX]; uint16_t ports[MAX]; int k = 0;
    for (const char *p = spec ? spec : ""; *p && k < MAX;) {
        size_t len = strcspn(p, "\n");
        char l[128]; unsigned a, b, c, d, port; int end = 0;
        if (len < sizeof l) {
            memcpy(l, p, len); l[len] = 0;
            char *tab = strchr(l, '\t');
            if (tab && tab > l && tab - l < 64 && sscanf(tab + 1, "%3u.%3u.%3u.%3u\t%5u%n", &a, &b, &c, &d, &port, &end) == 5 && !tab[1 + end]
                && a < 256 && b < 256 && c < 256 && d < 256 && port && port < 65536) {
                memcpy(name[k], l, (size_t)(tab - l)); name[k][tab - l] = 0;
                names[k] = name[k]; ips[k] = a << 24 | b << 16 | c << 8 | d; ports[k] = (uint16_t)port; k++;
            }
        }
        p += len + (p[len] == '\n');
    }
    return coop_disc_set(n, names, ips, ports, k);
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
