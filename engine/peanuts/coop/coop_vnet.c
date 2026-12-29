// Peanuts Co-op, virtual network (vnet): the game's UDP sockets on the virtual 169.254.S.0/24. Descriptors 0x100 and up, per node.
// No host port is used: Bind only records the port, so instances on one machine all bind 49530. A datagram to a station's address, the host's,
// 169.254.S.255 or 255.255.255.255 enters the star (coop_mpnet.c); broadcasts reach every other node and never the sender. Receivers see the
// sender's virtual address and port. Anything outside the /24 is unreachable, so the game can reach only session members.
// Socket table, bounded queues, BSD options/fcntl/ioctl, poll/select evaluation and delivery live in crates/rt-multiplayer/src/local/vnet.rs;
// this file holds the node lock, timed wait loops and star routing (cmp_route).
#include "coop_int.h"

_Static_assert(sizeof(coop_pollfd) == sizeof(PnCoopPollFd) &&
                   offsetof(coop_pollfd, fd) == offsetof(PnCoopPollFd, fd) &&
                   offsetof(coop_pollfd, events) == offsetof(PnCoopPollFd, events) &&
                   offsetof(coop_pollfd, revents) == offsetof(PnCoopPollFd, revents),
               "coop_pollfd must match PnCoopPollFd");

