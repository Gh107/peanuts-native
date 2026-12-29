// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-horizon/src/coop_ldn.rs against the C it was ported from (old_coop_ldn.h): the same outputs,
// error messages, truncation, and in-place sanitization across every function and edge case.
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "old_coop_ldn.h"
#include "pn_multiplayer.h"

_Static_assert(sizeof(PnCoopCfgParsed) == sizeof(old_coop_cfg_parsed), "PnCoopCfgParsed size");
_Static_assert(offsetof(PnCoopCfgParsed, role) == offsetof(old_coop_cfg_parsed, role), "role offset");
_Static_assert(offsetof(PnCoopCfgParsed, scope) == offsetof(old_coop_cfg_parsed, scope), "scope offset");
_Static_assert(offsetof(PnCoopCfgParsed, addr) == offsetof(old_coop_cfg_parsed, addr), "addr offset");
_Static_assert(offsetof(PnCoopCfgParsed, port) == offsetof(old_coop_cfg_parsed, port), "port offset");
_Static_assert(offsetof(PnCoopCfgParsed, discovery) == offsetof(old_coop_cfg_parsed, discovery), "discovery offset");
_Static_assert(offsetof(PnCoopCfgParsed, uid) == offsetof(old_coop_cfg_parsed, uid), "uid offset");
_Static_assert(offsetof(PnCoopCfgParsed, platform) == offsetof(old_coop_cfg_parsed, platform), "platform offset");
_Static_assert(offsetof(PnCoopCfgParsed, auth) == offsetof(old_coop_cfg_parsed, auth), "auth offset");
_Static_assert(offsetof(PnCoopCfgParsed, room) == offsetof(old_coop_cfg_parsed, room), "room offset");
_Static_assert(offsetof(PnCoopCfgParsed, room_new) == offsetof(old_coop_cfg_parsed, room_new), "room_new offset");
_Static_assert(offsetof(PnCoopCfgParsed, relay_ip) == offsetof(old_coop_cfg_parsed, relay_ip), "relay_ip offset");
_Static_assert(offsetof(PnCoopCfgParsed, relay_port) == offsetof(old_coop_cfg_parsed, relay_port), "relay_port offset");

_Static_assert(sizeof(PnCoopLdnNode) == sizeof(old_coop_ldn_node), "PnCoopLdnNode size");
_Static_assert(offsetof(PnCoopLdnNode, node) == offsetof(old_coop_ldn_node, node), "node offset");
_Static_assert(offsetof(PnCoopLdnNode, platform) == offsetof(old_coop_ldn_node, platform), "platform offset");
_Static_assert(offsetof(PnCoopLdnNode, lcv) == offsetof(old_coop_ldn_node, lcv), "lcv offset");
_Static_assert(offsetof(PnCoopLdnNode, uid) == offsetof(old_coop_ldn_node, uid), "uid offset");
_Static_assert(offsetof(PnCoopLdnNode, user) == offsetof(old_coop_ldn_node, user), "user offset");

_Static_assert(sizeof(PnCoopLdnHostInput) == sizeof(old_coop_ldn_host_input), "PnCoopLdnHostInput size");
_Static_assert(offsetof(PnCoopLdnHostInput, netcfg) == offsetof(old_coop_ldn_host_input, netcfg), "netcfg offset");
_Static_assert(offsetof(PnCoopLdnHostInput, session) == offsetof(old_coop_ldn_host_input, session), "session offset");
_Static_assert(offsetof(PnCoopLdnHostInput, server_random) == offsetof(old_coop_ldn_host_input, server_random), "server_random offset");
_Static_assert(offsetof(PnCoopLdnHostInput, adv) == offsetof(old_coop_ldn_host_input, adv), "adv offset");
_Static_assert(offsetof(PnCoopLdnHostInput, advn) == offsetof(old_coop_ldn_host_input, advn), "advn offset");
_Static_assert(offsetof(PnCoopLdnHostInput, sec_mode) == offsetof(old_coop_ldn_host_input, sec_mode), "sec_mode offset");
_Static_assert(offsetof(PnCoopLdnHostInput, policy) == offsetof(old_coop_ldn_host_input, policy), "policy offset");
_Static_assert(offsetof(PnCoopLdnHostInput, subnet) == offsetof(old_coop_ldn_host_input, subnet), "subnet offset");
_Static_assert(offsetof(PnCoopLdnHostInput, challenge) == offsetof(old_coop_ldn_host_input, challenge), "challenge offset");
_Static_assert(offsetof(PnCoopLdnHostInput, nodes) == offsetof(old_coop_ldn_host_input, nodes), "nodes offset");
_Static_assert(offsetof(PnCoopLdnHostInput, node_count) == offsetof(old_coop_ldn_host_input, node_count), "node_count offset");

