// online play's nn::ssl (crates/rt-multiplayer/src/online/host/ssl.rs, on the vendored Mbed TLS): a Connection destroyed while the game's other threads wait in it. A reader and
// a writer wait in the handshake to a server on 127.0.0.1 that never answers, and a Poll with no time limit beside them, which lets other calls on the
// connection go on while it waits. Destroy ends all three (R_NO_SOCKET), and the connection is freed only after the last of them has left it. A second
// writer waits while the first one's record is half sent, and the counters the quick menu's Online card reads count a failed handshake and a failed connect.
// Built with the address sanitizer: a use after the free is an error, and so is a connection that is never freed (a leak at exit). Then a
// handshake that failed stays failed. Linux only, as t_pn_net_coop.c; nothing leaves the machine
#include "../hle.h"
#include "../../../tests/native/online_hooks.h"
#include <arpa/inet.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <sys/socket.h>
#include <time.h>
#include <unistd.h>
void pn_test_ssl_handshaken(const void *conn, bool on), pn_test_ssl_writing(const void *conn);   // online/host/ssl.rs for_tests: states a server here cannot bring about
#define t_socket_tcp() pn_sk_Socket(2, 1, 6)
#define t_connect pn_sk2_Connect

module_t *g_mod;
int g_nmod;
static int g_errno;
static int *errno_loc(void) { return &g_errno; }
void *guest_sym(const char *name) { return !strcmp(name, "__errno_location") ? (void *)errno_loc : NULL; }
module_t *module_of(const void *p) { (void)p; return NULL; }
void dm_thread_native_wait(int entering) { (void)entering; }
const void *plat_table(const char *name, unsigned long *size) { (void)name; *size = 0; return NULL; }
const char *dm_main_build_id(void) { return ""; }   // rt-horizon host_os/module.rs: for a co-op node, which this test does not have

static int checks, failures;
#define CHECK(c, text) do { checks++; if (!(c)) { failures++; fprintf(stderr, "FAIL: %s\n", text); } } while (0)
static char t_ctx, t_conn, t_conn2;   // the game's objects: only their addresses count
static char t_conn3, t_conn4;
static Result g_read_r = 1, g_write_r = 1, g_poll_r = 1, g_write3_r = 1; static _Atomic int g_asked;
static void *reader(void *u) { (void)u; char b[16]; int n = 0; g_read_r = cn_read(&t_conn, b, &n, sizeof b); return NULL; }
static void *writer(void *u) { (void)u; int n = 0; g_write_r = cn_write(&t_conn, "hello", &n, 5); return NULL; }
static void *poller(void *u) { (void)u; uint32_t got = 0, in = EV_READ; g_poll_r = cn_poll(&t_conn, &got, &in, UINT32_MAX); return NULL; }
static void *asker(void *u) { (void)u; int n = -1; if (cn_pending(&t_conn, &n) == RES_OK) atomic_store(&g_asked, 1); return NULL; }
static void *writer3(void *u) { (void)u; int n = 0; g_write3_r = cn_write(&t_conn3, "second", &n, 6); return NULL; }

static int server(uint16_t *port) {   // a TCP server on 127.0.0.1 that takes connections and never answers
    int s = socket(AF_INET, SOCK_STREAM, 0); struct sockaddr_in a = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)}; socklen_t l = sizeof a;
    if (s < 0 || bind(s, (struct sockaddr *)&a, sizeof a) || listen(s, 4) || getsockname(s, (struct sockaddr *)&a, &l)) return -1;
    *port = ntohs(a.sin_port); return s;
}
static int game_socket(uint16_t port) {   // the game's blocking TCP socket, connected through the online hooks
    int g = t_socket_tcp();
    unsigned char sa[16] = {16, 2, (unsigned char)(port >> 8), (unsigned char)port, 127, 0, 0, 1};
    return g >= 0 && t_connect(g, sa, sizeof sa) == 0 ? g : -1;
}

