"""Smoother next start (the quick menu's Peanuts tab, dev.peanuts.shaders.ShaderWatch): its backend dev.peanuts.shaders.HostWatch, the host's numbers
(crates/rt-vk-backend/src/pipeline/shaderwatch.rs) and learning on (crates/rt-pso/src/prewarm, whose tests and
crates/rt-vk-backend/tests/c_pipeline check what is kept, in which files and in which order): what the runs of a game used, made first and before the game starts at the
next start; the transform feedback capture pipelines too (engine/gfx/vk_android/vka_tf.c vka_tf_learned). The JVM part is skipped without a JDK."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
JAVA = REPO / 'app/src/main/java'
WATCH = JAVA / 'dev/peanuts/shaders/HostWatch.java'
COUNTS = JAVA / 'dev/peanuts/shaders/HostCounts.java'
CONTRACT = JAVA / 'dev/peanuts/shaders/ShaderWatch.java'
BRIDGE = JAVA / 'dev/peanuts/Bridge.java'
GAME = JAVA / 'dev/peanuts/app/GameActivity.java'
JVM_TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/shaders/HostCountsJvmTest.java'
PSO = REPO / 'engine/gfx/vk_android/vka_pso.c'
JNI = REPO / 'crates/rt-vk-backend/src/pipeline/shaderwatch.rs'
PREWARM = REPO / 'crates/rt-pso/src/prewarm'
THREADS = REPO / 'crates/rt-vk-backend/src/pipeline/prewarm.rs'
GUARD = REPO / 'crates/rt-gpu-hal/src/guard.rs'
TF = REPO / 'engine/gfx/vk_android/vka_tf.c'
CMAKE = REPO / 'app/host/CMakeLists.txt'


def read(p): return p.read_text(encoding='utf-8')


def body(src, head):
    """The braces' body of the definition that starts with head (a declaration of it, ending in ';' first, is passed over)"""
    i = src.index(head)
    while True:
        semi, brace = src.find(';', i), src.find('{', i)
        if brace >= 0 and (semi < 0 or brace < semi): break
        i = src.index(head, i + 1)
    j = brace
    depth = 0
    for k in range(j, len(src)):
        if src[k] == '{': depth += 1
        elif src[k] == '}':
            depth -= 1
            if not depth: return src[j:k + 1]
    raise AssertionError('no body after ' + head)


class Wiring(unittest.TestCase):
    def test_one_hook_in_the_game_activity(self):
        s = read(GAME)
        self.assertEqual(s.count('dev.peanuts.shaders.HostWatch.env(this, id, env);'), 1)
        line = [l for l in s.splitlines() if 'HostWatch.env(' in l][0]
        settings = s[s.index('private String settingsEnv('):]
        self.assertLess(settings.index('HostWatch.env('), settings.index('\n    }\n'))

    def test_the_backend_registers_and_learns_only_when_on(self):
        env = body(read(WATCH), 'public static void env(')
        self.assertIn('ShaderWatch.backend(INSTANCE);', env)
        self.assertIn('ShaderWatch.on(a, titleId)', env)
        self.assertIn('!dev.peanuts.build.ShaderCapture.active(a)', env)   # a preparation boot of Build is no play
        self.assertIn('env.removeIf(s -> s.startsWith("PN_SHADERWATCH="))', env)
        self.assertIn('static final String LINE = "PN_SHADERWATCH=1";', read(WATCH))
        self.assertIn('Bridge.shaderWatchLearnSafe(on)', body(read(WATCH), 'public void learning('))

    def test_the_contract_is_kept(self):
        c = read(CONTRACT)
        self.assertIn('public interface Backend', c)
        w = read(WATCH)
        self.assertIn('implements ShaderWatch.Backend', w)
        for m in ('boolean available(android.content.Context c, String titleId)', 'int learned()', 'int ready(android.content.Context c, String titleId)',
                  'void learning(android.content.Context c, String titleId, boolean on)'):
            self.assertIn(m, w)
        self.assertIn('static final int UNKNOWN = -1;', read(COUNTS))
        self.assertIn('public static final int UNKNOWN = -1;', c)

    def test_jni_names_match(self):
        b, j = read(BRIDGE), read(JNI)
        self.assertIn('public static native boolean shaderWatch(int[] out);', b)
        self.assertIn('public static native boolean shaderWatchLearn(boolean on);', b)
        kept = body(read(CMAKE).replace('(', '{').replace(')', '}'), 'foreach{sym')   # no C refers to them: the link must keep them
        for name, args in (('shaderWatch', 'env: *mut JNIEnv, _: jclass, out: jintArray,'), ('shaderWatchLearn', '_env: *mut JNIEnv, _: jclass, on: jboolean,')):
            self.assertIn(f'extern "system" fn Java_dev_peanuts_Bridge_{name}( {args} ) -> jboolean', ' '.join(j.split()))
            self.assertIn(f'Java_dev_peanuts_Bridge_{name}', kept.replace('}', ' ').split())


