// SPDX-License-Identifier: GPL-3.0-only
// crates/rt-multiplayer/src/online/net.rs against the C it was ported from (old_online_net.h): identical FNV-1a hash,
// DNS redirect classification and cache, IPv4 log redaction, guest sockaddr_in conversion, Linux socket option
// mapping, fcntl/MSG_DONTWAIT/SOCK_NONBLOCK flag translation, timeval-to-ms conversions, and 1024-bit fd_set helpers.
#include <fcntl.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include "old_online_net.h"
#include "pn_multiplayer.h"

_Static_assert(sizeof(old_onet_sockaddr_in) == 16 &&
               offsetof(old_onet_sockaddr_in, len) == 0 &&
               offsetof(old_onet_sockaddr_in, family) == 1 &&
               offsetof(old_onet_sockaddr_in, port) == 2 &&
               offsetof(old_onet_sockaddr_in, addr) == 4 &&
               offsetof(old_onet_sockaddr_in, zero) == 8,
               "old_onet_sockaddr_in matches FreeBSD 16-byte sockaddr_in");
_Static_assert(sizeof(PnOnetRedirectEntry) == sizeof(old_onet_red_ent) &&
               offsetof(PnOnetRedirectEntry, addr) == offsetof(old_onet_red_ent, addr) &&
               offsetof(PnOnetRedirectEntry, host) == offsetof(old_onet_red_ent, host),
               "PnOnetRedirectEntry layout matches old_onet_red_ent");
_Static_assert(sizeof(PnOnetRedirectCache) == sizeof(old_onet_red_cache) &&
               offsetof(PnOnetRedirectCache, count) == offsetof(old_onet_red_cache, count) &&
               offsetof(PnOnetRedirectCache, entries) == offsetof(old_onet_red_cache, entries),
               "PnOnetRedirectCache layout matches old_onet_red_cache");
_Static_assert((int)O_ACCMODE == (int)OLD_ONET_O_ACCMODE, "O_ACCMODE matches 3");
_Static_assert(POLLIN == 0x0001 && POLLPRI == 0x0002 && POLLOUT == 0x0004 && POLLERR == 0x0008 && POLLHUP == 0x0010,
               "POLL* constants match Rust");

#if defined(__linux__) && (defined(__x86_64__) || defined(__aarch64__))
_Static_assert((int)SOL_SOCKET == (int)OLD_LINUX_SOL_SOCKET &&
               (int)SO_REUSEADDR == (int)OLD_LINUX_SO_REUSEADDR &&
               (int)SO_TYPE == (int)OLD_LINUX_SO_TYPE &&
               (int)SO_ERROR == (int)OLD_LINUX_SO_ERROR &&
               (int)SO_BROADCAST == (int)OLD_LINUX_SO_BROADCAST &&
               (int)SO_SNDBUF == (int)OLD_LINUX_SO_SNDBUF &&
               (int)SO_RCVBUF == (int)OLD_LINUX_SO_RCVBUF &&
               (int)SO_KEEPALIVE == (int)OLD_LINUX_SO_KEEPALIVE &&
               (int)SO_OOBINLINE == (int)OLD_LINUX_SO_OOBINLINE &&
               (int)SO_LINGER == (int)OLD_LINUX_SO_LINGER &&
               (int)SO_REUSEPORT == (int)OLD_LINUX_SO_REUSEPORT &&
               (int)SO_RCVLOWAT == (int)OLD_LINUX_SO_RCVLOWAT &&
               (int)SO_SNDLOWAT == (int)OLD_LINUX_SO_SNDLOWAT &&
               (int)SO_RCVTIMEO == (int)OLD_LINUX_SO_RCVTIMEO &&
               (int)SO_SNDTIMEO == (int)OLD_LINUX_SO_SNDTIMEO,
               "Linux SOL_SOCKET/SO_* constants match");