static uint64_t rs = 0x123456789abcdef0ull;
static uint64_t rnd(void) { rs ^= rs << 13; rs ^= rs >> 7; rs ^= rs << 17; return rs >> 7; }
static void fill(void *p, size_t n) { for (size_t i = 0; i < n; i++) ((uint8_t *)p)[i] = (uint8_t)rnd(); }

static long nf, n_checks;
#define CHECK(c, ...) do { n_checks++; if (!(c) && nf++ < 12) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static uint32_t ip4(unsigned a, unsigned b, unsigned c, unsigned d) {
    return (a << 24) | (b << 16) | (c << 8) | d;
}

static uint8_t dice[16];
static void random16(void *p, size_t n) { CHECK(n == 16, "random n=%zu", n); memcpy(p, dice, 16); }

static void test_addresses(void) {
    static const uint32_t fixed[] = {
        0x00000000u, 0x00010203u, 0xFFFFFFFFu, 0xE0000001u, 0xEFFFFFFFu, 0xF0000001u,
        0x7F000001u, 0x7FFFFFFFu, 0x0A000001u, 0x0AFFFFFFu, 0xAC100001u, 0xAC1FFFFEu,
        0xAC0FFFFFu, 0xAC200001u, 0xC0A80001u, 0xC0A8FFFEu, 0xC0A70001u, 0xA9FE0001u,
        0xA9FEFFFEu, 0x64400001u, 0x647FFFFEu, 0x643FFFFFu, 0x64800001u, 0x19010203u,
        0x1A010203u, 0x08080808u, 0x01010101u,
    };
    for (size_t i = 0; i < sizeof fixed / sizeof fixed[0]; i++) {
        uint32_t ip = fixed[i];
        CHECK(old_coop_addr4_class(ip) == pn_coop_ldn_addr4_class(ip), "addr4_class %#x", ip);
        CHECK(!strcmp(old_coop_addr4_vpn(ip), pn_coop_ldn_addr4_vpn(ip)), "addr4_vpn %#x", ip);
    }
    for (int i = 0; i < 20000; i++) {
        uint32_t ip = (uint32_t)rnd();
        CHECK(old_coop_addr4_class(ip) == pn_coop_ldn_addr4_class(ip), "rand addr4_class %#x", ip);
        CHECK(!strcmp(old_coop_addr4_vpn(ip), pn_coop_ldn_addr4_vpn(ip)), "rand addr4_vpn %#x", ip);
    }

    CHECK(old_coop_addr6_class(NULL) == pn_coop_ldn_addr6_class(NULL), "addr6 NULL");
    uint8_t a6[16];
    memset(a6, 0, 16);
    CHECK(old_coop_addr6_class(a6) == pn_coop_ldn_addr6_class(a6), "addr6 zero");
    a6[15] = 1;
    CHECK(old_coop_addr6_class(a6) == pn_coop_ldn_addr6_class(a6), "addr6 loopback");
    a6[0] = 0xFF;
    CHECK(old_coop_addr6_class(a6) == pn_coop_ldn_addr6_class(a6), "addr6 multicast");
    for (unsigned b0 = 0xFC; b0 <= 0xFF; b0++) {
        memset(a6, 0, 16); a6[0] = (uint8_t)b0; a6[1] = 0x80;
        CHECK(old_coop_addr6_class(a6) == pn_coop_ldn_addr6_class(a6), "addr6 prefix %#x", b0);
        a6[1] = 0xC0;
        CHECK(old_coop_addr6_class(a6) == pn_coop_ldn_addr6_class(a6), "addr6 prefix2 %#x", b0);
    }
    for (size_t i = 0; i < sizeof fixed / sizeof fixed[0]; i++) {
        memset(a6, 0, 16); a6[10] = 0xFF; a6[11] = 0xFF;
        a6[12] = (uint8_t)(fixed[i] >> 24); a6[13] = (uint8_t)(fixed[i] >> 16);
        a6[14] = (uint8_t)(fixed[i] >> 8); a6[15] = (uint8_t)fixed[i];
        CHECK(old_coop_addr6_class(a6) == pn_coop_ldn_addr6_class(a6), "addr6 v4map %#x", fixed[i]);
    }
    for (int i = 0; i < 4000; i++) {
        fill(a6, 16);
        CHECK(old_coop_addr6_class(a6) == pn_coop_ldn_addr6_class(a6), "rand addr6 %d", i);
    }
    for (int scope = -1; scope <= 4; scope++) {
        for (int cls = -1; cls <= 6; cls++) {
            CHECK(old_coop_addr_allowed(scope, cls) == pn_coop_ldn_addr_allowed(scope, cls), "allowed %d,%d", scope, cls);
        }
    }
}

