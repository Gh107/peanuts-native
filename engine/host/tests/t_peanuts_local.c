// Peanuts Local's room lines and kick (crates/rt-multiplayer/src/local/room.rs, dev.peanuts.Bridge.localRoom / localKick) against the real co-op module:
// a host node and a station node in one process, on 127.0.0.1 only (DM_COOP=host:<port> listens on loopback). Plain C, no host headers, off Android too
#include "../../peanuts/peanuts_local.h"
#include "coop_int.h"
#include "../../include/pn_multiplayer.h"
#include <assert.h>
#include <stdio.h>
#include <time.h>
#include <unistd.h>
static coop_node *dm_coop_node_made(void) { return NULL; }
static size_t local_room(coop_node *n, char *out, size_t cap) { if (!cap) return 0; out[0] = 0; if (!n) return 0; PnLocalRoomSnap s = {0}; coop_room_snap(n, &s); return pn_mp_local_format_room(&s, out, cap); }
static int local_kick(coop_node *n, int node) { if (!n) return (int)COOP_LDN_DEVICE_DISABLED; if (node < 1 || node >= LDN_NODES) return (int)COOP_LDN_INVALID_ARGUMENT; PnLocalRoomSnap s = {0}; coop_room_snap(n, &s); uint32_t ip = 0; int rc = pn_mp_local_kick_target(&s, node, &ip); return rc ? rc : (int)coop_ldn_reject(n, ip); }
static int local_hosts(coop_node *n, const char *spec) { if (!n) return -1; PnLocalHostList l = {0}; const char *nm[PN_LOCAL_HOSTS_MAX]; int k = pn_mp_local_parse_hosts(spec, &l); for (int i = 0; i < k; i++) nm[i] = l.names[i]; return coop_disc_set(n, nm, l.ips, l.ports, k); }
size_t nxhost_peanuts_local_room(char *out, size_t cap) { return local_room(dm_coop_node_made(), out, cap); } int nxhost_peanuts_local_kick(int node) { return local_kick(dm_coop_node_made(), node); } int nxhost_peanuts_local_hosts(const char *spec) { return local_hosts(dm_coop_node_made(), spec); }
static int checks, failures; static char room[1024];
#define CHECK(c, what) do { checks++; if (!(c)) { failures++; fprintf(stderr, "FAIL: %s\n", what); } } while (0)
static void quiet(void *u, const char *l) { (void)u; (void)l; }
static const char *R(coop_node *n) { local_room(n, room, sizeof room); return room; }
static int has(const char *line) { char want[128]; snprintf(want, sizeof want, "%s\n", line); return strstr(room, want) != NULL; }
static const char *name_of(const char *in, size_t n) { static char out[33]; pn_mp_local_clean_name(out, (const uint8_t *)in, n); return out; }