_Static_assert((int)IPPROTO_IP == (int)OLD_LINUX_IPPROTO_IP &&
               (int)IP_TOS == (int)OLD_LINUX_IP_TOS &&
               (int)IP_TTL == (int)OLD_LINUX_IP_TTL &&
               (int)IP_HDRINCL == (int)OLD_LINUX_IP_HDRINCL &&
               (int)IP_MULTICAST_IF == (int)OLD_LINUX_IP_MULTICAST_IF &&
               (int)IP_MULTICAST_TTL == (int)OLD_LINUX_IP_MULTICAST_TTL &&
               (int)IP_MULTICAST_LOOP == (int)OLD_LINUX_IP_MULTICAST_LOOP &&
               (int)IP_ADD_MEMBERSHIP == (int)OLD_LINUX_IP_ADD_MEMBERSHIP &&
               (int)IP_DROP_MEMBERSHIP == (int)OLD_LINUX_IP_DROP_MEMBERSHIP,
               "Linux IPPROTO_IP/IP_* constants match");
_Static_assert((int)IPPROTO_TCP == (int)OLD_LINUX_IPPROTO_TCP &&
               (int)TCP_NODELAY == (int)OLD_LINUX_TCP_NODELAY &&
               (int)TCP_MAXSEG == (int)OLD_LINUX_TCP_MAXSEG &&
               (int)TCP_KEEPIDLE == (int)OLD_LINUX_TCP_KEEPIDLE &&
               (int)TCP_KEEPINTVL == (int)OLD_LINUX_TCP_KEEPINTVL &&
               (int)TCP_KEEPCNT == (int)OLD_LINUX_TCP_KEEPCNT,
               "Linux IPPROTO_TCP/TCP_* constants match");
_Static_assert((int)MSG_DONTWAIT == (int)OLD_ONET_LINUX_MSG_DONTWAIT, "Linux MSG_DONTWAIT matches 0x40");
#endif

static uint64_t rs = 0xD1B54A32D192ED03ull;
static uint64_t rnd(void) {
    rs ^= rs << 13;
    rs ^= rs >> 7;
    rs ^= rs << 17;
    return rs;
}

static long nf;
static long hash_cnt, redir_cnt, cache_cnt, logip_cnt, sa_cnt, opt_cnt, flags_cnt, tv_cnt, fdset_cnt;
#define CHECK(c, ...) do { if (!(c) && nf++ < 16) { printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static void test_hash(void) {
    static const char *const fixed[] = {
        "", "a", "foobar", "nnsocketSocket",
        "_ZN2nn6socket6SocketEiii",
        "_ZN2nn4nifm18IsNetworkAvailableEv",
        "_ZN2nn6socket11GetAddrInfoEPKcS2_PKNS0_8AddrInfoEPPS3_",
        "\x80\xff\x01\x7f"
    };
    for (size_t i = 0; i < sizeof fixed / sizeof fixed[0]; i++) {
        uint32_t a = old_onet_hash(fixed[i]);
        uint32_t b = pn_mp_onet_hash(fixed[i]);
        CHECK(a == b, "hash fixed[%zu]: C=%#x Rust=%#x", i, a, b);
        hash_cnt++;
    }
    for (int r = 0; r < 2000; r++) {
        char buf[128];
        size_t len = (size_t)(rnd() % 120);
        for (size_t i = 0; i < len; i++) {
            uint8_t byte = (uint8_t)(1 + (rnd() % 255));
            buf[i] = (char)byte;
        }
        buf[len] = 0;
        uint32_t a = old_onet_hash(buf);
        uint32_t b = pn_mp_onet_hash(buf);
        CHECK(a == b, "hash rand len=%zu: C=%#x Rust=%#x", len, a, b);
        hash_cnt++;
    }
    CHECK(pn_mp_onet_hash(NULL) == 2166136261u, "hash NULL returns offset basis");
}