static void test_hash_mac_name_uid(void) {
    uint8_t sec[0x44];
    for (int len = 0; len <= 70; len++) {
        fill(sec, sizeof sec);
        old_ldn_put16(sec + 2, (uint16_t)len);
        CHECK(old_sec_config_hash(sec) == pn_coop_ldn_sec_config_hash(sec), "sec_hash len %d", len);
    }
    fill(sec, sizeof sec); old_ldn_put16(sec + 2, 0xFFFF);
    CHECK(old_sec_config_hash(sec) == pn_coop_ldn_sec_config_hash(sec), "sec_hash 0xFFFF");

    for (int i = 0; i < 1000; i++) {
        uint8_t uid[16], ma[6], mb[6];
        fill(uid, 16);
        uint32_t sub = OLD_VIP_PREFIX | ((uint32_t)(rnd() & 0xFF) << 8);
        int node = (int)(rnd() % 10) - 1;
        memset(ma, 0x55, 6); memset(mb, 0x55, 6);
        old_node_mac(sub, uid, node, ma);
        pn_coop_ldn_node_mac(sub, uid, node, mb);
        CHECK(!memcmp(ma, mb, 6), "node_mac %d", i);
    }

    for (int i = 0; i < 2000; i++) {
        uint8_t raw[64];
        fill(raw, sizeof raw);
        if (rnd() % 3 == 0) raw[rnd() % 40] = 0;
        size_t n = rnd() % 48;
        char a[64], b[64];
        memset(a, 0x55, sizeof a); memset(b, 0x55, sizeof b);
        old_cldn_name(a, raw, n);
        pn_coop_ldn_name(b, raw, n);
        CHECK(!memcmp(a, b, sizeof a), "cldn_name %d n=%zu", i, n);
    }
    {
        uint8_t all[256];
        for (int i = 0; i < 255; i++) all[i] = (uint8_t)(i + 1);
        all[255] = 0;
        char a[260], b[260];
        memset(a, 0x55, sizeof a); memset(b, 0x55, sizeof b);
        old_cldn_name(a, all, 256); pn_coop_ldn_name(b, all, 256);
        CHECK(!memcmp(a, b, sizeof a), "cldn_name all bytes");
    }

    static const char *uids[] = {
        NULL, "", "00000000000000000000000000000000", "0123456789abcdefFEDCBA9876543210",
        "00000000000000000000000000000001", "10000000000000000000000000000000",
        "0123456789abcdef0123456789abcde", "0123456789abcdef0123456789abcdef0",
        "0123456789abcdef0123456789abcdeg", "0123456789abcdef0123456789abcde/",
        "0123456789abcdef0123456789abcde:", "0123456789abcdef0123456789abcde@",
    };
    for (size_t i = 0; i < sizeof uids / sizeof uids[0]; i++) {
        uint8_t a[16], b[16];
        memset(a, 0x55, 16); memset(b, 0x55, 16);
        int ra = old_parse_uid(uids[i], a), rb = pn_coop_ldn_parse_uid(uids[i], b);
        CHECK(ra == rb && !memcmp(a, b, 16), "parse_uid case %zu: C %d R %d", i, ra, rb);
    }
}

