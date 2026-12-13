"""Worker configuration and cancellation of the rewriter's actual fork pool, without game files."""
import ast
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

REPO = Path(__file__).resolve().parents[2]
SOURCE = REPO / 'packer/patch_nso.py'


def alive(pid):
    try: os.kill(pid, 0); return True
    except ProcessLookupError: return False


def pool_code():
    """patch_nso is a command-line program: its real pool helper and process signal handler, extracted as the spin tests extract its analysis"""
    tree = ast.parse(SOURCE.read_text(encoding='utf-8'))
    body: list[ast.stmt] = [n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name in ('in_parallel', 'fork_pool', 'pool_worker')
            or isinstance(n, ast.Expr) and isinstance(n.value, ast.Call) and isinstance(n.value.func, ast.Attribute)
            and isinstance(n.value.func.value, ast.Name) and n.value.func.value.id == 'signal' and n.value.func.attr == 'signal']
    return ast.unparse(ast.Module(body=body, type_ignores=[]))


def wait_until(test):
    until = time.monotonic() + 5
    while time.monotonic() < until:
        if test(): return True
        time.sleep(0.01)
    return False


class RewriteWorkers(unittest.TestCase):
    def test_invalid_worker_count_stops_before_loading_the_module(self):
        for value in ('0', '-1', 'many'):
            with self.subTest(value=value):
                r = subprocess.run([sys.executable, str(SOURCE), 'not-a-module', 'unused', 'main'],
                                   env=dict(os.environ, DM_REWRITE_J=value), capture_output=True, text=True)
                self.assertNotEqual(r.returncode, 0)
                self.assertIn('[RED] DM_REWRITE_J must be a positive integer', r.stderr)
                self.assertNotIn('Traceback', r.stderr)

    @unittest.skipUnless(hasattr(os, 'killpg'), 'POSIX: a fork pool, its process group and SIGTERM (Windows: test_windows_parallel.py)')   # PEANUTS(upstream-candidate)
    def test_sigterm_reaps_the_active_pool(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            script = root / 'pool.py'
            script.write_text('import multiprocessing, os, signal, sys, time\nfrom pathlib import Path\nWORKERS = 2\n'
                              + pool_code()
                              + f'\ndef task(n):\n    Path({tmp!r}, str(os.getpid())).touch()\n    while True: time.sleep(1)\n'
                              + '\nin_parallel(task, [(0,), (1,)])\n')
            p = subprocess.Popen([sys.executable, str(script)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, start_new_session=True)
            pids = []
            try:
                self.assertTrue(wait_until(lambda: len(list(root.glob('[0-9]*'))) == 2), 'pool did not start both jobs')
                pids = [int(f.name) for f in root.glob('[0-9]*')]
                p.terminate(); p.communicate(timeout=5)
                self.assertTrue(wait_until(lambda: all(not alive(pid) for pid in pids)), 'workers still alive after the rewriter stopped')
            finally:
                try: os.killpg(p.pid, signal.SIGKILL)
                except ProcessLookupError: pass
                p.communicate(timeout=5)

    @unittest.skipUnless(hasattr(os, 'killpg'), 'POSIX: a fork pool and SIGTERM (Windows: test_windows_parallel.py)')
    def test_the_pool_ends_while_its_workers_wait(self):
        # Each `with Pool` ends with terminate(), which sends every worker SIGTERM while it waits for its next task. A worker that ran the script's
        # handler there raised SystemExit at that point (a traceback on stderr) and now and then waited for ever on a lock it held: the rewrite hung.
        # 100 pools of 8 workers failed every run (5 of 5: a hang or the traceback) before the workers took the system's SIGTERM (pool_worker)
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / 'pool.py'
            script.write_text('import multiprocessing, os, signal, sys\nWORKERS = 8\n' + pool_code()
                              + '\ndef task(n): return n * n\nfor _ in range(100):\n'
                              + '    assert in_parallel(task, [(i,) for i in range(32)]) == [i * i for i in range(32)]\nprint("done")\n')
            p = subprocess.Popen([sys.executable, str(script)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding='utf-8',
                                 start_new_session=True)
            try: out, err = p.communicate(timeout=60)
            except subprocess.TimeoutExpired:
                os.killpg(p.pid, signal.SIGKILL); p.communicate(timeout=5)
                self.fail('a pool did not end: a worker waits for ever')
            self.assertEqual((p.returncode, out.strip()), (0, 'done'), err[-2000:])
            self.assertNotIn('Traceback', err, 'a worker left through the script\'s SIGTERM handler')


if __name__ == '__main__': unittest.main()