static void test_redirect_and_cache(void) {
    static const char *const hosts[] = {
        NULL, "", "nintendo.net", "NINTENDO.NET", "api.nintendo.net", "notnintendo.net",
        ".nintendo.net", "nintendo.net.", "nintendo.com", "sub.nintendo.com",
        "conntest.nintendowifi.net", "nintendo.co.jp", "auth.demonware.net",
        "nncs2-lp1.n.n.srv.nintendo.net", "NNCS2-LP1.N.N.SRV.NINTENDO.NET",
        "nncs2-.n.n.srv.nintendo.net", "nncs1-lp1.n.n.srv.nintendo.net",
        "nncs2-lp1.n.n.srv.nintendo.com", "api.custom-game.invalid",
        "custom-game.invalid", "notcustom-game.invalid", "exact.test.invalid",
        "EXACT.TEST.INVALID", "sub.exact.test.invalid", "example.com"
    };
    static const char *const servers[] = {NULL, "", "198.51.100.10", "srv.example.invalid"};
    static const char *const nats[] = {NULL, "", "203.0.113.20"};
    static const char *const sfxs[] = {NULL, "", ".custom-game.invalid, extra.invalid"};
    static const char *const exacts[] = {NULL, "", "exact.test.invalid"};

    for (size_t ih = 0; ih < sizeof hosts / sizeof hosts[0]; ih++) {
        for (size_t is = 0; is < sizeof servers / sizeof servers[0]; is++) {
            for (size_t in = 0; in < sizeof nats / sizeof nats[0]; in++) {
                for (size_t ix = 0; ix < sizeof sfxs / sizeof sfxs[0]; ix++) {
                    for (size_t ie = 0; ie < sizeof exacts / sizeof exacts[0]; ie++) {
                        int a = old_onet_redirect_of(hosts[ih], servers[is], nats[in], sfxs[ix], exacts[ie]);
                        int b = (int)pn_mp_onet_redirect(hosts[ih], servers[is], nats[in], sfxs[ix], exacts[ie]);
                        CHECK(a == b, "redirect host=%s s=%s n=%s: C=%d Rust=%d",
                              hosts[ih] ? hosts[ih] : "(null)",
                              servers[is] ? servers[is] : "(null)",
                              nats[in] ? nats[in] : "(null)", a, b);
                        redir_cnt++;
                    }
                }
            }
        }
    }

    // Cache differential fuzz: overwrites, 32-entry cap, long hostnames, lookups
    old_onet_red_cache ca;
    PnOnetRedirectCache cb;
    memset(&ca, 0, sizeof ca);
    memset(&cb, 0, sizeof cb);
    uint32_t pool[48];
    for (int i = 0; i < 48; i++) {
        pool[i] = htonl(0xC6336400u + (uint32_t)i);
    }
    for (int step = 0; step < 500; step++) {
        uint32_t addr = pool[rnd() % 48];
        char host[200];
        size_t hlen = (step % 11 == 0) ? (130 + (size_t)(rnd() % 60)) : (size_t)(1 + (rnd() % 40));
        for (size_t i = 0; i < hlen; i++) {
            host[i] = (char)('a' + (rnd() % 26));
        }
        host[hlen] = 0;
        old_onet_remember(&ca, addr, host);
        pn_mp_onet_redirect_remember(&cb, addr, host);
        CHECK(ca.count == cb.count, "cache count step=%d: C=%u Rust=%u", step, ca.count, cb.count);

        uint32_t q = pool[rnd() % 48];
        char oa[OLD_ONET_HOST_MAX], ob[OLD_ONET_HOST_MAX];
        memset(oa, 0x55, sizeof oa);
        memset(ob, 0x55, sizeof ob);
        int ra = old_onet_lookup(&ca, q, oa, sizeof oa);
        int rb = pn_mp_onet_redirect_lookup(&cb, q, ob, sizeof ob) ? 1 : 0;
        CHECK(ra == rb, "cache lookup step=%d: C=%d Rust=%d", step, ra, rb);
        if (ra) {
            CHECK(!strcmp(oa, ob), "cache lookup str step=%d: C='%s' Rust='%s'", step, oa, ob);
        }
        cache_cnt++;
    }
}