static void check_cfg(const char *coop, const char *uid, const char *inet, const char *room, const char *relay, size_t errn) {
    old_coop_cfg_parsed oc;
    PnCoopCfgParsed rc;
    char oe[320], re[320];
    memset(&oc, 0x55, sizeof oc); memset(&rc, 0x55, sizeof rc);
    memset(oe, 0x55, sizeof oe); memset(re, 0x55, sizeof re);
    fill(dice, sizeof dice);
    int oret = old_coop_cfg_parse_ex(&oc, coop, uid, inet, room, relay, random16, errn ? oe : NULL, errn);
    int rret = pn_coop_ldn_cfg_parse(&rc, coop, uid, inet, room, relay, random16, errn ? re : NULL, errn);
    CHECK(oret == rret, "cfg_parse ret C=%d R=%d coop=%s", oret, rret, coop ? coop : "(null)");
    CHECK(oc.role == rc.role && oc.scope == rc.scope && oc.addr == rc.addr && oc.port == rc.port &&
          oc.discovery == rc.discovery && !memcmp(oc.uid, rc.uid, 16) && oc.platform == rc.platform &&
          oc.auth == rc.auth && !memcmp(oc.room, rc.room, 17) && oc.room_new == rc.room_new &&
          oc.relay_ip == rc.relay_ip && oc.relay_port == rc.relay_port,
          "cfg_parse fields mismatch coop=%s", coop ? coop : "(null)");
    CHECK(!memcmp(oe, re, sizeof oe), "cfg_parse err mismatch coop=%s C='%.64s' R='%.64s'", coop ? coop : "(null)", oe, re);
}

