"""engine/peanuts/net/pn_trust.c on the PC (Play together, #1195 point 4): a pinned key is taken only for the host it is pinned to, and never past an expired
certificate or one not valid yet. Builds engine/peanuts/net/tests/pn_trust_test.c with the vendored Mbed TLS (-O0, in parallel) and runs it on the test
certificates beside it. Skipped without a C compiler."""
import concurrent.futures
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

if __package__:
    from .native_tools import host_hal_lib
else:
    from native_tools import host_hal_lib

ROOT = Path(__file__).resolve().parents[1]
NET = ROOT / 'engine/peanuts/net'
MBED = ROOT / 'third_party/mbedtls'
CC = shutil.which(os.environ.get('CC', 'cc'))


@unittest.skipUnless(CC, 'no C compiler')
class Trust(unittest.TestCase):
    def test_pins(self):
        rt_lib = host_hal_lib()
        flags = ['-O0', '-w', '-I', str(MBED / 'include'), '-I', str(NET), '-DMBEDTLS_USER_CONFIG_FILE="pn_mbedtls_config.h"']
        srcs = sorted((MBED / 'library').glob('*.c')) + [NET / 'pn_trust.c', NET / 'tests/pn_trust_test.c']
        with tempfile.TemporaryDirectory() as d:
            def build(src):
                obj = Path(d) / (src.parent.name + '_' + src.stem + '.o')
                r = subprocess.run([CC, *flags, '-c', str(src), '-o', str(obj)], capture_output=True, text=True)
                return obj, src, r
            with concurrent.futures.ThreadPoolExecutor(os.cpu_count() or 4) as pool:
                done = list(pool.map(build, srcs))
            for obj, src, r in done:
                self.assertEqual(r.returncode, 0, f'{src}: {r.stderr}')
            exe = Path(d) / 'pn_trust_test'
            r = subprocess.run([CC, *[str(o) for o, _, _ in done], str(rt_lib), '-o', str(exe), '-lpthread', '-ldl', '-lm'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            r = subprocess.run([str(exe), str(NET / 'tests')], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn('all ok', r.stdout)

    def test_provider_ca_and_base64_wildcard_pins(self):
        rt_lib = host_hal_lib()
        flags = ['-O0', '-w', '-I', str(MBED / 'include'), '-I', str(NET), '-DMBEDTLS_USER_CONFIG_FILE="pn_mbedtls_config.h"']
        harness = r'''
#include "pn_trust.h"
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
        with tempfile.TemporaryDirectory() as d:
            hp = Path(d) / 'provider_trust_test.c'
            hp.write_text(harness, encoding='utf-8', newline='\n')
            srcs = sorted((MBED / 'library').glob('*.c')) + [NET / 'pn_trust.c', hp]
            def build(src):
                obj = Path(d) / (src.parent.name + '_' + src.stem + '.o')
                r = subprocess.run([CC, *flags, '-c', str(src), '-o', str(obj)], capture_output=True, text=True)
                return obj, src, r
            with concurrent.futures.ThreadPoolExecutor(os.cpu_count() or 4) as pool:
                done = list(pool.map(build, srcs))
            for obj, src, r in done:
                self.assertEqual(r.returncode, 0, f'{src}: {r.stderr}')
            exe = Path(d) / 'provider_trust_test'
            r = subprocess.run([CC, *[str(o) for o, _, _ in done], str(rt_lib), '-o', str(exe), '-lpthread', '-ldl', '-lm'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            r = subprocess.run([str(exe), str(NET / 'tests')], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn('all ok', r.stdout)


if __name__ == '__main__':
    unittest.main()