int main(void) {
    setenv("PN_ONLINE", "1", 1); setenv("PN_ONLINE_PID", "1", 1); setenv("PN_ONLINE_TOKEN", "test", 1); unsetenv("DM_COOP");
    uint16_t port = 0; int srv = server(&port);
    CHECK(srv >= 0, "a server on 127.0.0.1");
    if (srv < 0) return 1;
    int g = game_socket(port), peer = accept(srv, NULL, NULL);
    CHECK(g >= 0 && peer >= 0, "the game's socket connects");
    CHECK(ctx_create(&t_ctx, 1) == RES_OK && cn_create(&t_conn, &t_ctx) == RES_OK && cn_host(&t_conn, "server.test", 11) == RES_OK && cn_socket(&t_conn, g) == RES_OK,
          "a Connection on it, blocking, with a host name");
    pthread_t a, b, p, q; pthread_create(&a, NULL, reader, NULL); pthread_create(&b, NULL, writer, NULL); pthread_create(&p, NULL, poller, NULL);
    nanosleep(&(struct timespec){0, 300000000}, NULL);   // all three wait for the server's hello by now
    CHECK(g_read_r == 1 && g_write_r == 1 && g_poll_r == 1, "the reader and the writer are waiting in the handshake, a Poll with no time limit beside them");
    pthread_create(&q, NULL, asker, NULL);
    for (int i = 0; i < 100 && !atomic_load(&g_asked); i++) nanosleep(&(struct timespec){0, 10000000}, NULL);
    CHECK(atomic_load(&g_asked), "another call on the connection goes on while the Poll waits (the Poll's wait holds no lock)");
    CHECK(cn_destroy(&t_conn) == RES_OK, "Destroy while three calls wait in the connection");
    pthread_join(a, NULL); pthread_join(b, NULL); pthread_join(p, NULL); pthread_join(q, NULL);
    CHECK(g_read_r == R_NO_SOCKET && g_write_r == R_NO_SOCKET, "both waiting calls end: the connection is gone");
    CHECK(g_poll_r == R_NO_SOCKET, "the waiting Poll ends: the connection is gone");
    { char x[4]; int n = 0; CHECK(cn_read(&t_conn, x, &n, sizeof x) == R_NO_SOCKET, "a call after Destroy finds no connection"); }
    close(peer);

    // a handshake that failed stays failed: the server closes at once
    g = game_socket(port); peer = accept(srv, NULL, NULL); close(peer);
    CHECK(cn_create(&t_conn2, &t_ctx) == RES_OK && cn_host(&t_conn2, "server.test", 11) == RES_OK && cn_socket(&t_conn2, g) == RES_OK, "a second Connection");
    { char x[4]; int n = 0; Result r1 = cn_read(&t_conn2, x, &n, sizeof x), r2 = cn_read(&t_conn2, x, &n, sizeof x);
      CHECK(r1 == R_INTERNAL && r2 == R_INTERNAL, "the handshake fails, and the next call fails without trying again"); }
    {   // the quick menu's Online card reads these counters (Bridge.onlineState): one failed handshake so far, none finished, no failed connect
        char st[96]; pn_online_state(st, sizeof st);
        CHECK(!strcmp(st, "tls_ok 0 tls_failed 1 connect_failed 0 tls_open 0 session 0"), "the counters: one failed handshake (the retry is not a second one)");
        int dead = socket(AF_INET, SOCK_STREAM, 0); struct sockaddr_in a = {.sin_family = AF_INET, .sin_addr.s_addr = htonl(INADDR_LOOPBACK)}; socklen_t l = sizeof a;
        uint16_t closed = 0;   // a port nothing listens on: bound, its number read, then closed
        if (dead >= 0 && !bind(dead, (struct sockaddr *)&a, sizeof a) && !getsockname(dead, (struct sockaddr *)&a, &l)) closed = ntohs(a.sin_port);
        if (dead >= 0) close(dead);
        int g3 = t_socket_tcp();
        unsigned char sa[16] = {16, 2, (unsigned char)(closed >> 8), (unsigned char)closed, 127, 0, 0, 1};
        CHECK(closed && g3 >= 0 && t_connect(g3, sa, sizeof sa) == -1, "a connect to a closed port fails");
        pn_online_state(st, sizeof st);
        CHECK(!strcmp(st, "tls_ok 0 tls_failed 1 connect_failed 1 tls_open 0 session 0"), "the counters: and one failed connect");
        if (g3 >= 0) pn_csk_Close(g3);
    }
    CHECK(cn_destroy(&t_conn2) == RES_OK, "Destroy frees it at once (no call in it)");

    // a second writer waits while the first one's record is half sent (Mbed TLS would finish that record with the second's call and drop the second's bytes);
    // the state is set by hand, as a test server that holds back a record would be a whole TLS peer. Destroy ends the wait
    CHECK(cn_create(&t_conn3, &t_ctx) == RES_OK, "a third Connection");
    pn_test_ssl_handshaken(&t_conn3, true); pn_test_ssl_writing(&t_conn3);   // a writer waits for the socket with its record half sent
    pthread_t w3; pthread_create(&w3, NULL, writer3, NULL);
    nanosleep(&(struct timespec){0, 100000000}, NULL);
    CHECK(g_write3_r == 1, "the second Write waits for its turn");
    pn_test_ssl_handshaken(&t_conn3, false);   // nothing was set up to close
    CHECK(cn_destroy(&t_conn3) == RES_OK, "Destroy while the second Write waits");
    pthread_join(w3, NULL);
    CHECK(g_write3_r == R_NO_SOCKET, "the waiting Write ends: the connection is gone");
    {   // tls_open: a connection with a finished handshake counts until its end (the handshake's count is set by hand: no TLS peer here)
        char st[96];
        CHECK(cn_create(&t_conn4, &t_ctx) == RES_OK, "a fourth Connection");
        pn_test_ssl_handshaken(&t_conn4, true);
        pn_online_state(st, sizeof st);
        CHECK(strstr(st, " tls_open 1 ") != NULL, "an open connection counts");
        CHECK(cn_destroy(&t_conn4) == RES_OK, "Destroy");
        pn_online_state(st, sizeof st);
        CHECK(strstr(st, " tls_open 0 ") != NULL, "its end takes it off");
    }
    CHECK(ctx_destroy(&t_ctx) == RES_OK, "the context goes");
    close(srv);
    printf("ssl Destroy with calls in flight: %d checks, %d failed\n", checks, failures);
    return failures != 0;
}
