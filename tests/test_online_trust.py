"""The server trust of online play, crates/rt-multiplayer/src/online/trust/tls.rs, on the PC (Play together, #1195 point 4): a pinned key is taken only for the
host it is pinned to, and never past an expired certificate or one not valid yet. Builds crates/rt-multiplayer/tests/trust/trust_test.c with the vendored
Mbed TLS (-O0, in parallel) and runs it on the test certificates beside it. Skipped without a C compiler."""
import concurrent.futures
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import HOST_CC, ROOT, c_host_lib
else:
    from native_tools import HOST_CC, ROOT, c_host_lib

TRUST = ROOT / 'crates/rt-multiplayer/tests/trust'
MBED = ROOT / 'third_party/mbedtls'
FLAGS = ['-O0', '-w', '-I', str(MBED / 'include'), '-I', str(ROOT / 'engine/peanuts/net'), '-I', str(ROOT / 'crates/rt-multiplayer/tests/old_c'),
         '-DMBEDTLS_USER_CONFIG_FILE="pn_mbedtls_config.h"']
# a provider with a CA file and a wildcard pin in base64
PROVIDER = r'''
#include "online_rules.h"
#include <mbedtls/x509_crt.h>
uint32_t pn_trust_verify(pn_trust_t *t, mbedtls_x509_crt *chain);
void pn_trust_set_system_dirs(const char *const *dirs);
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
int main(int argc, char **argv) {
    const char *dir = argc > 1 ? argv[1] : ".";
    char ca[1024]; snprintf(ca, sizeof ca, "%s/pin_valid.pem", dir);
    setenv("PN_ONLINE_PROVIDER", "rustendo", 1);
    setenv("PN_ONLINE_CA_FILE", ca, 1);
    /* base64 of f4528ed310557b0cf92f59221ea8317e337bab9a3fd209e7f50e7947ca69ef2b */
    setenv("PN_ONLINE_PIN", "*=9FKO0xBVewz5L1kiHqgxfjN7q5o/0gnn9Q55R8pp7ys=", 1);
    static const char *const none[] = {NULL};
    pn_trust_set_system_dirs(none);
    mbedtls_x509_crt c; mbedtls_x509_crt_init(&c);
    if (mbedtls_x509_crt_parse_file(&c, ca)) return 2;
    pn_trust_t t = {.redirected = 1}; snprintf(t.host, sizeof t.host, "custom.rustendo.network");
    uint32_t f = pn_trust_verify(&t, &c);
    if (f != 0 || !t.pinned) { printf("FAIL wildcard b64 pin: flags=%#x pinned=%d\n", f, t.pinned); return 1; }
    mbedtls_x509_crt_free(&c);
    printf("all ok\n");
    return 0;
}
'''


def compiled(src, obj):
    r = subprocess.run([HOST_CC, *FLAGS, '-c', str(src), '-o', str(obj)], capture_output=True, text=True)
    if r.returncode: raise AssertionError(f'{src}: {r.stderr}')
    return obj


class Trust(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.rust = c_host_lib('rt-multiplayer', 'mbedtls')   # skips without a C compiler
        cls.tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.tmp.cleanup)
        srcs = sorted((MBED / 'library').glob('*.c'))
        with concurrent.futures.ThreadPoolExecutor(os.cpu_count() or 4) as pool:
            cls.mbed = list(pool.map(compiled, srcs, [Path(cls.tmp.name) / f'{s.stem}.o' for s in srcs]))

    def run_test(self, src):
        with tempfile.TemporaryDirectory() as d:
            exe = Path(d) / 'trust'
            r = subprocess.run([HOST_CC, str(compiled(src, Path(d) / 'test.o')), str(self.rust), *map(str, self.mbed), '-o', str(exe), '-lpthread', '-ldl', '-lm'],
                               capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            r = subprocess.run([str(exe), str(TRUST)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn('all ok', r.stdout)

    def test_pins(self):
        self.run_test(TRUST / 'trust_test.c')

    def test_provider_ca_and_base64_wildcard_pins(self):
        src = Path(self.tmp.name) / 'provider.c'
        src.write_text(PROVIDER, encoding='utf-8', newline='\n')
        self.run_test(src)


if __name__ == '__main__':
    unittest.main()