static void test_cfg_parse(void) {
    char j_priv1[48], j_priv2[48], j_priv3[48], j_ll[48], j_pub[48], j_radmin[48], j_hamachi[48], j_ts[48];
    char j_inv0[48], j_invb[48], j_invm[48], r_pub[48], r_bad[48], r_priv[48];
    snprintf(j_priv1, sizeof j_priv1, "join:%u.%u.%u.%u", 192u, 168u, 1u, 20u);
    snprintf(j_priv2, sizeof j_priv2, "join:%u.%u.%u.%u:47777", 10u, 20u, 30u, 40u);
    snprintf(j_priv3, sizeof j_priv3, "join:%u.%u.%u.%u:1", 172u, 20u, 0u, 5u);
    snprintf(j_ll, sizeof j_ll, "join:%u.%u.%u.%u:65535", 169u, 254u, 7u, 8u);
    snprintf(j_pub, sizeof j_pub, "join:%u.%u.%u.%u", 8u, 8u, 8u, 8u);
    snprintf(j_radmin, sizeof j_radmin, "join:%u.%u.%u.%u", 26u, 1u, 2u, 3u);
    snprintf(j_hamachi, sizeof j_hamachi, "join:%u.%u.%u.%u", 25u, 1u, 2u, 3u);
    snprintf(j_ts, sizeof j_ts, "join:%u.%u.%u.%u", 100u, 100u, 1u, 2u);
    snprintf(j_inv0, sizeof j_inv0, "join:%u.%u.%u.%u", 0u, 0u, 0u, 0u);
    snprintf(j_invb, sizeof j_invb, "join:%u.%u.%u.%u", 255u, 255u, 255u, 255u);
    snprintf(j_invm, sizeof j_invm, "join:%u.%u.%u.%u", 224u, 0u, 0u, 1u);
    snprintf(r_pub, sizeof r_pub, "%u.%u.%u.%u:47611", 8u, 8u, 4u, 4u);
    snprintf(r_bad, sizeof r_bad, "%u.%u.%u.%u", 224u, 0u, 0u, 1u);
    snprintf(r_priv, sizeof r_priv, "%u.%u.%u.%u", 192u, 168u, 2u, 1u);

    const char *modes[] = {
        NULL, "", "off", "0", "auto", "auto:1", "auto:47600", "auto:65535", "auto:0", "auto:65536", "auto:abc", "auto:",
        "host:0", "host:47600", "host:65535", "host:65536", "host:", "host:x",
        "join:localhost", "join:localhost:1234", "join:localhost:0", "join:127.0.0.1", "join:127.0.0.1:47601",
        j_priv1, j_priv2, j_priv3, j_ll, j_pub, j_radmin, j_hamachi, j_ts, j_inv0, j_invb, j_invm,
        "join:1.2.3", "join:1.2.3.4.", "join:1.2.3.256", "join:0001.2.3.4", "join:1.2.3.4:0", "join:1.2.3.4:65536",
        "join:1.2.3.4:", "bogus", "bad\x80\xffmode",
    };
    const char *uids[] = { NULL, "", "0123456789abcdefFEDCBA9876543210", "00000000000000000000000000000000", "short", "bad\xfeuid" };
    const char *inets[] = { NULL, "", "0", "off", "1", "on", "yes", "bad\x80" };
    const char *rooms[] = { NULL, "", "ABCD-EFGH-JKMN-PQRS", "abcd efgh jkmn pqrs", "bad-room", "1234" };
    const char *relays[] = { NULL, "", "127.0.0.1", r_pub, r_bad, r_priv, "1.2.3.4:0", "1.2.3.4:70000", "bad:relay" };

    size_t err_sizes[] = { 0, 1, 2, 16, 40, 256 };
    for (size_t i = 0; i < sizeof modes / sizeof modes[0]; i++) {
        check_cfg(modes[i], NULL, NULL, NULL, NULL, 256);
        check_cfg(modes[i], uids[i % 6], inets[i % 8], rooms[i % 6], relays[i % 9], err_sizes[i % 6]);
    }
    for (size_t i = 0; i < sizeof inets / sizeof inets[0]; i++) {
        for (size_t j = 0; j < sizeof rooms / sizeof rooms[0]; j++) {
            check_cfg("auto", NULL, inets[i], rooms[j], NULL, 256);
            check_cfg(j_pub, NULL, inets[i], rooms[j], NULL, 256);
            check_cfg("host:0", NULL, inets[i], rooms[j], r_pub, 256);
        }
    }
    for (size_t i = 0; i < sizeof relays / sizeof relays[0]; i++) {
        check_cfg("auto", NULL, "1", "ABCD-EFGH-JKMN-PQRS", relays[i], 256);
        check_cfg("auto", NULL, "1", NULL, relays[i], 256);
        check_cfg(j_priv1, NULL, "1", "ABCD-EFGH-JKMN-PQRS", relays[i], 256);
    }
    for (size_t i = 0; i < sizeof err_sizes / sizeof err_sizes[0]; i++) {
        check_cfg(j_radmin, NULL, "0", NULL, NULL, err_sizes[i]);
        check_cfg("bad\x80\xffmode", NULL, NULL, NULL, NULL, err_sizes[i]);
    }
}

