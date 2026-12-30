// SPDX-License-Identifier: GPL-3.0-only
// The hooks of online play (crates/rt-multiplayer/src/online/host) for C tests, as a game's modules get them: from the pnforce table by the name they import (pn_force_lookup),
// with PN_ONLINE=1 and an account in the environment. Under the names they had in C.
#pragma once
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
void *pn_force_lookup(const char *name);
static void *online_hook(const char *name) {
    void *f = pn_force_lookup(name);
    if (!f) { fprintf(stderr, "%s is not an online hook\n", name); abort(); }
    return f;
}
#define ONLINE(ret, cname, mangled, params, args) static inline __attribute__((unused)) ret cname params { return ((ret (*) params)online_hook(mangled)) args; }
typedef struct { int32_t fd; int16_t events, revents; } g_pollfd;
ONLINE(void, pn_nifm_LocalMode, "_ZN2nn4nifm19SetLocalNetworkModeEb", (unsigned on), (on))
ONLINE(int, pn_sk_Socket, "_ZN2nn6socket6SocketEiii", (int d, int t, int p), (d, t, p))
ONLINE(int, pn_sk_Close, "_ZN2nn6socket5CloseEi", (int s), (s))
ONLINE(int, pn_sk_Listen, "_ZN2nn6socket6ListenEii", (int s, int b), (s, b))
ONLINE(int, pn_sk_Shutdown, "_ZN2nn6socket8ShutdownEii", (int s, int h), (s, h))
ONLINE(int, pn_sk_Poll, "_ZN2nn6socket4PollEP6pollfdmi", (void *f, uint64_t n, int t), (f, n, t))
ONLINE(int, pn_sk_Select, "_ZN2nn6socket6SelectEiP6fd_setS2_S2_P7timeval", (int n, uint64_t *r, uint64_t *w, uint64_t *e, const int64_t *t), (n, r, w, e, t))
ONLINE(int, pn_sk_Errno, "_ZN2nn6socket12GetLastErrnoEv", (void), ())
ONLINE(int, pn_sk2_Bind, "_ZN2nn6socket4BindEiPKNS0_8SockAddrEj", (int s, const void *a, unsigned n), (s, a, n))
ONLINE(int, pn_sk2_Connect, "_ZN2nn6socket7ConnectEiPKNS0_8SockAddrEj", (int s, const void *a, unsigned n), (s, a, n))
ONLINE(int, pn_sk2_Accept, "_ZN2nn6socket6AcceptEiPNS0_8SockAddrEPj", (int s, void *a, unsigned *n), (s, a, n))
ONLINE(int, pn_sk2_GetPeerName, "_ZN2nn6socket11GetPeerNameEiPNS0_8SockAddrEPj", (int s, void *a, unsigned *n), (s, a, n))
ONLINE(int, pn_sk2_GetSockName, "_ZN2nn6socket11GetSockNameEiPNS0_8SockAddrEPj", (int s, void *a, unsigned *n), (s, a, n))
ONLINE(int, pn_sk2_GetSockOpt, "_ZN2nn6socket10GetSockOptEiNS0_5LevelENS0_6OptionEPvPj", (int s, int l, int o, void *v, unsigned *n), (s, l, o, v, n))
ONLINE(int, pn_sk2_SetSockOpt, "_ZN2nn6socket10SetSockOptEiNS0_5LevelENS0_6OptionEPKvj", (int s, int l, int o, const void *v, unsigned n), (s, l, o, v, n))
ONLINE(int, pn_sk2_Fcntl, "_ZN2nn6socket5FcntlEiNS0_12FcntlCommandEz", (int s, int c, long a), (s, c, a))
ONLINE(long, pn_sk2_Recv, "_ZN2nn6socket4RecvEiPvmNS0_7MsgFlagE", (int s, void *b, unsigned long n, int f), (s, b, n, f))
ONLINE(long, pn_sk2_Send, "_ZN2nn6socket4SendEiPKvmNS0_7MsgFlagE", (int s, const void *b, unsigned long n, int f), (s, b, n, f))
ONLINE(long, pn_sk2_RecvFrom, "_ZN2nn6socket8RecvFromEiPvmNS0_7MsgFlagEPNS0_8SockAddrEPj", (int s, void *b, unsigned long n, int f, void *a, unsigned *al), (s, b, n, f, a, al))
ONLINE(long, pn_sk2_SendTo, "_ZN2nn6socket6SendToEiPKvmNS0_7MsgFlagEPKNS0_8SockAddrEj", (int s, const void *b, unsigned long n, int f, const void *a, unsigned al), (s, b, n, f, a, al))
ONLINE(int, pn_csk_Socket, "nnsocketSocket", (int d, int t, int p), (d, t, p))
ONLINE(int, pn_csk_Close, "nnsocketClose", (int s), (s))
ONLINE(long, pn_csk_Send, "nnsocketSend", (int s, const void *b, unsigned long n, int f), (s, b, n, f))
ONLINE(int, pn_csk_Errno, "nnsocketGetLastErrno", (void), ())
// nn::ssl. What the ssl service answers: R_OK, and 123 with its own number
#define SSL_RES(d) ((uint32_t)(123u | ((d) << 9)))
enum { R_NO_SOCKET = 123 | 103 << 9, R_INVALID_SOCKET = 123 | 106 << 9, R_WOULD_BLOCK = 123 | 204 << 9, R_INTERNAL = 123 | 999 << 9 };
enum { EV_READ = 1, EV_WRITE = 2, EV_EXCEPT = 4 };
ONLINE(uint32_t, ctx_create, "nnsslContextCreate", (const void *s, int v), (s, v))
ONLINE(uint32_t, ctx_destroy, "nnsslContextDestroy", (const void *s), (s))
ONLINE(uint32_t, cn_create, "nnsslConnectionCreate", (const void *s, const void *x), (s, x))
ONLINE(uint32_t, cn_destroy, "nnsslConnectionDestroy", (const void *s), (s))
ONLINE(uint32_t, cn_socket, "nnsslConnectionSetSocketDescriptor", (const void *s, int fd), (s, fd))
ONLINE(uint32_t, cn_host, "nnsslConnectionSetHostName", (const void *s, const char *h, unsigned n), (s, h, n))
ONLINE(uint32_t, cn_iomode, "nnsslConnectionSetIoMode", (const void *s, int m), (s, m))
ONLINE(uint32_t, cn_option, "nnsslConnectionSetOption", (const void *s, int o, unsigned on), (s, o, on))
ONLINE(uint32_t, cn_handshake, "nnsslConnectionDoHandshakeWithCertBuffer", (const void *s, uint32_t *sz, uint32_t *n), (s, sz, n))
ONLINE(uint32_t, cn_certbuf, "nnsslConnectionSetServerCertBuffer", (const void *s, char *b, unsigned n), (s, b, n))
ONLINE(uint32_t, cn_certdetail, "nnsslConnectionGetServerCertDetail", (const void *s, void *o, const char *b, unsigned i), (s, o, b, i))
ONLINE(uint32_t, cn_set_alpn, "nnsslConnectionSetNextAlpnProto", (const void *s, const uint8_t *w, unsigned n), (s, w, n))
ONLINE(uint32_t, cn_get_alpn, "nnsslConnectionGetNextAlpnProto", (const void *s, uint32_t *st, uint8_t *o, uint32_t *l, unsigned cap), (s, st, o, l, cap))
ONLINE(uint32_t, cn_read, "nnsslConnectionRead", (const void *s, char *b, int *o, unsigned n), (s, b, o, n))
ONLINE(uint32_t, cn_write, "nnsslConnectionWrite", (const void *s, const char *b, int *o, unsigned n), (s, b, o, n))
ONLINE(uint32_t, cn_peek, "nnsslConnectionPeek", (const void *s, char *b, int *o, unsigned n), (s, b, o, n))
ONLINE(uint32_t, cn_pending, "nnsslConnectionPending", (const void *s, int *o), (s, o))
ONLINE(uint32_t, cn_poll, "nnsslConnectionPoll", (const void *s, uint32_t *o, const uint32_t *i, unsigned ms), (s, o, i, ms))
ONLINE(uint32_t, cn_verify_err, "nnsslConnectionGetVerifyCertError", (const void *s, uint32_t *o), (s, o))
ONLINE(uint32_t, cn_last, "_ZN2nn3ssl10Connection12GetLastErrorEPNS_6ResultE", (const void *s, uint32_t *o), (s, o))
size_t pn_online_state(char *out, size_t cap);