static void test_log_ip(void) {
    static const char *const servers[] = {
        NULL, "", "198.51.100.10", "0.0.0.0", "255.255.255.255", "256.0.0.1", "198.51.100", "not.an.ip"
#ifdef __linux__
        , "198.051.100.10"
#endif
    };
    static const char *const nats[] = {
        NULL, "", "203.0.113.20", "192.0.2.5", "bad"
    };
    for (int r = 0; r < 5000; r++) {
        const char *srv = servers[rnd() % (sizeof servers / sizeof servers[0])];
        const char *nat = nats[rnd() % (sizeof nats / sizeof nats[0])];
        uint32_t addr;
        int kind = (int)(rnd() % 6);
        if (kind == 0) {
            addr = htonl(0xC633640Au);   // 198.51.100.10
        } else if (kind == 1) {
            addr = htonl(0xCB007114u);   // 203.0.113.20
        } else if (kind == 2) {
            addr = htonl(0xC0000205u);   // 192.0.2.5
        } else if (kind == 3) {
            addr = 0u;
        } else if (kind == 4) {
            addr = 0xFFFFFFFFu;
        } else {
            addr = (uint32_t)rnd();
        }
        char ba[INET_ADDRSTRLEN], bb[INET_ADDRSTRLEN];
        memset(ba, 0x33, sizeof ba);
        memset(bb, 0x33, sizeof bb);
        const char *ra = old_onet_log_ip(addr, srv, nat, ba);
        const char *rb = pn_mp_onet_log_ip(addr, srv, nat, bb, sizeof bb);
        CHECK(rb == bb && !strcmp(ra, rb), "log_ip addr=%#x srv=%s nat=%s: C='%s' Rust='%s'",
              addr, srv ? srv : "(null)", nat ? nat : "(null)", ra, rb);
        logip_cnt++;
    }
}

static void test_sockaddr(void) {
    for (int r = 0; r < 5000; r++) {
        old_onet_sockaddr_in g;
        g.len = (uint8_t)rnd();
        g.family = (rnd() % 3 == 0) ? (uint8_t)(rnd() & 0xFF) : OLD_ONET_AF_INET;
        g.port = (uint16_t)rnd();
        g.addr = (uint32_t)rnd();
        memset(g.zero, 0xEE, sizeof g.zero);
        unsigned glen = (rnd() % 4 == 0) ? (unsigned)(rnd() % 8) : (unsigned)(8 + (rnd() % 24));
        const void *ptr = (rnd() % 20 == 0) ? NULL : (const void *)&g;

        uint16_t pa = 0x1111, pb = 0x1111;
        uint32_t aa = 0x22222222u, ab = 0x22222222u;
        int ra = old_onet_sa_in(ptr, glen, &pa, &aa);
        int rb = (int)pn_mp_onet_sa_in(ptr, glen, &pb, &ab);
        CHECK(ra == rb, "sa_in glen=%u fam=%u: C=%d Rust=%d", glen, g.family, ra, rb);
        if (ra == OLD_ONET_SA_OK) {
            CHECK(pa == pb && aa == ab, "sa_in values: C=(%#x,%#x) Rust=(%#x,%#x)", pa, aa, pb, ab);
        }

        uint8_t oa[24], ob[24];
        memset(oa, 0x77, sizeof oa);
        memset(ob, 0x77, sizeof ob);
        unsigned la = (unsigned)(rnd() % 22), lb = la;
        int is_inet = (int)(rnd() % 3 != 0);
        uint16_t port = (uint16_t)rnd();
        uint32_t addr = (uint32_t)rnd();
        old_onet_sa_out(is_inet, port, addr, oa, &la);
        pn_mp_onet_sa_out(is_inet != 0, port, addr, ob, &lb);
        CHECK(la == lb && !memcmp(oa, ob, sizeof oa), "sa_out is_inet=%d len_out=(%u,%u)", is_inet, la, lb);
        sa_cnt++;
    }
}