class OffMeansOff(unittest.TestCase):
    """Learning off: nothing of Smoother next start is read, written, ordered or waited for; the list and the prewarm are upstream's"""

    def setUp(self): self.s, self.threads = read(PSO), read(THREADS)

    def test_the_switch_is_the_environment(self):
        # PN_SHADERWATCH reaches the replay through rt-config (crates/rt-config parse.rs -> PnPsoConfig.shaderwatch), read once
        on = body(self.s, 'static int sw_on(void)')
        self.assertIn('PSO_CFG_GET(shaderwatch, false)', on)
        parse = read(REPO / 'crates/rt-config/src/parse.rs')
        self.assertIn('get_nonempty("PN_SHADERWATCH")', parse)
        self.assertIn('self.pso.shaderwatch = parse_c_bool', parse)

    def test_every_step_asks_the_switch(self):
        rust = read(PREWARM / 'mod.rs')
        self.assertIn('if learning() {\n            STATE.read_used();', rust)
        used = body(rust, 'pub fn used(hash: u64)')
        self.assertIn('if hash == 0 {\n        return;', used)
        self.assertIn('if learning() {\n        STATE.observe(hash, None, true);\n        STATE.use_one(hash, false);', used)
        self.assertIn('self.list_path().filter(|_| learning())', body(rust, 'fn save_used('))
        self.assertIn('!learning()', body(rust, 'fn made_capture('))
        learn = body(rust, 'fn learn(&self, on: bool)')
        self.assertLess(learn.index('self.read_used()'), learn.index('LEARNING.store('))   # the runs before's file first: no save merges without it
        begin = body(self.threads, 'fn begin(')
        self.assertIn('let learned = learning && known.used > 0', begin)   # a driver that does not prewarm makes nothing without it
        self.assertIn('list_plan(host, now.set, learned)', begin)
        self.assertIn('if full <= 0 && !explicit && learned {', body(read(GUARD), 'pub fn prewarm_plan('))
        launch = body(self.s, 'void vka_pso_prepare_launch(void)')
        self.assertIn('int sw = sw_on();', launch)
        self.assertIn('(seed || sw)', launch)
        self.assertIn('(vka_hal_defaults()->prewarm_startup || prewarm_set || sw)', launch)   # the HAL's prewarm_startup: off on Qualcomm's driver before 512.800

    def test_an_explicit_prewarm_off_wins(self):
        self.assertIn('list_plan(host, now.set, learned)', body(self.threads, 'fn begin('))   # now.set: DM_VK_PREWARM set explicitly (pso_prewarm_raw)
        self.assertIn('pn_guard_prewarm_plan(asked, set, own, learned)', body(self.threads, 'fn list_plan('))
        self.assertIn('if full <= 0 && !explicit && learned {', body(read(GUARD), 'pub fn prewarm_plan('))   # crates/rt-gpu-hal guard_tests.rs tests the answers
        self.assertIn('pso_prewarm_raw(&set);', body(self.s, 'static void ahead_look('))
        self.assertIn('(!prewarm_set || prewarm_raw > 0)', body(self.s, 'void vka_pso_prepare_launch(void)'))

    def test_old_pipelines_leave_the_game_its_memory(self):
        self.assertIn('if self.only && self.order.spares(i, available, least) {', body(self.threads, 'fn step('))   # crates/rt-pso pso_cache.rs tests when

    def test_no_cost_on_the_frame_path(self):
        # the lookups test one field of an entry they hold already; the record's hash is made by the prewarm thread, never by a draw
        entry = body(read(REPO / 'crates/rt-pso/src/pipeline_table.rs'), 'pub fn first_use(&self)')
        self.assertIn('match self.record.load(Relaxed) {\n            0 => 0,', entry)
        table = read(REPO / 'crates/rt-vk-backend/src/pipeline/table.rs')
        self.assertIn('prewarm::used(e.first_use());', body(table, 'fn draw('))
        self.assertIn('prewarm::used(e.first_use());', body(table, 'fn dispatch('))
        self.assertNotIn('Record', table)

    def test_the_switch_has_its_row(self):
        # peanuts-docs/reference/env_switches.tsv: the fork's switch, kept while vka_pso.c reads it (env_switches.py fork_rows); env-only until the Peanuts tab is open
        rows = [l.split('\t') for l in read(REPO / 'peanuts-docs/reference/env_switches.tsv').split('\n')]
        row = [r for r in rows if r[0] == 'PN_SHADERWATCH']
        self.assertEqual(len(row), 1)
        self.assertEqual(row[0][1], 'switch')
        self.assertIn('DM_VK_PREWARM_MEM_MB', row[0][2])
        self.assertIn('Extra environment', row[0][2])

    def test_the_memory_floor_never_waits(self):
        # on a driver that does not prewarm every thread stops below the floor, before the wait for the others (which would wait for a thread that stopped)
        step = body(self.threads, 'fn step(')
        floor = body(step, 'if prewarm_should_stop(')
        self.assertIn('return false;', floor)
        self.assertLess(step.index('if self.only {'), step.index('} else if !self.has_memory(host, first) {\n            return false;'))

    def test_the_start_counts_only_what_it_waits_for(self):
        self.assertIn('if startup::counting() {\n            startup::step();', body(self.threads, "impl Drop for Taken<'_>"))
        wait = body(self.threads, 'pub extern "C" fn pn_vkb_ahead_wait(')
        self.assertLess(wait.index('startup::counted();'), wait.index('WAITS_FOR_USED.store(false, SeqCst);'))

    def test_capture_pipelines_only_when_learning(self):
        table = read(REPO / 'crates/rt-vk-backend/src/pipeline/table.rs')
        self.assertIn('prewarm::made(kind, keys, key, (capture > 0).then_some(&layout), ns);', table)
        start = body(self.threads, 'fn begin(')
        self.assertIn('let captures = if learning && host.c.ahead.captures {\n        known.captures', start)
        self.assertIn('let used = order.hot_mesh + order.hot_other + captures;', start)   # made first and waited for, as the runs' other pipelines
        self.assertIn('if self.captures > 0 && !BUILDS.skipped() {', body(self.threads, 'fn step('))

    def test_a_capture_made_ahead_is_checked_at_its_first_draw(self):
        t = read(TF)
        self.assertIn('if (g_var[i].learned && !g_var[i].checked && !learned_holds(i)) continue;', body(t, 'static vka_shader *variant('))
        self.assertIn('int ok = st == 1 && !memcmp(&lay, &g_var[i].L, sizeof lay);', body(t, 'static int learned_holds(int i)'))
        self.assertIn('if (ok) g_var[i].checked = 1; else g_var[i].dead = 1;', body(t, 'static int learned_holds(int i)'))
        learned = body(t, 'vka_shader *vka_tf_learned(vka_shader *s, const vka_tf_layout *lay)')
        self.assertIn('if (!V.xfb || !s || !s->e) return NULL;', learned.splitlines()[1])
        self.assertEqual(t.count('.learned = 1;'), 1)   # only vka_tf_learned makes one
        self.assertIn('!g_var[i].dead', body(t, 'uint32_t *vka_tf_words('))


class Voice(unittest.TestCase):
    def test_no_em_dash(self):
        for p in (WATCH, COUNTS, JNI, JVM_TEST, *PREWARM.glob('*.rs')):
            self.assertNotIn('—', read(p), p.name)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Jvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory() as d:
            r = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(COUNTS), str(JVM_TEST)], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.shaders.HostCountsJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertIn('ok', r.stdout)


if __name__ == '__main__':
    unittest.main()