static void build_valid_info(uint8_t out[OLD_LDN_NETINFO], int node_count, uint16_t channel, uint16_t advn) {
    uint8_t netcfg[0x20], session[16], srv[16], adv[OLD_LDN_ADV_MAX + 32];
    fill(netcfg, sizeof netcfg);
    fill(session, sizeof session);
    fill(srv, sizeof srv);
    fill(adv, sizeof adv);
    old_ldn_put16(netcfg + 0x10, channel);
    netcfg[0x12] = (uint8_t)(node_count > 0 && node_count <= OLD_LDN_NODES ? node_count : OLD_LDN_NODES);

    old_coop_ldn_node onodes[OLD_LDN_NODES];
    PnCoopLdnNode rnodes[OLD_LDN_NODES];
    for (int i = 0; i < node_count; i++) {
        onodes[i].node = i;
        onodes[i].platform = (uint8_t)(rnd() & 3);
        onodes[i].lcv = (uint16_t)rnd();
        fill(onodes[i].uid, 16);
        fill(onodes[i].user, 0x30);
        onodes[i].user[0x1F] = 0;
        memcpy(&rnodes[i], &onodes[i], sizeof rnodes[i]);
    }
    uint32_t subnet = OLD_VIP_PREFIX | ((uint32_t)(1 + rnd() % 254) << 8);
    uint64_t challenge = rnd();
    uint16_t sec_mode = (uint16_t)rnd();
    int policy = (int)(rnd() % 4);

    old_coop_ldn_host_input oi = { netcfg, session, srv, adv, advn, sec_mode, policy, subnet, challenge, onodes, (size_t)node_count };
    PnCoopLdnHostInput ri = { netcfg, session, srv, adv, advn, sec_mode, policy, subnet, challenge, rnodes, (size_t)node_count };

    uint8_t ob[OLD_LDN_NETINFO], rb[OLD_LDN_NETINFO];
    memset(ob, 0xAA, sizeof ob); memset(rb, 0x55, sizeof rb);
    old_cldn_host_rebuild(&oi, ob);
    pn_coop_ldn_host_rebuild(&ri, rb);
    CHECK(!memcmp(ob, rb, OLD_LDN_NETINFO), "host_rebuild n=%d ch=%u advn=%u", node_count, channel, advn);
    memcpy(out, rb, OLD_LDN_NETINFO);
}

static void check_sane(const uint8_t src[OLD_LDN_NETINFO], size_t wn) {
    uint8_t a[OLD_LDN_NETINFO], b[OLD_LDN_NETINFO];
    char wa[160], wb[160];
    memcpy(a, src, OLD_LDN_NETINFO); memcpy(b, src, OLD_LDN_NETINFO);
    memset(wa, 0x55, sizeof wa); memset(wb, 0x55, sizeof wb);
    int ra = old_cldn_info_sane(a, wn ? wa : NULL, wn);
    int rb = pn_coop_ldn_info_sane(b, wn ? wb : NULL, wn);
    CHECK(ra == rb && !memcmp(a, b, OLD_LDN_NETINFO) && !memcmp(wa, wb, sizeof wa),
          "info_sane C=%d('%.64s') R=%d('%.64s') wn=%zu", ra, wa, rb, wb, wn);
}

