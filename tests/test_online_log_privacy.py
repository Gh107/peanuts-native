"""Online play's run log, which players share on issues (crates/rt-multiplayer/src/online): nothing of the account in it.
nxlaunch.c's log_env hides every PN_NEXTENDO_* and PN_ONLINE_* value (test_local_run_log.py), account.rs names no country, and nn::ssl (host/ssl.rs, with net.rs's
first_line) logs a request's method and path with no query and with each segment that may name a player or an account as <id>, as the C it was ported from did."""
from pathlib import Path
import random
import re
import shutil
import subprocess
import tempfile
import unittest

if __package__:
    from .native_tools import c_host_lib
else:
    from native_tools import c_host_lib

ROOT = Path(__file__).resolve().parents[1]
OLD_SSL = ROOT / 'archive/c-reference/engine/peanuts/net/pn_ssl.c'
HOST = ROOT / 'crates/rt-multiplayer/src/online/host'
ACCOUNT = ROOT / 'crates/rt-multiplayer/src/online/account.rs'


class Account(unittest.TestCase):
    def test_no_country_in_the_log(self):
        t = ACCOUNT.read_text(encoding='utf-8')
        body = t[t.index('unsafe extern "C" fn acc_na_info('):]
        body = body[:body.index('\n    }\n')]
        for line in body.splitlines():
            if 'log(' in line:
                self.assertNotIn('{cc', line, line)
                self.assertNotIn('{code', line, line)
                self.assertNotIn(', cc', line, line)
                self.assertNotIn(', code', line, line)


class FirstLine(unittest.TestCase):
    """The rule in Rust and the C's, over the same requests and answers. The C under the sanitizers, as its data ends at an allocation's end."""
    CASES = [
        ('GET /v1/users/1234567890/friends?token=abc HTTP/1.1\r\nHost: x\r\n', 1, 'GET /v1/users/<id>/friends'),
        ('POST /api/nex-token HTTP/1.1\r\n', 1, 'POST /api/nex-token HTTP/1.1'),
        ('PUT /a/0123456789abcdef0123/b HTTP/1.1\r\n', 1, 'PUT /a/<id>/b HTTP/1.1'),
        ('DELETE /friends/987654 HTTP/1.1\r\n', 1, 'DELETE /friends/<id> HTTP/1.1'),
        ('HTTP/1.1 200 OK\r\n', 0, 'HTTP/1.1 200 OK'),
        ('DELE', 1, None),                     # shorter than "DELETE ": not read past the end
        ('PATCH /x HTTP/1.1\r\n', 1, None),     # not a method it logs
        ('GET /' + 'a/' * 200 + ' HTTP/1.1', 1, 'BOUNDED'),
    ]

    @classmethod
    def setUpClass(cls):
        t = OLD_SSL.read_text(encoding='utf-8')
        block = t[t.index('static int id_like('):t.index('\n}\n', t.index('static void first_line(')) + 3]
        harness = ('#include <stdbool.h>\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n'
                   'typedef struct { unsigned long long id; char host[16]; } conn_t;\n'
                   '#define LOG(...) printf(__VA_ARGS__)\n' + block +
                   'bool pn_mp_onet_first_line(const char *data, size_t n, bool request, char *out, size_t cap);\n'
                   """int main(int argc, char **argv) {   // each case: "<request> <length>\\n" and its bytes; the answer: a line of each side
    conn_t c = {7, "h"}; int request; size_t n; FILE *f = fopen(argv[1], "rb"); (void)argc;
    while (fscanf(f, "%d %zu", &request, &n) == 2) {
        fgetc(f); char *b = malloc(n); if (fread(b, 1, n, f) != n) return 2;
        fputs("C: ", stdout); first_line("request to", &c, b, n, request); putchar('\\n');
        char out[256]; fputs("Rust: ", stdout); if (pn_mp_onet_first_line(b, n, request, out, sizeof out)) printf("online: ssl 7 request to h: %s", out); putchar('\\n');
        free(b);
    }
    return 0;
}
""")
        cls.tmp = tempfile.TemporaryDirectory(prefix='first-line-')
        cls.addClassCleanup(cls.tmp.cleanup)
        lib = c_host_lib('rt-multiplayer', 'old-c')   # skips without a C compiler
        src, cls.exe = Path(cls.tmp.name) / 'first_line.c', Path(cls.tmp.name) / 'first_line'
        src.write_text(harness, encoding='utf-8')
        subprocess.run(['cc', '-std=c11', '-Wall', '-Werror', '-g', '-fsanitize=address,undefined', '-fno-sanitize-recover=all', '-o', str(cls.exe), str(src), str(lib), '-lpthread', '-ldl', '-lm'], check=True)

    def lines(self, cases: list[tuple[str, int]]) -> list[str]:
        f = Path(self.tmp.name) / 'cases'
        f.write_bytes(b''.join(b'%d %d\n' % (request, len(data)) + data.encode('ascii') for data, request in cases))
        out = subprocess.run([str(self.exe), str(f)], capture_output=True, check=True).stdout.decode('ascii').split('\n')
        old, new = [x[3:] for x in out if x.startswith('C: ')], [x[6:] for x in out if x.startswith('Rust: ')]
        self.assertEqual(len(old), len(cases))
        self.assertEqual(old, new)
        return new

    def test_paths(self):
        for line, (data, _, want) in zip(self.lines([(d, r) for d, r, _ in self.CASES]), self.CASES):
            if want is None:
                self.assertEqual(line, '', data)
            elif want == 'BOUNDED':
                self.assertTrue(line.startswith('online: ssl 7 request to h: GET /a/a/') and len(line) < 200, line)
            else:
                self.assertEqual(line, f'online: ssl 7 request to h: {want}', data)

    def test_the_same_as_the_c_for_anything(self):
        rng = random.Random(7)
        words = ['GET ', 'POST ', 'PUT ', 'DELETE ', 'HTTP/', 'HTTP/1.1', '/', '/', '/', '//', '?', ' ', '\r\n', '.', '-', '_', 'users', 'abcdefghijklmno', 'abcdefghijklmnop', '1234', '12345', 'a1b2c3d4e5', 'x' * 40, '%20', '\t']
        cases = [(rng.choice(words[:6]) + ''.join(rng.choice(words) for _ in range(rng.randrange(40))), rng.randrange(2)) for _ in range(3000)]
        self.assertGreater(sum(1 for line in self.lines(cases) if line), 500)

    def test_ssl_logs_data_through_it_alone(self):
        t = (HOST / 'ssl.rs').read_text(encoding='utf-8')
        self.assertEqual(len(re.findall(r'\bfirst_line\(data, request\)', t)), 1)
        for name in ('read_bytes', 'write_bytes'):   # what a game reads and writes goes to the log nowhere else
            body = t[t.index(f'unsafe fn {name}'):]
            body = body[:body.index('\n}\n')]
            self.assertEqual(body.count('say_first_line('), 1, name)
            self.assertNotIn('log(', body, name)


if __name__ == '__main__':
    unittest.main()
