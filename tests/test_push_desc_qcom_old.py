"""The profile key push_desc_qcom_old (games/README.md): on Qualcomm's own driver before 512.800 (the HAL's qcom_old), `off` makes the Android replay create draw and
compute pipeline layouts without push descriptors, as the default of DM_VK_PUSH_DESC (crates/rt-vk-backend/src/diag/host/replay_pipelines.rs layout_device, crates/rt-vk-backend/src/pipeline/layouts.rs). Untitled Goose Game, Sea of
Stars, Hollow Knight: Silksong and TRIANGLE STRATEGY set it (#888, #907, c3b1393e, #1153) until the replay's rule for those drivers replaced it (descriptor
writes one thread at a time, DM_VK_DESC_LOCK in vka_dev.c): no profile sets it now, and the key stays readable as a fallback that forces descriptor sets
there (off cost Breath of the Wild about 45 % more replay CPU on 512.676). The player's own DM_VK_PUSH_DESC line (env.txt, Extra environment) still wins both ways.

Checked here: game.py's values and macro, the macro for every real profile, the generic host's runtime profile field (gen_runtime_profile.py), what vka_pso.c
hands the layouts' maker, and what that makes of it, against the expression before the switch (V.push_desc && ndesc <= V.max_push) over every driver state, and the
auto_defaults.rs rule (the [auto] line) agreeing with its default."""
from pathlib import Path
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
from native_tools import ROOT, host_hal_lib  # noqa: E402

GAME = ROOT / 'games/game.py'
GEN = ROOT / 'engine/peanuts/profile/gen_runtime_profile.py'
PSO = ROOT / 'crates/rt-vk-backend/src/diag/host/replay_pipelines.rs'
AUTO = ROOT / 'crates/rt-gpu-hal/src/auto_defaults.rs'
SET = ('010006E0230AC000', '01007820196A6000')   # the driver rule (DM_VK_DESC_LOCK) replaced it for Untitled Goose Game, Sea of Stars, Hollow Knight: Silksong and
# TRIANGLE STRATEGY; Tales of Eternia Remastered (a sprite drawn from the font and UI atlases) and Red Dead Redemption (a vkResetCommandBuffer crash in the opening)
# still go wrong on Qualcomm's driver before 512.800 with the rule on, so their profiles keep the key (each game's README.md, the author's reruns)
ID = '0100000000F0F000'
TSV = ('title_id\t' + ID + '\nname\tTest\nprogram_id\t' + ID + '\nmodules\tmain\nromfs_marker\tromfs.img\n'
       'mem_reserve\t0x100000\nmem_alias\t0x100000\nmem_stack\t0x100000\napp_pool\t0x100000\n')


def header(rows=None, title=ID):
    """(exit code, output, the DM_GAME_PUSH_DESC_QCOM_OLD_OFF lines) of game.py header: a synthetic profile with these rows, or a real one (rows None)"""
    with tempfile.TemporaryDirectory() as d:
        env = dict(os.environ)
        if rows is not None:
            Path(d, title).mkdir()
            (Path(d, title) / 'game.tsv').write_text(TSV + rows)
            env['DM_GAMES_DIR'] = d
        out = Path(d, 'game.h')
        r = subprocess.run([sys.executable, str(GAME), 'header', title, str(out)], env=env, capture_output=True, text=True)
        lines = [ln for ln in out.read_text().splitlines() if 'PUSH_DESC_QCOM_OLD' in ln] if out.exists() else []
    return r.returncode, (r.stderr + r.stdout).strip(), lines


