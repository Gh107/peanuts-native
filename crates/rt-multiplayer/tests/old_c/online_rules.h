// SPDX-License-Identifier: GPL-3.0-only
// The rules of rt-multiplayer's online/ (net.rs, trust/tls.rs) by the C names the C of engine/peanuts/net called (archive/c-reference). The crate has these names with
// the feature old-c only.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#define PN_ONET_REDIRECT_MAX 32

#define PN_ONET_HOST_MAX 128

#define PN_ONET_FD_SETSIZE 1024

#define PN_ONET_AF_INET 2

typedef enum PnOnetRedirect {
    PnOnetRedirect_None = 0,
    PnOnetRedirect_Server = 1,
    PnOnetRedirect_Nat = 2,
} PnOnetRedirect;

typedef enum PnOnetSaStatus {
    PnOnetSaStatus_Ok = 0,
    PnOnetSaStatus_InvalidLen = 1,
    PnOnetSaStatus_UnsupportedFamily = 2,
} PnOnetSaStatus;

typedef struct PnOnetRedirectEntry {
    uint32_t addr;
    char host[PN_ONET_HOST_MAX];
} PnOnetRedirectEntry;

typedef struct PnOnetRedirectCache {
    uint32_t count;
    struct PnOnetRedirectEntry entries[PN_ONET_REDIRECT_MAX];
} PnOnetRedirectCache;

typedef struct PnOnetFcntlResult {
    int ret;
    bool nonblock;
    bool set_nonblock;
} PnOnetFcntlResult;

typedef struct pn_trust_t {
    int redirected;
    char host[256];
    int pinned;
} pn_trust_t;

enum PnOnetRedirect pn_mp_onet_redirect(const char *host,
                                        const char *server,
                                        const char *nat,
                                        const char *redir_sfx,
                                        const char *redir_exact);
void pn_mp_onet_redirect_remember(struct PnOnetRedirectCache *cache,
                                  uint32_t addr,
                                  const char *host);
bool pn_mp_onet_redirect_lookup(const struct PnOnetRedirectCache *cache,
                                uint32_t addr,
                                char *out,
                                size_t cap);
const char *pn_mp_onet_log_ip(uint32_t addr_nbo,
                              const char *server,
                              const char *nat,
                              char *out,
                              size_t cap);
enum PnOnetSaStatus pn_mp_onet_sa_in(const void *g,
                                     uint32_t glen,
                                     uint16_t *out_port,
                                     uint32_t *out_addr);
void pn_mp_onet_sa_out(bool is_af_inet,
                       uint16_t port,
                       uint32_t addr,
                       void *g,
                       uint32_t *glen);
bool pn_mp_onet_opt_linux(int lvl, int opt, int *out_lvl, int *out_opt);
bool pn_mp_onet_sockopt_timeout_ms(const void *val, uint32_t len, int64_t *out_ms);
struct PnOnetFcntlResult pn_mp_onet_fcntl(int cmd,
                                          int64_t arg,
                                          int host_acc_mode,
                                          bool cur_nonblock);
bool pn_mp_onet_sock_is_nonblock(int sock_type);
int pn_mp_onet_msg_flags_linux(int flags);
bool pn_mp_onet_msg_is_dontwait(int flags);
int64_t pn_mp_onet_select_timeout_ms(const int64_t *tv);
int16_t pn_mp_onet_fdset_events(const uint64_t *r, const uint64_t *w, const uint64_t *e, int fd);
void pn_mp_onet_fdset_set_events(int fd, int16_t events, uint64_t *r, uint64_t *w, uint64_t *e);
void pn_mp_onet_fdset_clear(int nfds, uint64_t *r, uint64_t *w, uint64_t *e);
int pn_mp_onet_fdset_apply_revents(int fd,
                                   int16_t events,
                                   int16_t revents,
                                   uint64_t *r,
                                   uint64_t *w,
                                   uint64_t *e);
int pn_mp_onet_fdset_merge(int nfds,
                           uint64_t *r,
                           uint64_t *w,
                           uint64_t *e,
                           const uint64_t *or_set,
                           const uint64_t *ow_set,
                           const uint64_t *oe_set);

void pn_trust_conf(void *conf,
                   struct pn_trust_t *t);
const char *pn_trust_how(const struct pn_trust_t *t);
bool pn_mp_onet_first_line(const char *data, size_t n, bool request, char *out, size_t cap);   // pn_ssl.c first_line, without its log line