static void test_host_rebuild_and_sane(void) {
    uint8_t info[OLD_LDN_NETINFO];
    for (int n = 1; n <= OLD_LDN_NODES; n++) {
        build_valid_info(info, n, 0, 0);
        check_sane(info, 128);
        build_valid_info(info, n, 6, (uint16_t)(n * 40));
        check_sane(info, 128);
    }
    // Over-sized advn clamped to 0x180
    build_valid_info(info, 3, 11, 0x220);
    check_sane(info, 128);

    // Sparse node IDs + out-of-range node IDs skipped
    {
        uint8_t netcfg[0x20] = {0}, session[16] = {1}, srv[16] = {2}, adv[8] = {3};
        netcfg[0x12] = 8;
        old_coop_ldn_node on[4]; PnCoopLdnNode rn[4];
        memset(on, 0, sizeof on);
        on[0].node = 0; on[1].node = 5; on[2].node = -1; on[3].node = 8;
        memcpy(rn, on, sizeof rn);
        old_coop_ldn_host_input oi = { netcfg, session, srv, adv, 8, 1, 2, OLD_VIP_PREFIX | (5 << 8), 99, on, 4 };
        PnCoopLdnHostInput ri = { netcfg, session, srv, adv, 8, 1, 2, OLD_VIP_PREFIX | (5 << 8), 99, rn, 4 };
        uint8_t ob[OLD_LDN_NETINFO], rb[OLD_LDN_NETINFO];
        old_cldn_host_rebuild(&oi, ob); pn_coop_ldn_host_rebuild(&ri, rb);
        CHECK(!memcmp(ob, rb, OLD_LDN_NETINFO), "host_rebuild sparse + oob");
        check_sane(rb, 128);
    }

    // Dirty unused slots and trailing advertise bytes must be zeroed identically
    build_valid_info(info, 2, 1, 12);
    memset(info + 0x50 + 0x18 + 0x40 * 3, 0xEE, 0x40);
    info[0x50 + 0x18 + 0x40 * 3 + 0xB] = 0;
    memset(info + 0x50 + 0x21C + 12, 0xCC, OLD_LDN_ADV_MAX - 12);
    check_sane(info, 128);

    // Every rejection branch + truncation sizes
    size_t wns[] = { 0, 1, 8, 128 };
    for (size_t wi = 0; wi < 4; wi++) {
        uint8_t bad[OLD_LDN_NETINFO];
        build_valid_info(info, 3, 1, 16);

        memcpy(bad, info, sizeof bad); bad[0x26] = 33; check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); bad[0x4B] = 1; check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); bad[0x50 + 0x16] = 0; check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); bad[0x50 + 0x16] = 9; check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); bad[0x50 + 0x17] = 0; check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); bad[0x50 + 0x17] = 4; check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); old_ldn_put16(bad + 0x50 + 0x21A, OLD_LDN_ADV_MAX + 1); check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); old_ldn_put32(bad + 0x50 + 0x18, ip4(127, 0, 0, 1)); check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); old_ldn_put32(bad + 0x50 + 0x18, OLD_VIP_PREFIX | 1); check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); old_ldn_put32(bad + 0x50 + 0x18, OLD_VIP_PREFIX | (255u << 8) | 1); check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); old_ldn_put32(bad + 0x50 + 0x18, OLD_VIP_PREFIX | (5u << 8) | 2); check_sane(bad, wns[wi]);

        // Mid-loop rejection after a disconnected slot with garbage bytes (verifies exact partial zeroing order!)
        memcpy(bad, info, sizeof bad);
        memset(bad + 0x50 + 0x18 + 0x40 * 1, 0xAB, 0x40);
        bad[0x50 + 0x18 + 0x40 * 1 + 0xB] = 0;
        bad[0x50 + 0x18 + 0x40 * 2 + 0xB] = 2;
        check_sane(bad, wns[wi]);

        memcpy(bad, info, sizeof bad); bad[0x50 + 0x18 + 0x40 * 2 + 0xA] = 7; check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); old_ldn_put32(bad + 0x50 + 0x18 + 0x40 * 2, OLD_VIP_PREFIX | 99); check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); memset(bad + 0x50 + 0x18 + 0x40 * 1 + 0xC, 'X', 33); check_sane(bad, wns[wi]);
        memcpy(bad, info, sizeof bad); bad[0x50 + 0x17] = 2; check_sane(bad, wns[wi]);
        // Host slot disconnected while another node is connected (NodeCount=1, listed=1, !l[0x18+0xB])
        memcpy(bad, info, sizeof bad);
        bad[0x50 + 0x18 + 0xB] = 0;
        bad[0x50 + 0x18 + 0x40 * 2 + 0xB] = 0;
        bad[0x50 + 0x17] = 1;
        check_sane(bad, wns[wi]);
    }

    for (int i = 0; i < 1000; i++) {
        fill(info, OLD_LDN_NETINFO);
        check_sane(info, 128);
    }
}

