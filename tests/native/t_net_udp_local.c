// SPDX-License-Identifier: GPL-3.0-only
// The game's own UDP sockets (DM_NET_LOOPBACK; crates/rt-horizon/src/udp_local.rs) through the hooks of hle_net.c: off without the switch, and with it the wake-up CryEngine 3's network
// thread needs, a datagram to 127.0.0.1 that ends a select. Beside an eventfd, because one select waits for both. Linux and arm64 (tests/test_net_waits.py)
#include "../../engine/host/hle_net.c"
// the native waits (hle_thread.c dm_thread_native_wait) a Poll's waits are bracketed with: entries, and the sleeps and eventfd waits made inside one
static __thread int t_native; static _Atomic int g_native_in, g_slept_in, g_slept_out;
void dm_thread_native_wait(int entering) { if (entering) { t_native++; g_native_in++; } else if (t_native > 0) t_native--; else abort(); }
void dm_guest_sleep_ns(int64_t ns) { if (t_native) g_slept_in++; else g_slept_out++; struct timespec t = {ns / 1000000000, ns % 1000000000}; nanosleep(&t, NULL); }

static int g_errno;
static int *errno_loc(void) { return &g_errno; }   // the guest's __errno_location
void *guest_sym(const char *name) { return !strcmp(name, "__errno_location") ? (void *)errno_loc : NULL; }
static int checks, fails;
#define CHECK(c, s) do { checks++; int ok_ = !!(c); fails += !ok_; printf("%s %s\n", ok_ ? "✓" : "✗", s); } while (0)
static uint64_t now_ms(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return (uint64_t)t.tv_sec * 1000 + (uint64_t)t.tv_nsec / 1000000; }
static void *late_send(void *fd) { dm_guest_sleep_ns(50000000); h_nsk_Send(*(int *)fd, "wake", 4, 0); return NULL; }

int main(void) {
    uint64_t v = 0, rset[16] = {0}, t0; int64_t tv[2] = {0, 0}; pthread_t th;
    int fd = h_sk_EventFd(0, 6);
    CHECK(h_nsk_Socket(2, 2, 17) == -1 && t_skerr == SK_ENETDOWN_OFF && !pn_hz_udp_used(), "without the switch a UDP socket is ENETDOWN too");
    CHECK(h_nsk_Close(576) == -1 && t_skerr == SK_ENETDOWN_OFF && dm_sk_udp_recv(576, &v, 8, 0, NULL, NULL) == PN_SK_NONE, "and its descriptors are nobody's");
    setenv("DM_NET_LOOPBACK", "1", 1);
    int in = h_nsk_Socket(2, 2, 17), out = h_nsk_Socket(2, 2, 0);
    CHECK(in == 576 && out == 577 && h_nsk_Socket(2, 1, 0) == -1 && t_skerr == SK_ENETDOWN_OFF, "with it: two UDP sockets after the eventfds, TCP stays offline");
    unsigned char lo[16] = {16, 2, 0x17, 0x70, 127, 0, 0, 1}, far[16] = {16, 2, 0, 53, 8, 8, 8, 8}, from[16] = {0};
    unsigned from_n = sizeof from; char got[8] = {0};
    CHECK(h_nsk_Bind(in, lo, 16) == 0 && h_nsk_Connect(out, lo, 16) == 0, "bind to 127.0.0.1:6000 and connect to it");
    CHECK(h_nsk_Connect(out, far, 16) == -1 && t_skerr == SK_ENETDOWN && g_errno == SK_ENETDOWN, "an address outside this machine: ENETDOWN");
    memset(rset, 0, sizeof rset); rset[in >> 6] |= 1ull << (in & 63);
    CHECK(dm_sk_select(1024, rset, NULL, NULL, tv) == 0 && rset[in >> 6] == 0, "select: nothing there yet");
    int64_t two_s[2] = {2, 0};
    rset[in >> 6] |= 1ull << (in & 63); rset[fd >> 6] |= 1ull << (fd & 63);
    pthread_create(&th, NULL, late_send, &out); t0 = now_ms();
    CHECK(dm_sk_select(1024, rset, NULL, NULL, two_s) == 1 && (rset[in >> 6] >> (in & 63) & 1) && !(rset[fd >> 6] >> (fd & 63) & 1) && now_ms() - t0 < 1000, "a datagram from another thread wakes a select that also has an eventfd");
    pthread_join(th, NULL);
    CHECK(h_sk_RecvFrom(in, got, sizeof got, 0, from, &from_n) == 4 && !memcmp(got, "wake", 4) && from_n == 16 && from[1] == 2 && from[4] == 127, "it is read, with its sender");
    pthread_create(&th, NULL, late_send, &out); t0 = now_ms();
    CHECK(h_nsk_Recv(in, got, sizeof got, 0) == 4 && now_ms() - t0 >= 25 && t_native == 0, "a blocking receive waits for the next");
    pthread_join(th, NULL);
    CHECK(h_nsk_Fcntl(in, PN_SK_F_SETFL, 0x800) == 0 && h_nsk_Recv(in, got, sizeof got, 0) == -1 && t_skerr == SK_EAGAIN, "nonblocking and empty: EAGAIN");
    CHECK(h_nsk_Close(in) == 0 && h_nsk_Close(in) == -1 && t_skerr == SK_ENETDOWN_OFF && h_nsk_Close(out) == 0, "each closes once");
    h_sk_Close(fd);
    printf("local UDP: %d checks, %d failed\n", checks, fails);
    return fails != 0;
}