static void test_sockopt_fcntl_flags_timeval(void) {
    // Exhaustive known levels and options + random unknowns
    static const int lvls[] = {0xffff, 0, 6, 1, 17, 41, -1};
    static const int opts[] = {
        0, 1, 2, 3, 4, 8, 9, 10, 11, 12, 13, 14,
        0x20, 0x80, 0x100, 0x200, 0x400, 0x800,
        0x1000, 0x1001, 0x1002, 0x1003, 0x1004, 0x1005, 0x1006, 0x1007, 0x1008, 0x1009, -1
    };
    for (size_t il = 0; il < sizeof lvls / sizeof lvls[0]; il++) {
        for (size_t io = 0; io < sizeof opts / sizeof opts[0]; io++) {
            int hla = -1, hoa = -1, hlb = -1, hob = -1;
            int ra = old_onet_opt_host(lvls[il], opts[io], &hla, &hoa);
            int rb = pn_mp_onet_opt_linux(lvls[il], opts[io], &hlb, &hob) ? 1 : 0;
            CHECK(ra == rb, "opt_host (%#x, %#x): C=%d Rust=%d", lvls[il], opts[io], ra, rb);
            if (ra) {
                CHECK(hla == hlb && hoa == hob, "opt_host (%#x, %#x): C=(%d,%d) Rust=(%d,%d)",
                      lvls[il], opts[io], hla, hoa, hlb, hob);
            }
            opt_cnt++;
        }
    }
    for (int r = 0; r < 2000; r++) {
        int lvl = (int)rnd();
        int opt = (int)rnd();
        int hla = -1, hoa = -1, hlb = -1, hob = -1;
        int ra = old_onet_opt_host(lvl, opt, &hla, &hoa);
        int rb = pn_mp_onet_opt_linux(lvl, opt, &hlb, &hob) ? 1 : 0;
        CHECK(ra == rb && (!ra || (hla == hlb && hoa == hob)), "opt_host rand (%#x, %#x)", lvl, opt);
        opt_cnt++;
    }

    // fcntl + SOCK_NONBLOCK + msg_host / msg_is_dontwait
    static const int cmds[] = {0, 1, 2, 3, 4, 5, -1, 99};
    static const long args[] = {0, 1, 4, 0x800, 0x804, 0x100, -1, 0x7fffffffL};
    for (size_t ic = 0; ic < sizeof cmds / sizeof cmds[0]; ic++) {
        for (size_t ia = 0; ia < sizeof args / sizeof args[0]; ia++) {
            for (int acc = 0; acc < 8; acc++) {
                for (int nb0 = 0; nb0 <= 1; nb0++) {
                    int nba = nb0;
                    int ra = old_onet_fcntl(cmds[ic], args[ia], acc, &nba);
                    PnOnetFcntlResult rb = pn_mp_onet_fcntl(cmds[ic], args[ia], acc, nb0 != 0);
                    int nbb = rb.set_nonblock ? (rb.nonblock ? 1 : 0) : nb0;
                    CHECK(ra == rb.ret && nba == nbb,
                          "fcntl cmd=%d arg=%#lx acc=%d nb0=%d: C=(%d,%d) Rust=(%d,%d)",
                          cmds[ic], args[ia], acc, nb0, ra, nba, rb.ret, nbb);
                    flags_cnt++;
                }
            }
        }
    }
    for (int r = 0; r < 2000; r++) {
        int stype = (int)rnd();
        CHECK(old_onet_sock_nb(stype) == (pn_mp_onet_sock_is_nonblock(stype) ? 1 : 0),
              "sock_nb type=%#x", stype);
        int mflags = (int)(rnd() & 0xFFFFu);
        if (rnd() % 3 == 0) {
            mflags |= 0x80;
        }
        if (rnd() % 3 == 0) {
            mflags |= 0x40;
        }
        CHECK(old_onet_msg_host(mflags) == pn_mp_onet_msg_flags_linux(mflags),
              "msg_host flags=%#x: C=%#x Rust=%#x", mflags, old_onet_msg_host(mflags), pn_mp_onet_msg_flags_linux(mflags));
        CHECK(old_onet_msg_dontwait(mflags) == (pn_mp_onet_msg_is_dontwait(mflags) ? 1 : 0),
              "msg_dontwait flags=%#x", mflags);
        flags_cnt++;
    }

    // Timevals (bounded to avoid signed overflow UB in old C)
    static const int64_t secs[] = {-10, -1, 0, 1, 5, 3600, 1000000};
    static const int64_t usecs[] = {-1000, -1, 0, 1, 500, 999, 1000, 1001, 999999, 1500000};
    for (size_t is = 0; is < sizeof secs / sizeof secs[0]; is++) {
        for (size_t iu = 0; iu < sizeof usecs / sizeof usecs[0]; iu++) {
            int64_t tv[2] = {secs[is], usecs[iu]};
            int64_t msa = -99, msb = -99;
            int ra = old_onet_sockopt_timeout_ms(tv, 16, &msa);
            int rb = pn_mp_onet_sockopt_timeout_ms(tv, 16, &msb) ? 1 : 0;
            CHECK(ra == rb && msa == msb, "sockopt_tv (%lld,%lld): C=%lld Rust=%lld",
                  (long long)tv[0], (long long)tv[1], (long long)msa, (long long)msb);
            int64_t sa = old_onet_select_timeout_ms(tv);
            int64_t sb = pn_mp_onet_select_timeout_ms(tv);
            CHECK(sa == sb, "select_tv (%lld,%lld): C=%lld Rust=%lld",
                  (long long)tv[0], (long long)tv[1], (long long)sa, (long long)sb);
            tv_cnt++;
        }
    }
    CHECK(old_onet_select_timeout_ms(NULL) == pn_mp_onet_select_timeout_ms(NULL), "select_tv NULL");
    int64_t dummy = 0;
    CHECK(!old_onet_sockopt_timeout_ms(NULL, 16, &dummy) && !pn_mp_onet_sockopt_timeout_ms(NULL, 16, &dummy), "sockopt_tv NULL");
    CHECK(!old_onet_sockopt_timeout_ms(&dummy, 8, &dummy) && !pn_mp_onet_sockopt_timeout_ms(&dummy, 8, &dummy), "sockopt_tv short");
}