class GameKey(unittest.TestCase):
    def test_unset_is_on(self):
        self.assertEqual(header('')[::2], (0, ['#define DM_GAME_PUSH_DESC_QCOM_OLD_OFF 0']))

    def test_values(self):
        self.assertEqual(header('push_desc_qcom_old\ton\n')[::2], (0, ['#define DM_GAME_PUSH_DESC_QCOM_OLD_OFF 0']))
        self.assertEqual(header('push_desc_qcom_old\toff\n')[::2], (0, ['#define DM_GAME_PUSH_DESC_QCOM_OLD_OFF 1']))

    def test_rejected(self):
        for v in ('0', '1', 'yes', 'OFF'):
            rc, out, _ = header(f'push_desc_qcom_old\t{v}\n')
            self.assertNotEqual(rc, 0, v)
            self.assertIn('push_desc_qcom_old must be on or off', out, v)

    def test_real_profiles(self):   # on (0) for every game: the driver rule (DM_VK_DESC_LOCK) serves them
        titles = sorted(p.name for p in (ROOT / 'games').iterdir() if re.fullmatch(r'[0-9A-F]{16}', p.name) and (p / 'game.tsv').exists())
        self.assertGreater(len(titles), 100)
        for t in titles:
            rc, out, lines = header(None, t)
            self.assertEqual(rc, 0, f'{t}: {out}')
            self.assertEqual(lines, [f'#define DM_GAME_PUSH_DESC_QCOM_OLD_OFF {int(t in SET)}'], t)


READ = r'''
#include "profile_rt.h"
#include <stdio.h>
int main(int argc, char **argv) {   // the field at its offset in the host's own struct, from a profile.bin the generator wrote
    static unsigned char b[sizeof(dm_game_profile_t)]; FILE *f = fopen(argv[1], "rb");
    if (!f || fread(b, 1, sizeof b, f) != sizeof b) return 2;
    printf("%u\n", ((const dm_game_profile_t *)b)->push_desc_qcom_old_off); return 0;
}
'''


@unittest.skipUnless(shutil.which('cc'), 'needs a C compiler')
class RuntimeProfile(unittest.TestCase):   # the generic host's profile.bin carries the value (gen_runtime_profile.py; all fields: check-runtime-profile.sh)
    def test_value(self):
        with tempfile.TemporaryDirectory() as d:
            c = Path(d, 'read.c'); c.write_text(READ)
            subprocess.run(['cc', '-std=gnu11', '-Wall', '-Werror', '-I', str(GEN.parent), '-o', str(Path(d, 'read')), str(c)], check=True)
            Path(d, 'games', ID).mkdir(parents=True); (Path(d, 'games', ID) / 'game.tsv').write_text(TSV + 'push_desc_qcom_old\toff\n')
            env = dict(os.environ, DM_GAMES_DIR=str(Path(d, 'games')))
            for title, want in ((ID, 1), ('01007EF00011E000', 0), ('010013C00E930000', 0)):   # (a synthetic profile that sets the key; Breath of the Wild, Silksong: no row)
                out = Path(d, title + '.bin')
                subprocess.run([sys.executable, str(GEN), 'profile', title, str(out)], check=True, capture_output=True, env=env)
                got = subprocess.run([str(Path(d, 'read')), str(out)], check=True, capture_output=True, text=True).stdout
                self.assertEqual(int(got), want, title)


