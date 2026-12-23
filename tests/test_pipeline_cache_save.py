"""The prewarm list's save (vka_pso.c pw_save) against a file that cannot be replaced. The writer itself is tested in
crates/rt-pso/src/cache_files.rs."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]

HARNESS = r'''
#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
#include "vka_pwlist.h"
#include "pn_pso.h"
static char g_pw_path[64] = "pipelines.keys";
static pthread_mutex_t g_pw_mu = PTHREAD_MUTEX_INITIALIZER;
static int g_pw_dirty;
static pwrec record;
static unsigned char *g_pw_buf = (unsigned char *)&record;
static size_t g_pw_len = sizeof record;
#define PSO_LIVE_GET(name, fallback) (fallback)
#define VRED(...) ((void)0)
PREWARM
int main(void) {
    assert(!mkdir(g_pw_path, 0777) && !mkdir("pipelines.keys/in use", 0777));   // nothing takes this one's place
    g_pw_dirty = 1;
    assert(pw_save() == -1 && g_pw_dirty == 1);
    assert(access("pipelines.keys.tmp", F_OK) == -1 && errno == ENOENT);
    assert(!rmdir("pipelines.keys/in use") && !rmdir(g_pw_path));
    assert(pw_save() == 1 && !g_pw_dirty);   // the next save tries again
    FILE *f = fopen(g_pw_path, "rb"); assert(f);
    pwhdr2 header; assert(fread(&header, 1, sizeof header, f) == sizeof header);
    assert(!fclose(f) && header.n == 1);
    assert(!unlink(g_pw_path));
    assert(pw_save() == 0 && access(g_pw_path, F_OK) == -1);   // nothing new: nothing written
    return 0;
}
'''


class PipelineCacheSave(unittest.TestCase):
    @unittest.skipUnless(all(map(shutil.which, ('cc', 'make', 'cargo'))), 'host build tools required')
    def test_a_failed_save_is_tried_again(self):
        host = ROOT / 'engine/host/tests'
        target = ROOT / 'crates/target/host-tests'
        subprocess.run(['make', '-C', host, f'RT_TARGET={target}', 'rt-cargo'], check=True)
        source = (ROOT / 'engine/gfx/vk_android/vka_pso.c').read_text()
        start = source.index('static int pw_save(void) {')
        prewarm = source[start:source.index('static void pw_mark_bad(', start)]
        with tempfile.TemporaryDirectory(prefix='peanuts-cache-save-') as td:
            path = Path(td)
            src, exe = path / 'save.c', path / 'save'
            src.write_text(HARNESS.replace('PREWARM', prewarm))
            subprocess.run(['cc', '-std=c11', '-Wall', '-Wextra', '-Werror',
                            '-pthread', '-fsanitize=address,undefined',
                            '-I' + str(ROOT / 'engine/gfx/vk_android'), '-I' + str(ROOT / 'engine/include'),
                            str(src), target / 'release/librt_host.a',
                            '-ldl', '-lm', '-o', str(exe)], check=True)
            subprocess.run([str(exe)], cwd=td, check=True)


if __name__ == '__main__':
    unittest.main()