static void test_fdset(void) {
    for (int r = 0; r < 2000; r++) {
        uint64_t ra[16], wa[16], ea[16], rb[16], wb[16], eb[16];
        for (int i = 0; i < 16; i++) {
            ra[i] = rb[i] = rnd();
            wa[i] = wb[i] = rnd();
            ea[i] = eb[i] = rnd();
        }
        int has_r = (int)(rnd() % 5 != 0);
        int has_w = (int)(rnd() % 5 != 0);
        int has_e = (int)(rnd() % 5 != 0);

        for (int k = 0; k < 8; k++) {
            int fd = (int)(rnd() % OLD_ONET_FD_SETSIZE);
            short eva = old_onet_fdset_events(has_r ? ra : NULL, has_w ? wa : NULL, has_e ? ea : NULL, fd);
            int16_t evb = pn_mp_onet_fdset_events(has_r ? rb : NULL, has_w ? wb : NULL, has_e ? eb : NULL, fd);
            CHECK(eva == evb, "fdset_events fd=%d: C=%#x Rust=%#x", fd, eva, evb);
        }

        int nfds = (rnd() % 10 == 0) ? (int)(rnd() % 1100) - 20 : (int)(rnd() % 1025);
        old_onet_fdset_clear(nfds, has_r ? ra : NULL, has_w ? wa : NULL, has_e ? ea : NULL);
        pn_mp_onet_fdset_clear(nfds, has_r ? rb : NULL, has_w ? wb : NULL, has_e ? eb : NULL);
        CHECK(!memcmp(ra, rb, sizeof ra) && !memcmp(wa, wb, sizeof wa) && !memcmp(ea, eb, sizeof ea),
              "fdset_clear nfds=%d", nfds);

        for (int k = 0; k < 12; k++) {
            int fd = (int)(rnd() % OLD_ONET_FD_SETSIZE);
            short ev = (short)((rnd() & 1 ? POLLIN : 0) | (rnd() & 2 ? POLLOUT : 0) | (rnd() & 4 ? POLLPRI : 0));
            short rev = (short)((rnd() & 1 ? POLLIN : 0) | (rnd() & 2 ? POLLOUT : 0) | (rnd() & 4 ? POLLPRI : 0) |
                                (rnd() & 8 ? POLLHUP : 0) | (rnd() & 16 ? POLLERR : 0));
            if (k < 4) {
                old_onet_fdset_set_events(fd, ev, has_r ? ra : NULL, has_w ? wa : NULL, has_e ? ea : NULL);
                pn_mp_onet_fdset_set_events(fd, ev, has_r ? rb : NULL, has_w ? wb : NULL, has_e ? eb : NULL);
            } else {
                int ba = old_onet_fdset_apply_revents(fd, ev, rev, has_r ? ra : NULL, has_w ? wa : NULL, has_e ? ea : NULL);
                int bb = pn_mp_onet_fdset_apply_revents(fd, ev, rev, has_r ? rb : NULL, has_w ? wb : NULL, has_e ? eb : NULL);
                CHECK(ba == bb, "fdset_apply_revents fd=%d: C=%d Rust=%d", fd, ba, bb);
            }
        }
        CHECK(!memcmp(ra, rb, sizeof ra) && !memcmp(wa, wb, sizeof wa) && !memcmp(ea, eb, sizeof ea),
              "fdset_set/apply round=%d", r);

        uint64_t or_s[16], ow_s[16], oe_s[16];
        for (int i = 0; i < 16; i++) {
            or_s[i] = rnd();
            ow_s[i] = rnd();
            oe_s[i] = rnd();
        }
        int ma = old_onet_fdset_merge(nfds, has_r ? ra : NULL, has_w ? wa : NULL, has_e ? ea : NULL, or_s, ow_s, oe_s);
        int mb = pn_mp_onet_fdset_merge(nfds, has_r ? rb : NULL, has_w ? wb : NULL, has_e ? eb : NULL, or_s, ow_s, oe_s);
        CHECK(ma == mb && !memcmp(ra, rb, sizeof ra) && !memcmp(wa, wb, sizeof wa) && !memcmp(ea, eb, sizeof ea),
              "fdset_merge nfds=%d: C=%d Rust=%d", nfds, ma, mb);
        fdset_cnt++;
    }
}

int main(void) {
    test_hash();
    test_redirect_and_cache();
    test_log_ip();
    test_sockaddr();
    test_sockopt_fcntl_flags_timeval();
    test_fdset();
    CHECK(hash_cnt >= 2000 && redir_cnt >= 2000 && cache_cnt >= 500 && logip_cnt >= 5000 &&
          sa_cnt >= 5000 && opt_cnt >= 2000 && flags_cnt >= 2000 && tv_cnt >= 70 && fdset_cnt >= 2000,
          "a case was never tried");
    printf("online net: %ld hash, %ld redirect, %ld cache, %ld log_ip, %ld sockaddr, %ld sockopt, %ld flags, %ld timeval, %ld fdset, %ld failures\n",
           hash_cnt, redir_cnt, cache_cnt, logip_cnt, sa_cnt, opt_cnt, flags_cnt, tv_cnt, fdset_cnt, nf);
    return nf != 0;
}