PROG = r'''
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "pn_gpu_hal.h"
#include "pn_pso.h"
#include "pn_vk_backend.h"
enum { VKA_DRV_QCOM = 8, VKA_DRV_TURNIP = 18 };   // VK_DRIVER_ID_QUALCOMM_PROPRIETARY, VK_DRIVER_ID_MESA_TURNIP
static PnBackendDefaults g_d;   // the HAL's defaults (vka_hal_defaults): push_desc_profile_off is Qualcomm's driver before 512.800
static const PnBackendDefaults *vka_hal_defaults(void) { return &g_d; }
#define PSO_LIVE_GET(f, def) VKA_ENV("DM_VK_PUSH_DESC", def)   // (only push_desc is read here)
#define VKA_ENV(k, def) (getenv(k) && *getenv(k) ? atoi(getenv(k)) : (def))
static struct { int push_desc, qcom_old; uint32_t max_push; } V;
static int make_set(void *d, const void *info, const void *a, uint64_t *out) { (void)d; (void)info; (void)a; *out = 1; return 0; }
static int push_now(uint32_t ndesc) {   // a layout of its own at every call: one binding, at a place no other has
    static uint16_t place;
    struct { uint8_t kind, desc; uint16_t binding; uint8_t set, flags; uint16_t count; uint8_t rest[16]; } bind = {1, 6, place++, 0, 0, (uint16_t)ndesc, {0}};
    PnLayoutShader s = {.binds = &bind, .bind_count = 1, .stage_bit = 1};
    const PnBackendDefaults *def = vka_hal_defaults();
    PnVkbLayoutDevice d = {.create_set = (void *)make_set, .create_layout = (void *)make_set, %(LINE)s};
    const void *set[8] = {(const void *)(uintptr_t)place};
    PnVkbLayout l;
    pn_vkb_layout_make(set, false, &s, 1, &d, &l);
    return l.push;
}
static int push_before(uint32_t ndesc) { return V.push_desc && ndesc <= V.max_push; }   // vka_pso.c before the switch (github/dev 393a90a43)
int main(void) {   // per state: the replay's push (now / before) and whether auto_defaults.rs gives DM_VK_PUSH_DESC=0
    static const int drivers[] = {VKA_DRV_QCOM, VKA_DRV_TURNIP, 9, 5};
    for (int d = 0; d < 4; d++) for (int qo = 0; qo < 2; qo++) for (int pd = 0; pd < 2; pd++) for (uint32_t mp = 0; mp <= 32; mp += 16) for (uint32_t nd = 1; nd <= 33; nd += nd %% 16 ? 5 : 1) {
        if (qo && drivers[d] != VKA_DRV_QCOM) continue;   // qcom_old (the HAL's) is only set for driverID 8 (vka_dev.c)
        V.push_desc = pd; V.qcom_old = qo; V.max_push = mp; g_d.push_desc_profile_off = qo;
        PnHalAutoRule r[16]; int rule = 0; size_t n = pn_hal_auto_rules(&g_d, &(PnHalAutoFacts){.prof_push_desc_off = DM_GAME_PUSH_DESC_QCOM_OLD_OFF}, r, 16);
        for (size_t i = 0; i < n; i++) if (!strcmp(r[i].key, "DM_VK_PUSH_DESC")) rule = 1 + !strcmp(r[i].val, "0");
        printf("%%d %%d %%d %%u %%u %%d %%d %%d\n", drivers[d], qo, pd, mp, nd, push_now(nd), push_before(nd), rule);
    }
    return 0;
}
'''