int main(void) {
    // names: one field of a line, at most 32 bytes, never cut inside a UTF-8 sequence
    CHECK(!strcmp(name_of("Mario", 32), "Mario"), "a plain name");
    CHECK(!strcmp(name_of("a\tb\nc\x7f" "d", 32), "a b c d"), "control characters, the line's tab and newline among them, as spaces");
    CHECK(!strcmp(name_of("ab\0cd", 32), "ab"), "cut at the first NUL");
    CHECK(!strcmp(name_of("Zo\xc3\xab \xe3\x81\x82 \xf0\x9f\x98\x80", 32), "Zo\xc3\xab \xe3\x81\x82 \xf0\x9f\x98\x80"), "two, three and four byte sequences kept");
    CHECK(strlen(name_of("0123456789012345678901234567890123", 32)) == 32, "at most 32 bytes");
    CHECK(!strcmp(name_of("012345678901234567890123456789\xe3\x81", 32), "012345678901234567890123456789"), "a sequence the field cut off is dropped");
    CHECK(!strcmp(name_of("ab\xe3\x81\0zz", 32), "ab"), "and one the NUL cut off");
    CHECK(!strcmp(name_of("a\xff" "b\x80" "c\xc0\xaf" "d\xed\xa0\x80" "e\xf4\x90\x80\x80", 32), "a?b?c??d???e????"), "bytes that are not UTF-8 as '?' (stray, overlong, surrogate, past U+10FFFF)");
    CHECK(!strcmp(name_of("x\xe3\x81y", 32), "x??y"), "a sequence broken off inside the name as '?'");

    // the JNI's UTF-16 (pn_local_utf16)
    uint16_t u[16];
    CHECK(pn_local_utf16("a\xc3\xab\xe3\x81\x82\xf0\x9f\x98\x80", u, 16) == 5 && u[0] == 'a' && u[1] == 0xEB && u[2] == 0x3042 && u[3] == 0xD83D && u[4] == 0xDE00,
          "one, two, three and four byte sequences; a pair for the last");
    CHECK(pn_local_utf16("\x80" "a\xe3\x81" "b\xed\xa0\x80\xf8", u, 16) == 6 && u[0] == 0xFFFD && u[1] == 'a' && u[2] == 0xFFFD && u[3] == 'b' && u[4] == 0xFFFD &&
          u[5] == 0xFFFD, "a stray byte, a cut-off sequence, a surrogate and a lead byte past U+10FFFF as U+FFFD");
    CHECK(pn_local_utf16("ab\xf0\x9f\x98\x80", u, 3) == 2, "a pair that does not fit is left out whole");

    // the co-op log lines without the devices' own addresses (pn_local_ipv4_at, host_os/coop.rs's on_log)
    char lm[160];
#define MASKED(in) ({ const char *s_ = (in); size_t k_ = 0; for (const char *p_ = s_; *p_ && k_ + 6 < sizeof lm;) { size_t n_ = pn_local_ipv4_at(s_, p_);         if (n_) { memcpy(lm + k_, "<lan>", 5); k_ += 5; p_ += n_; } else lm[k_++] = *p_++; } lm[k_] = 0; lm; })
    char a1[64], a2[64], a3[64];
    snprintf(a1, sizeof a1, "mp: joining %d.%d.%d.%d:47600", 192, 168, 1, 20);
    snprintf(a2, sizeof a2, "host link up: %d.%d.%d.%d:47600; relay %d.%d.%d.%d", 10, 0, 0, 2, 203, 0, 113, 5);
    snprintf(a3, sizeof a3, "said %d.%d.%d.%d.", 172, 16, 0, 1);
    CHECK(!strcmp(MASKED(a1), "mp: joining <lan>:47600"), "a LAN address goes, its port stays");
    CHECK(!strcmp(MASKED(a2), "host link up: <lan>:47600; relay <lan>"), "every device address in a line, public ones too");
    CHECK(!strcmp(MASKED(a3), "said <lan>."), "the sentence's full stop after an address stays");
    CHECK(!strcmp(MASKED("node 1 joins as 169.254.61.2; on 127.0.0.1:47600 and 0.0.0.0"), "node 1 joins as 169.254.61.2; on 127.0.0.1:47600 and 0.0.0.0"),
          "the room's virtual addresses, loopback and 0.0.0.0 stay");
    CHECK(!strcmp(MASKED("build 4.0.1, 1.2.3.4.5, v1.2.3.4, 256.1.1.1, 1.2.3.4567"), "build 4.0.1, 1.2.3.4.5, v1.2.3.4, 256.1.1.1, 1.2.3.4567"),
          "versions, five parts, after a letter, a part over 255 or over three digits stay");
#undef MASKED

    // no node: nothing, and no kick
    CHECK(local_room(NULL, room, sizeof room) == 0 && !room[0], "no co-op node: \"\"");
    CHECK(local_kick(NULL, 1) == (int)COOP_LDN_DEVICE_DISABLED, "no co-op node: no kick");
    CHECK(nxhost_peanuts_local_room(room, sizeof room) == 0 && !room[0] && nxhost_peanuts_local_kick(1) == (int)COOP_LDN_DEVICE_DISABLED, "the entry points without DM_COOP");

    char err[320] = "";
    coop_cfg h, s;
    assert(coop_cfg_parse(&h, "host:47697", "11111111111111112222222222222222", err, sizeof err) > 0);
    assert(coop_cfg_parse(&s, "join:127.0.0.1:47697", "33333333333333334444444444444444", err, sizeof err) > 0);
    h.discovery = s.discovery = 0; h.hooks.log = s.hooks.log = quiet;
    coop_node *H = coop_create(&h), *S = coop_create(&s);
    assert(H && S);
    R(H); CHECK(!strcmp(room, "v=1\nrole=host\nphase=none\nport=0\nmax=0\ncount=0\nself=-1\n"), "a host before the game hosts");
    R(S); CHECK(has("role=station") && has("phase=none") && has("self=-1"), "a station before it joins");

    // the rooms the app found (local_hosts, coop_disc_set): a name, a LAN address and a port per line; each set replaces the last
    char app_hosts[256];
    snprintf(app_hosts, sizeof app_hosts, "Peanuts-a\t%d.%d.%d.%d\t47600\nPeanuts-b\t%d.%d.%d.%d\t47601\n\t%d.%d.%d.%d\t1\nPeanuts-c\t%d.%d.%d.%d\t47600\n"
             "Peanuts-d\t%d.%d.%d.%d\t0\nPeanuts-e\t%d.%d.%d.%d\t47600x\nPeanuts-f\t1.2.3\t47600", 192, 168, 1, 20, 10, 0, 0, 7, 10, 0, 0, 8, 8, 8, 8, 8,
             10, 0, 0, 9, 10, 0, 0, 9);
    CHECK(local_hosts(NULL, app_hosts) == -1 && nxhost_peanuts_local_hosts(app_hosts) == -1, "no co-op node: no hosts");
    CHECK(local_hosts(S, app_hosts) == 2, "two hosts kept: no name, a public address, port 0, a port with letters and a short address left out");
    CHECK(S->disc.e[0].used && !strcmp(S->disc.e[0].name, "Peanuts-a") && S->disc.e[0].ip == 0xC0A80114u && S->disc.e[0].port == 47600 &&
          S->disc.e[0].naddrs == 1 && S->disc.e[0].addrs[0] == 0xC0A80114u && !S->disc.e[0].has_txt, "the first host as DNS-SD would have app_hosts it, without a TXT");
    CHECK(S->disc.e[1].used && S->disc.e[1].ip == 0x0A000007u && S->disc.e[1].port == 47601 && !S->disc.e[2].used, "the second, and nothing after it");
    char one_host[64];
    snprintf(one_host, sizeof one_host, "Peanuts-b\t%d.%d.%d.%d\t47601", 10, 0, 0, 7);
    CHECK(local_hosts(S, one_host) == 1 && !strcmp(S->disc.e[0].name, "Peanuts-b") && !S->disc.e[1].used, "a new set replaces the last");
    CHECK(local_hosts(S, "") == 0 && !S->disc.e[0].used, "an empty set forgets them");

    uint8_t netcfg[0x20] = {0}, sec[0x44] = {0}, uh[0x30] = {0}, us[0x30] = {0};
    netcfg[0x10] = 1; netcfg[0x12] = 8; netcfg[0x14] = 1;          // channel, NodeCountMax 8, LocalCommunicationVersion 1
    sec[0] = 1; sec[2] = 9; memcpy(sec + 4, "local-key", 9);         // security mode, passphrase size and passphrase
    memcpy(uh, "Host\tone", 8); memcpy(us, "Station", 7);            // UserConfig.userName
    assert(coop_ldn_initialize(H) == 0 && coop_ldn_open_ap(H) == 0 && coop_ldn_create_network(H, netcfg, sec, uh) == 0);
    uint32_t iph = 0, ips = 0, mask = 0; coop_ldn_ipv4(H, &iph, &mask);
    char line[96];
    R(H); snprintf(line, sizeof line, "node=0\t169.254.%u.1\tHost one", iph >> 8 & 0xFF);
    CHECK(has("role=host") && has("phase=open") && has("port=47697") && has("max=8") && has("count=1") && has("self=0") && has(line), "the host's open room");
    uint64_t gen = H->info_gen, seen = H->info_seen;
    for (int i = 0; i < 3; i++) R(H);
    CHECK(H->info_gen == gen && H->info_seen == seen && seen != gen, "reading the room does not mark the NetworkInfo as read by the game (a held ACCEPT stays held)");

    assert(coop_ldn_initialize(S) == 0 && coop_ldn_open_station(S) == 0);
    static uint8_t found_info[0x480 * 2]; int found = 0; uint8_t filter[0x60] = {0};
    CHECK(coop_ldn_scan(S, found_info, &found, 2, filter, 0) == 0 && found == 1, "the station finds the host");
    CHECK(coop_ldn_connect(S, found_info, sec, us, 1, 0) == 0 && coop_ldn_state(S) == COOP_LS_STATION_CONNECTED, "the station joins");
    coop_ldn_ipv4(S, &ips, &mask);
    R(H); snprintf(line, sizeof line, "node=1\t169.254.%u.2\tStation", ips >> 8 & 0xFF);
    CHECK(has("count=2") && has(line), "the host lists the station");
    R(S); CHECK(has("role=station") && has("phase=joined") && has("port=0") && has("max=8") && has("count=2") && has("self=1") && has(line), "the station's room");

    CHECK(local_room(H, room, 10) == 4 && !strcmp(room, "v=1\n"), "a short buffer gets whole lines only");
    CHECK(local_kick(S, 1) == (int)COOP_LDN_INVALID_STATE, "a station cannot kick");
    CHECK(local_kick(H, 0) == (int)COOP_LDN_INVALID_ARGUMENT && local_kick(H, 8) == (int)COOP_LDN_INVALID_ARGUMENT && local_kick(H, -1) == (int)COOP_LDN_INVALID_ARGUMENT, "node 0 and nodes out of range are refused");
    CHECK(local_kick(H, 3) == (int)COOP_LDN_INVALID_ARGUMENT, "a node that is not connected is refused");
    uint8_t smac[6]; memcpy(smac, H->info + 0x50 + 0x18 + 0x40 + 4, 6);
    CHECK(local_kick(H, 1) == 0, "the host removes node 1");
    for (int i = 0; i < 50 && coop_ldn_state(S) == COOP_LS_STATION_CONNECTED; i++) usleep(100000);
    R(S); CHECK(!strcmp(room, "v=1\nrole=station\nphase=left\nreason=5\nport=0\nmax=0\ncount=0\nself=-1\n"), "the station left, rejected (reason 5)");
    R(H); CHECK(has("count=1") && !strstr(room, "node=1"), "the host's room without it");
    // Private network (known session) and accept filter
    uint8_t sp[32]; for (int i = 0; i < 32; i++) sp[i] = (uint8_t)(0xA0 + i);
    assert(coop_ldn_destroy_network(H) == 0 && coop_ldn_create_network_private(H, netcfg, sec, sp, uh, 0, NULL) == 0);
    uint8_t got[32]; coop_ldn_security_parameter(H, got);
    CHECK(!memcmp(got, sp, 32), "CreateNetworkPrivate keeps the session and data it was given");
    CHECK(coop_ldn_create_network_private(H, netcfg, sec, NULL, uh, 0, NULL) == COOP_LDN_INVALID_ARGUMENT, "no SecurityParameter: refused");
    uint8_t other[6] = {0x02, 1, 2, 3, 4, 5};
    assert(coop_ldn_set_accept_policy(H, 3) == 0 && coop_ldn_add_accept_filter(H, other) == 0);
    uint8_t wrong[32]; memcpy(wrong, sp, 32); wrong[20] ^= 1;
    CHECK(coop_ldn_connect_private(S, netcfg, sec, wrong, us, 1, 0) == COOP_LDN_CONNECT_NOT_FOUND, "ConnectPrivate: another session is not found");
    CHECK(coop_ldn_connect_private(S, netcfg, sec, sp, us, 1, 0) == COOP_LDN_CONNECT_REJECTED, "WhiteList without the station: refused");
    assert(coop_ldn_add_accept_filter(H, smac) == 0);
    CHECK(coop_ldn_connect_private(S, netcfg, sec, sp, us, 1, 0) == 0 && coop_ldn_state(S) == COOP_LS_STATION_CONNECTED, "WhiteList with the station (its device, any node): joins");
    coop_ldn_ipv4(S, &ips, &mask); coop_ldn_ipv4(H, &iph, &mask);

    // The datagram sockets: connect (default destination, only the peer's datagrams), getpeername, FIONREAD / FIONBIO, fcntl's O_NONBLOCK 0x800
    int hs = coop_vnet_socket(H, 2, 2, 17), hs2 = coop_vnet_socket(H, 2, 2, 17), ss = coop_vnet_socket(S, 2, 2, 17);
    assert(hs >= COOP_FD_BASE && hs2 >= COOP_FD_BASE && ss >= COOP_FD_BASE);
    uint8_t sa[16] = {16, 2, 0x13, 0x88}, peer[16] = {0}; uint32_t pl = sizeof peer;   // port 5000
    assert(coop_vnet_bind(H, hs, sa, 16) == 0);
    CHECK(coop_vnet_getpeername(S, ss, peer, &pl) == -57, "getpeername before connect: ENOTCONN");
    CHECK(coop_vnet_sendto(S, ss, "x", 1, 0, NULL, 0) == -39, "send without an address before connect: EDESTADDRREQ");
    sa[4] = (uint8_t)(iph >> 24); sa[5] = (uint8_t)(iph >> 16); sa[6] = (uint8_t)(iph >> 8); sa[7] = (uint8_t)iph;
    CHECK(coop_vnet_connect(S, ss, sa, 16) == 0, "connect to the host's 5000");
    pl = sizeof peer;
    CHECK(coop_vnet_getpeername(S, ss, peer, &pl) == 0 && !memcmp(peer + 2, sa + 2, 6), "getpeername: the host's address and port");
    CHECK(coop_vnet_sendto(S, ss, "hello", 5, 0, NULL, 0) == 5, "send without an address goes to the connected peer");
    int32_t avail = 0;
    for (int i = 0; i < 50 && avail == 0; i++) { coop_vnet_ioctl(H, hs, 0x4004667Fu, &avail); if (!avail) usleep(100000); }
    CHECK(avail == 5, "FIONREAD: the next datagram's size");
    char buf[16]; uint8_t from[16]; uint32_t fl = sizeof from;
    CHECK(coop_vnet_recvfrom(H, hs, buf, sizeof buf, 0, from, &fl) == 5 && !memcmp(buf, "hello", 5), "the host gets it");
    CHECK(coop_vnet_ioctl(H, hs, 0x12345678u, &avail) == -25, "another ioctl: ENOTTY");
    CHECK(coop_vnet_fcntl(H, hs, 4, 0x800) == 0 && coop_vnet_fcntl(H, hs, 3, 0) == (2 | 0x800), "F_SETFL 0x800 makes it non-blocking; F_GETFL says so");
    CHECK(coop_vnet_recvfrom(H, hs, buf, sizeof buf, 0, NULL, NULL) == -COOP_EAGAIN, "and a read with nothing there does not wait");
    CHECK(coop_vnet_fcntl(H, hs, 4, 2) == 0 && coop_vnet_fcntl(H, hs, 3, 0) == 2, "F_SETFL without it: blocking again");
    CHECK(coop_vnet_fcntl(H, hs, 4, 2 | 4) == 0 && coop_vnet_fcntl(H, hs, 3, 0) == (2 | 4) && coop_vnet_fcntl(H, hs, 4, 2) == 0,
          "FreeBSD's 4 works too, and F_GETFL answers the bit the game used");
    int32_t on = 1; CHECK(coop_vnet_ioctl(H, hs, 0x8004667Eu, &on) == 0 && coop_vnet_fcntl(H, hs, 3, 0) == (2 | 0x800), "FIONBIO 1: non-blocking");
    uint32_t sl = sizeof from; assert(coop_vnet_getsockname(S, ss, from, &sl) == 0);   // the station's port
    uint8_t to_s[16] = {16, 2, from[2], from[3]}; to_s[4] = (uint8_t)(ips >> 24); to_s[5] = (uint8_t)(ips >> 16); to_s[6] = (uint8_t)(ips >> 8); to_s[7] = (uint8_t)ips;
    CHECK(coop_vnet_sendto(H, hs2, "nope", 4, 0, to_s, 16) == 4 && coop_vnet_sendto(H, hs, "yes", 3, 0, to_s, 16) == 3, "the host sends from another port, then from 5000");
    long r = -COOP_EAGAIN;
    coop_vnet_fcntl(S, ss, 4, 0x800);
    for (int i = 0; i < 50 && r == -COOP_EAGAIN; i++) { r = (long)coop_vnet_recvfrom(S, ss, buf, sizeof buf, 0, NULL, NULL); if (r == -COOP_EAGAIN) usleep(100000); }
    CHECK(r == 3 && !memcmp(buf, "yes", 3), "a connected socket gets only its peer's datagram");
    CHECK(coop_vnet_recvfrom(S, ss, buf, sizeof buf, 0, NULL, NULL) == -COOP_EAGAIN, "the other port's was dropped");
    uint32_t bl = 4, bufsz = 0;
    CHECK(coop_vnet_getsockopt(S, ss, 0xffff, 0x1002, &bufsz, &bl) == 0 && bufsz == 0x10000, "SO_RCVBUF answers a size");
    int64_t tv[2] = {0, 200000}; uint32_t tl = sizeof tv;   // SO_RCVTIMEO 200 ms
    coop_vnet_fcntl(S, ss, 4, 2);
    CHECK(coop_vnet_setsockopt(S, ss, 0xffff, 0x1006, tv, 16) == 0 && coop_vnet_getsockopt(S, ss, 0xffff, 0x1006, tv, &tl) == 0 && tv[0] == 0 && tv[1] == 200000,
          "SO_RCVTIMEO set and read back");
    struct timespec t0, t1; clock_gettime(CLOCK_MONOTONIC, &t0);
    long rr = (long)coop_vnet_recvfrom(S, ss, buf, sizeof buf, 0, NULL, NULL);
    clock_gettime(CLOCK_MONOTONIC, &t1);
    long ms = (t1.tv_sec - t0.tv_sec) * 1000 + (t1.tv_nsec - t0.tv_nsec) / 1000000;
    CHECK(rr == -COOP_EAGAIN && ms >= 150 && ms < 2000, "a blocking read with SO_RCVTIMEO ends with EAGAIN after it");
    CHECK(coop_vnet_sendto(H, hs, "longer", 6, 0, to_s, 16) == 6, "the host sends 6 bytes");
    rr = -COOP_EAGAIN;
    for (int i = 0; i < 50 && rr == -COOP_EAGAIN; i++) rr = (long)coop_vnet_recvfrom(S, ss, buf, 2, 0x10, NULL, NULL);   // MSG_TRUNC, a 2-byte buffer
    CHECK(rr == 6 && !memcmp(buf, "lo", 2), "MSG_TRUNC: the full length, the copy cut to the buffer");
    // A datagram too big for one unfragmented UDP packet (Mario Kart 8 Deluxe sends up to 1,460 bytes) rides the control link, both ways; small ones stay on UDP
    for (int i = 0; i < 50 && !S->udp_ok; i++) usleep(100000);
    CHECK(S->udp_ok, "the station's UDP path is up");
    static uint8_t big[1460], got_big[1600];
    for (size_t i = 0; i < sizeof big; i++) big[i] = (uint8_t)(i * 7 + 3);
    uint64_t s_udp = S->st_udp_tx, s_tcp = S->st_tcp_tx, h_udp = H->st_udp_tx, h_tcp = H->st_tcp_tx;
    uint8_t to_h[16] = {16, 2, 0x13, 0x88}; to_h[4] = (uint8_t)(iph >> 24); to_h[5] = (uint8_t)(iph >> 16); to_h[6] = (uint8_t)(iph >> 8); to_h[7] = (uint8_t)iph;
    CHECK(coop_vnet_sendto(S, ss, big, sizeof big, 0, to_h, 16) == (int64_t)sizeof big, "the station sends 1460 bytes");
    rr = -COOP_EAGAIN;
    for (int i = 0; i < 50 && rr == -COOP_EAGAIN; i++) { rr = (long)coop_vnet_recvfrom(H, hs, got_big, sizeof got_big, 0, NULL, NULL); if (rr == -COOP_EAGAIN) usleep(100000); }
    CHECK(rr == (long)sizeof big && !memcmp(got_big, big, sizeof big), "the host gets all 1460 bytes");
    CHECK(coop_vnet_sendto(H, hs, big, sizeof big, 0, to_s, 16) == (int64_t)sizeof big, "the host sends 1460 bytes");
    rr = -COOP_EAGAIN;
    for (int i = 0; i < 50 && rr == -COOP_EAGAIN; i++) { rr = (long)coop_vnet_recvfrom(S, ss, got_big, sizeof got_big, 0, NULL, NULL); if (rr == -COOP_EAGAIN) usleep(100000); }
    CHECK(rr == (long)sizeof big && !memcmp(got_big, big, sizeof big), "the station gets all 1460 bytes");
    CHECK(S->st_tcp_tx == s_tcp + 1 && S->st_udp_tx == s_udp && H->st_tcp_tx == h_tcp + 1 && H->st_udp_tx == h_udp, "both went over the control link, not UDP");
    CHECK(coop_vnet_sendto(S, ss, big, 1172, 0, to_h, 16) == 1172 && S->st_udp_tx == s_udp + 1, "1172 bytes (1200 with the header) still go over UDP");
    for (int i = 0; i < 50 && coop_vnet_recvfrom(H, hs, got_big, sizeof got_big, 0, NULL, NULL) == -COOP_EAGAIN; i++) usleep(100000);
    uint8_t unspec[16] = {16, 0};
    CHECK(coop_vnet_connect(S, ss, unspec, 16) == 0 && coop_vnet_sendto(S, ss, "x", 1, 0, NULL, 0) == -39, "AF_UNSPEC: no destination any more");
    coop_vnet_close(H, hs); coop_vnet_close(H, hs2); coop_vnet_close(S, ss);
    coop_ldn_disconnect(S);
    for (int i = 0; i < 30 && strstr(R(H), "count=2"); i++) usleep(100000);
    assert(coop_ldn_set_accept_policy(H, 2) == 0);
    CHECK(coop_ldn_connect_private(S, netcfg, sec, sp, us, 1, 0) == COOP_LDN_CONNECT_REJECTED, "BlackList with the station: refused");
    coop_ldn_finalize(S); coop_ldn_finalize(H); coop_destroy(S); coop_destroy(H);

    // an auto node (a ready start): "looking=1" from the game's first OpenStation, between its scans too, until it hosts or finalizes
    coop_cfg a;
    assert(coop_cfg_parse(&a, "auto:47698", "55555555555555556666666666666666", err, sizeof err) > 0);
    a.discovery = 0; a.hooks.log = quiet;
    coop_node *A = coop_create(&a);
    assert(A && coop_ldn_initialize(A) == 0);
    R(A); CHECK(!strstr(room, "looking="), "initialized: not looking yet");
    assert(coop_ldn_open_station(A) == 0);
    R(A); CHECK(has("looking=1") && has("role=station"), "the station looks");
    assert(coop_ldn_close_station(A) == 0);
    R(A); CHECK(has("looking=1") && has("role=host"), "after CloseStation (between scans) it still looks");
    assert(coop_ldn_open_ap(A) == 0);
    R(A); CHECK(!strstr(room, "looking="), "OpenAccessPoint: it hosts, it does not look");
    assert(coop_ldn_close_ap(A) == 0 && coop_ldn_open_station(A) == 0);
    R(A); CHECK(has("looking=1"), "looking again");
    coop_ldn_finalize(A);
    R(A); CHECK(!strstr(room, "looking="), "finalized: not looking");
    coop_destroy(A);
    printf("Peanuts Local room: %d checks, %d failed\n", checks, failures);
    return failures != 0;
}