int coop_vnet_is(coop_node *n, int fd) { cnode_lock(n); int r = pn_hz_vnet_is(n->vnet, fd); cnode_unlock(n); return r; }
int coop_vnet_socket(coop_node *n, int family, int type, int proto) {
    if (family != 2 || (type & 0xffff) != 2 || (proto != 0 && proto != 17)) return -COOP_ENETDOWN;
    cnode_lock(n);
    if (n->ls != COOP_LS_NONE && !n->vnet) n->vnet = pn_hz_vnet_new(n->cfg.hooks.log, n->cfg.hooks.user);
    int r = pn_hz_vnet_socket(n->vnet, n->ls != COOP_LS_NONE, family, type, proto);
    cnode_unlock(n);
    return r;
}
int coop_vnet_bind(coop_node *n, int fd, const void *sa, uint32_t len) {
    cnode_lock(n);
    int r = pn_hz_vnet_bind(n->vnet, fd, sa, len, n->subnet, vip_of(n, n->self));
    cnode_unlock(n);
    return r;
}
int coop_vnet_close(coop_node *n, int fd) { cnode_lock(n); int r = pn_hz_vnet_close(n->vnet, fd); cnode_unlock(n); return r; }
int coop_vnet_setsockopt(coop_node *n, int fd, int level, int opt, const void *v, uint32_t len) {
    cnode_lock(n);
    int r = pn_hz_vnet_setsockopt(n->vnet, fd, level, opt, v, len);
    cnode_unlock(n);
    return r;
}
int coop_vnet_getsockopt(coop_node *n, int fd, int level, int opt, void *v, uint32_t *len) {
    cnode_lock(n);
    int r = pn_hz_vnet_getsockopt(n->vnet, fd, level, opt, v, len);
    cnode_unlock(n);
    return r;
}
int coop_vnet_getsockname(coop_node *n, int fd, void *sa, uint32_t *len) {
    cnode_lock(n);
    int r = pn_hz_vnet_getsockname(n->vnet, fd, sa, len);
    cnode_unlock(n);
    return r;
}
int coop_vnet_fcntl(coop_node *n, int fd, int cmd, int v) {
    cnode_lock(n);
    int r = pn_hz_vnet_fcntl(n->vnet, fd, cmd, v);
    cnode_unlock(n);
    return r;
}
int coop_vnet_connect(coop_node *n, int fd, const void *sa, uint32_t len) {
    cnode_lock(n);
    int r = pn_hz_vnet_connect(n->vnet, fd, sa, len);
    cnode_unlock(n);
    return r;
}
int coop_vnet_getpeername(coop_node *n, int fd, void *sa, uint32_t *len) {
    cnode_lock(n);
    int r = pn_hz_vnet_getpeername(n->vnet, fd, sa, len);
    cnode_unlock(n);
    return r;
}
int coop_vnet_ioctl(coop_node *n, int fd, uint32_t request, void *data) {
    cnode_lock(n);
    int r = pn_hz_vnet_ioctl(n->vnet, fd, request, data);
    cnode_unlock(n);
    return r;
}
int64_t coop_vnet_sendto(coop_node *n, int fd, const void *buf, uint64_t len, int flags, const void *sa, uint32_t salen) {
    (void)flags;
    cnode_lock(n);
    PnCoopSendTarget t;
    bool ready = n->ls == COOP_LS_AP_CREATED || n->ls == COOP_LS_STATION_CONNECTED;
    int64_t r = pn_hz_vnet_sendto_prep(n->vnet, fd, ready, n->subnet, buf, len, sa, salen, &t);
    if (r >= 0) cmp_route(n, n->self, vip_of(n, n->self), t.src_port, t.dst_ip, t.dst_port, buf, (size_t)len);
    cnode_unlock(n);
    return r;
}
int64_t coop_vnet_recvfrom(coop_node *n, int fd, void *buf, uint64_t len, int flags, void *sa, uint32_t *salen) {
    cnode_lock(n);
    int64_t until = -1;   // SO_RCVTIMEO's end for a blocking read
    for (;;) {
        int64_t rcvtimeo_ms = 0;
        int64_t r = pn_hz_vnet_recvfrom_try(n->vnet, fd, n->io_on != 0, buf, len, flags, sa, salen, &rcvtimeo_ms);
        if (r != PN_VNET_WAIT) { cnode_unlock(n); return r; }
        if (rcvtimeo_ms && until < 0) until = cplat_now_ms() + rcvtimeo_ms;
        if (until >= 0 && cplat_now_ms() >= until) { cnode_unlock(n); return -COOP_EAGAIN; }   // as BSD: the timeout ends a blocking read with EAGAIN
        cldn_wait(n, 1000000);   // a blocking socket: wait for data, 1 ms at a time
    }
}
int coop_vnet_poll(coop_node *n, coop_pollfd *fds, uint64_t nfds, int timeout_ms) {
    int64_t until = cplat_now_ms() + (timeout_ms < 0 ? 100 : timeout_ms);
    cnode_lock(n);
    for (;;) {
        int ready = pn_hz_vnet_poll_once(n->vnet, (PnCoopPollFd *)fds, nfds);
        if (ready || cplat_now_ms() >= until) { cnode_unlock(n); return ready; }
        cldn_wait(n, 1000000);
    }
}
int coop_vnet_select(coop_node *n, int nfds, uint64_t *rd, uint64_t *wr, uint64_t *ex, int timeout_ms) {
    if (nfds < 0) return -COOP_EINVAL;
    if (nfds > 1024) nfds = 1024;
    int words = (nfds + 63) / 64;
    uint64_t in[3][16] = {{0}}, out[3][16];
    uint64_t *sets[3] = {rd, wr, ex};
    for (int k = 0; k < 3; k++) if (sets[k]) memcpy(in[k], sets[k], (size_t)words * 8);
    int64_t until = cplat_now_ms() + (timeout_ms < 0 ? 100 : timeout_ms);
    cnode_lock(n);
    for (;;) {
        int r = pn_hz_vnet_select_once(n->vnet, nfds, rd ? in[0] : NULL, wr ? in[1] : NULL, ex ? in[2] : NULL, out[0], out[1], out[2]);
        if (r < 0) { cnode_unlock(n); return r; }
        if (r > 0 || cplat_now_ms() >= until) {
            for (int k = 0; k < 3; k++) if (sets[k]) memcpy(sets[k], out[k], (size_t)words * 8);
            cnode_unlock(n);
            return r;
        }
        cldn_wait(n, 1000000);
    }
}

void cvnet_deliver(coop_node *n, uint32_t src_ip, uint16_t src_port, uint32_t dst_ip, uint16_t dst_port, const uint8_t *p, size_t len) {
    pn_hz_vnet_deliver(n->vnet, src_ip, src_port, dst_ip, dst_port, p, len);
}
void cvnet_reset(coop_node *n) {
    cnode_lock(n);
    pn_hz_vnet_free(n->vnet);
    n->vnet = NULL;
    cnode_unlock(n);
}