@unittest.skipUnless(shutil.which('cc'), 'needs a C compiler')
class LayoutPush(unittest.TestCase):   # what a layout made with vka_pso.c's own fields does
    @classmethod
    def setUpClass(cls):
        # Extract the exact layout_device() field rules from replay_pipelines.rs so drift fails loudly.
        src = PSO.read_text(encoding='utf-8')
        m = re.search(
            r'let push_desc = live\(\)\.map_or\(-1, \|l\| l\.push_desc\.load\(Relaxed\)\);\s*'
            r'.*?PnVkbLayoutDevice\s*\{(?P<body>.*?)\}\s*\}',
            src,
            re.S,
        )
        assert m, 'layout_device() PnVkbLayoutDevice literal not found in replay_pipelines.rs'
        body = m.group('body')
        push_most = re.search(r'push_most:\s*if\s*\(f\.flags\s*&\s*FACT_PUSH_DESC\)\s*!=\s*0\s*\{\s*f\.max_push\s*\}\s*else\s*\{\s*0\s*\}', body)
        push_val = re.search(r'push:\s*push_desc,', body)
        push_broken = re.search(r'push_broken:\s*def\.push_desc_force_off,', body)
        push_prof = re.search(r'push_profile_off:\s*\(f\.flags\s*&\s*FACT_PUSH_DESC_QCOM_OLD_OFF\)\s*!=\s*0\s*&&\s*def\.push_desc_profile_off,', body)
        assert push_most and push_val and push_broken and push_prof, f'unexpected layout_device() fields: {body}'
        line = '.push_most = V.push_desc ? V.max_push : 0, .push = PSO_LIVE_GET(push_desc, -1), .push_broken = def->push_desc_force_off, .push_profile_off = DM_GAME_PUSH_DESC_QCOM_OLD_OFF && def->push_desc_profile_off'
        cls.tmp = tempfile.TemporaryDirectory()
        cls.bins, lib = {}, host_hal_lib()
        for prof in (0, 1):
            c = Path(cls.tmp.name, f'p{prof}.c')
            c.write_text(f'#define DM_GAME_PUSH_DESC_QCOM_OLD_OFF {prof}\n' + PROG % {'LINE': line})
            b = Path(cls.tmp.name, f'p{prof}')
            subprocess.run(['cc', '-std=gnu11', '-Wall', '-Werror', '-I', str(ROOT / 'engine/include'), '-o', str(b), str(c), str(lib), '-lpthread', '-ldl', '-lm'], check=True)
            cls.bins[prof] = b

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def rows(self, prof, player=None):
        env = {k: v for k, v in os.environ.items() if k != 'DM_VK_PUSH_DESC'}
        if player is not None: env['DM_VK_PUSH_DESC'] = player
        out = subprocess.run([str(self.bins[prof])], env=env, capture_output=True, text=True, check=True).stdout
        return [tuple(int(x) for x in ln.split()) for ln in out.splitlines()]

    def test_without_the_key_as_before(self):   # every driver, every device state: the same push as before the switch, and no [auto] line
        rows = self.rows(0)
        self.assertGreater(len(rows), 100)
        for drv, qo, pd, mp, nd, now, before, rule in rows:
            self.assertEqual(now, before, (drv, qo, pd, mp, nd))
            self.assertEqual(rule, 0, (drv, qo, pd, mp, nd))

    def test_with_the_key(self):   # off only on Qualcomm before 512.800; the [auto] line exactly there
        for drv, qo, pd, mp, nd, now, before, rule in self.rows(1):
            self.assertEqual(now, 0 if qo else before, (drv, qo, pd, mp, nd))
            self.assertEqual(rule, 2 if qo else 0, (drv, qo, pd, mp, nd))

    def test_player_wins(self):
        for drv, qo, pd, mp, nd, now, before, rule in self.rows(1, '1'): self.assertEqual(now, before)   # back on for the profile's games
        for prof in (0, 1):
            for drv, qo, pd, mp, nd, now, before, rule in self.rows(prof, '0'): self.assertEqual(now, 0)   # off on any driver
            for drv, qo, pd, mp, nd, now, before, rule in self.rows(prof, ''): self.assertEqual(now, 0 if prof and qo else before)   # empty = unset


DEV = ROOT / 'engine/gfx/vk_android/vka_dev.c'


class DescLock(unittest.TestCase):   # the driver rule that replaces the key: descriptor writes one thread at a time on the same drivers (DM_VK_DESC_LOCK)
    def test_default_is_the_old_driver(self):
        src = DEV.read_text()
        self.assertIn('vka_desc_lock_on = set ? (dl != 0) : vka_hal_defaults()->desc_lock;', src)
        self.assertIn('add(d.desc_lock, c"DM_VK_DESC_LOCK", 1,', AUTO.read_text())
        hal = (ROOT / 'crates/rt-gpu-hal/src/defaults.rs').read_text(encoding='utf-8')
        self.assertIn('let old = qcom_driver_before_512_800(input.driver_id, input.driver_version);', hal)
        self.assertIn('desc_lock: old || mali_r49,', hal)   # the HAL's rule: Qualcomm's driver before 512.800, and Arm's Mali r49 and newer (defaults_tests.rs checks both)

    def test_installed_before_the_encoder(self):   # the encoder copies the vk table's push entry (vka_enc_install): it must copy the locked one
        src = DEV.read_text()
        self.assertLess(src.index('desc_lock_install(pdr.driverName);'), src.index('vka_enc_install();'))
        body = src[src.index('static void desc_lock_install('):]
        body = body[:body.index('\n}\n')]
        self.assertIn('vk.vkUpdateDescriptorSets = desc_upd;', body)
        self.assertIn('vk.vkCmdPushDescriptorSetKHR = desc_push;', body)


if __name__ == '__main__':
    unittest.main()