static void test_filter_match(void) {
    uint8_t info[OLD_LDN_NETINFO], flt[0x60];
    build_valid_info(info, 3, 1, 16);

    for (uint32_t mask = 0; mask <= 0x3F; mask++) {
        memset(flt, 0, sizeof flt);
        memcpy(flt, info, 8);
        memcpy(flt + 0xA, info + 0xA, 2);
        memcpy(flt + 0x10, info + 0x10, 16);
        old_ldn_put32(flt + 0x20, 3);
        memcpy(flt + 0x24, info + 0x20, 6);
        flt[0x2A] = info[0x26];
        memcpy(flt + 0x2B, info + 0x27, 32);
        old_ldn_put32(flt + 0x5C, mask);

        CHECK(old_filter_match(info, flt, 0) == pn_coop_ldn_filter_match(info, flt, 0), "filter match mask=%#x", mask);
        uint64_t lcid = old_ldn_get64(info);
        old_ldn_put64(flt, ~0ull);
        CHECK(old_filter_match(info, flt, lcid) == pn_coop_ldn_filter_match(info, flt, lcid), "filter ~0 match mask=%#x", mask);
        CHECK(old_filter_match(info, flt, lcid ^ 1) == pn_coop_ldn_filter_match(info, flt, lcid ^ 1), "filter ~0 mismatch mask=%#x", mask);
        CHECK(old_filter_match(info, flt, 0) == pn_coop_ldn_filter_match(info, flt, 0), "filter ~0 lcid=0 mask=%#x", mask);

        // Mutate each field one by one
        old_ldn_put64(flt, lcid ^ 1);
        CHECK(old_filter_match(info, flt, 0) == pn_coop_ldn_filter_match(info, flt, 0), "mut lcid mask=%#x", mask);
        old_ldn_put64(flt, lcid);

        flt[0x15] ^= 1; CHECK(old_filter_match(info, flt, 0) == pn_coop_ldn_filter_match(info, flt, 0), "mut sess mask=%#x", mask); flt[0x15] ^= 1;
        old_ldn_put32(flt + 0x20, 1); CHECK(old_filter_match(info, flt, 0) == pn_coop_ldn_filter_match(info, flt, 0), "mut type mask=%#x", mask); old_ldn_put32(flt + 0x20, 3);
        flt[0x27] ^= 1; CHECK(old_filter_match(info, flt, 0) == pn_coop_ldn_filter_match(info, flt, 0), "mut bssid mask=%#x", mask); flt[0x27] ^= 1;
        flt[0x2A] ^= 1; CHECK(old_filter_match(info, flt, 0) == pn_coop_ldn_filter_match(info, flt, 0), "mut ssidlen mask=%#x", mask); flt[0x2A] ^= 1;
        flt[0x30] ^= 1; CHECK(old_filter_match(info, flt, 0) == pn_coop_ldn_filter_match(info, flt, 0), "mut ssid mask=%#x", mask); flt[0x30] ^= 1;
        flt[0xA] ^= 1; CHECK(old_filter_match(info, flt, 0) == pn_coop_ldn_filter_match(info, flt, 0), "mut scene mask=%#x", mask); flt[0xA] ^= 1;
    }

    // Ssid length > 33 clamped to 33
    info[0x26] = 50; flt[0x2A] = 50; old_ldn_put32(flt + 0x5C, 0x10);
    memcpy(flt + 0x2B, info + 0x27, 33);
    CHECK(old_filter_match(info, flt, 0) == pn_coop_ldn_filter_match(info, flt, 0), "ssid > 33 clamp");

    for (int i = 0; i < 4000; i++) {
        fill(info, OLD_LDN_NETINFO);
        fill(flt, 0x60);
        if (rnd() % 4 == 0) old_ldn_put64(flt, ~0ull);
        uint64_t lcid = rnd() % 3 ? rnd() : 0;
        CHECK(old_filter_match(info, flt, lcid) == pn_coop_ldn_filter_match(info, flt, lcid), "rand filter %d", i);
    }
}

int main(void) {
    test_addresses();
    test_hash_mac_name_uid();
    test_cfg_parse();
    test_host_rebuild_and_sane();
    test_filter_match();
    printf("coop ldn: %ld checks, %ld failures\n", n_checks, nf);
    return nf != 0;
}
