"""PEANUTS (issue #120): the rewrite beside the split and the shaders (RewriteBesidePlan.java, app/src/ondevice; PackService runs it through RewriteBeside):
only where the memory plan gives the full worker count (14 GB and more), never after a low-memory kill, for the full check or with the simulated engine, never
without a worker program, and only while the split or the shaders are still to do; PN_REWRITE_BESIDE=0 turns it off. The command writes its pid and becomes the
worker running the rewrite step's own tool and argv. PackService waits for it before the pack step. Since 0.1.11 the phone's total memory decides too (BuildMemory
keeps 4 workers from 10 GB on, and an 11 GB phone's rewrite beside was killed for memory on 0.1.10), and a rewrite beside that failed runs again first and alone,
one memory level down, before the step it failed is given up (PackService.besideFailed). Skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = REPO / 'app/src/ondevice/java/dev/peanuts/app/RewriteBesidePlan.java'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/app/RewriteBesidePlanJvmTest.java'
SERVICE = REPO / 'app/src/ondevice/java/dev/peanuts/app/PackService.java'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class Plan(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = Path(tempfile.mkdtemp(prefix='rewrite_beside_'))
        subprocess.run(['javac', '-d', str(cls.tmp / 'classes'), str(SRC), str(TEST)], check=True)
        r = subprocess.run(['java', '-cp', str(cls.tmp / 'classes'), 'dev.peanuts.app.RewriteBesidePlanJvmTest'], capture_output=True, text=True, check=True)
        cls.out = dict(l.split(' ', 1) for l in r.stdout.splitlines())

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def test_only_with_the_memory_for_both(self):
        self.assertEqual(self.out['16gb'], 'true')
        self.assertEqual(self.out['16gb_on'], 'true')
        self.assertEqual(self.out['total_unknown'], 'true', 'the workers decide when the total is not known')
        for k in ('12gb', '11gb_4_workers', '8gb', 'killed_before'):
            self.assertEqual(self.out[k], 'false', k)

    def test_measured_lets_the_free_memory_decide(self):
        """PN_REWRITE_BESIDE_MEASURED=1: an 8 GB phone runs the rewrite beside when its peak, a reserve and one worker fit in the memory free now"""
        self.assertEqual(self.out['measured_8gb_4500_free'], 'true')
        for k in ('measured_8gb_3900_free', 'measured_free_unknown', 'measured_killed_before', 'measured_switch_0', 'measured_off_8gb_9000_free'):
            self.assertEqual(self.out[k], 'false', k)
        self.assertEqual(self.out['workers'], '2,1,0,4,0,0', 'as many workers as fit beside the peak and the reserve, at most the plan\'s')

    def test_never_beside_when_the_rust_rewriter_takes_it(self):
        """Beside the split the rewrite is pack_android.py's: Pokemon Legends: Arceus's ran past its 14 min split on the RG406V, where the Rust rewriter alone took 9 s"""
        src = (REPO / 'app/src/ondevice/java/dev/peanuts/app/PackService.java').read_text(encoding='utf-8')
        self.assertIn('if (besideOk && rustRewrites(j, dump, upRomfs, upMain)) {', src)
        self.assertIn('return RustPackCutover.decideRewritePack(dumpSpec, gameDir, "", "", envSnapshot(), !j.modArgs().isEmpty(), engine.simulated(),', src)
        self.assertIn('String dumpSpec = rustRewriteDump(j, dump, upMain);', src.split('private int runRewriteWithRustCutover(')[1], 'the cutover asks the same dump')

    def test_measured_caps_the_steps_beside(self):
        src = (REPO / 'app/src/ondevice/java/dev/peanuts/app/PackService.java').read_text(encoding='utf-8')
        self.assertIn('final int shaderWorkers = besideCap ? Math.min(mem.workers, besideWorkers) : mem.workers;', src)
        self.assertIn('RewriteBesidePlan.measuredWorkers(besideAvail, mem.workers)', src)

    def test_never_for_the_check_the_fake_engine_or_without_python(self):
        for k in ('checking', 'simulated', 'no_python', '16gb_off'):
            self.assertEqual(self.out[k], 'false', k)

    def test_only_with_something_to_run_beside(self):
        self.assertEqual(self.out['split_done'], 'true')   # the shaders are still to do
        self.assertEqual(self.out['both_done'], 'false')

    def test_command(self):
        self.assertEqual(self.out['cmd_shell'], '/system/bin/sh|-c|/w/ondevice/rewrite-beside.pid')
        self.assertEqual(self.out['cmd_worker'], '/system/bin/linker64|/data/x/python/bin/nxpack_worker|-c')
        self.assertEqual(self.out['cmd_tool'], '/repo/scripts/pack_android.py|/g.nup,--version,65536,--code-only')
        self.assertEqual(self.out['cmd_boot_runs_tool'], 'true')
        self.assertEqual(self.out['cmd_no_worker'], 'null')


class Service(unittest.TestCase):
    """PackService's wiring, read from its source: the step answers BESIDE, the loop goes on past it and waits for the rewrite before the pack, a stop ends it"""
    src = SERVICE.read_text(encoding='utf-8')

    def test_wiring(self):
        self.assertIn('RewriteBesidePlan.allowed(checking, engine.simulated(), pyLib, mem.workers, ramMb, besideAvail, j.memLevel(),', self.src)
        self.assertIn('if (fail == BESIDE) { save(j, true); continue; }', self.src)
        self.assertIn('String fail = joining ? joinBeside(j) : step(j, i);', self.src)
        self.assertRegex(self.src, r'while \(\(i = nextStep\(j\)\) >= 0\)')
        self.assertIn('stopBeside(j);', self.src)
        self.assertIn('RewriteBeside.stopLeftover(besidePid(j));', self.src)
        self.assertIn('PackEngine.setenv("PN_REWRITE_BESIDE_DONE", beside != null ? RewriteBeside.doneFile(besidePid(j)).getPath() : "")', self.src)

    def test_next_step_keeps_the_pack_after_the_rewrite(self):
        body = re.search(r'private int nextStep\(Job j\) \{(.*?)\n    \}', self.src, re.S).group(1)
        self.assertIn('PackJobPlanner.nextStepIndex(j.next(), beside != null, Job.STEPS, j::stepState)', body, 'the choice is PackJobPlanner\'s')
        planner = (REPO / 'app/src/ondevice/java/dev/peanuts/app/PackJobPlanner.java').read_text(encoding='utf-8')
        pick = re.search(r'static int nextStepIndex\(int nextIndex, boolean besideActive, String\[\] steps, Function<String, String> stepState\) \{(.*?)\n    \}', planner, re.S).group(1)
        self.assertIn('!steps[k].equals("pack")', pick, 'with the rewrite beside, the step after it is not the pack')

    def test_a_failed_rewrite_beside_runs_again_alone_before_the_step_fails(self):
        loop = self.src[self.src.index('while ((i = nextStep(j)) >= 0)'):]
        failed = loop[loop.index('if (fail != null) {\n'):]
        self.assertLess(failed.index('besideFailed(j, s)'), failed.index('j.fail('), 'asked before the job fails')
        self.assertIn('if (besideFailed(j, s)) { stepLog(j, "not failed yet: " + fail); save(j, true); continue; }', failed)
        body = re.search(r'private boolean besideFailed\(Job j, String step\) \{(.*?)\n    \}', self.src, re.S).group(1)
        self.assertIn('b != null && !b.process.isAlive() && b.process.exitValue() != 0', body, 'the process beside a failed split ended with an error')
        self.assertIn('besideFailed = false;', body, "joinBeside's answer is asked once")
        self.assertIn('j.memLevelUp("rewrite");', body, 'one level down: fewer workers, and RewriteBesidePlan.allowed is false from then on, so this happens once')
        self.assertIn('j.stepState("rewrite", "pending");', body)
        self.assertIn('Job.deleteTree(j.splitScan(this))', body, "the split's kept results hold the packages it left out")
        join = re.search(r'private String joinBeside\(Job j\) throws IOException \{(.*?)\n    \}', self.src, re.S).group(1)
        self.assertLess(join.index('if (code == 0) return null;'), join.index('besideFailed = true;'))

class MemoryByStep(unittest.TestCase):
    """An end for memory steps down the workers of the step it ended in, not of the steps after it (Job.memLevel(step), "mem_steps"): an end in the split had the
    shaders and the pack run on one worker for the rest of the job. RewriteBesidePlan and the log keep the job's count; a job from before the count by step
    takes its count for every step, as it did"""
    src = SERVICE.read_text(encoding='utf-8')
    job = (REPO / 'app/src/ondevice/java/dev/peanuts/app/Job.java').read_text(encoding='utf-8')

    def test_each_end_is_counted_for_its_step(self):
        self.assertNotIn('j.memLevelUp();', self.src, 'every end names its step')
        for call in ('j.memLevelUp(j.currentStep());', 'j.memLevelUp("rewrite");', 'j.memLevelUp(s);'): self.assertIn(call, self.src)
        self.assertIn('BuildMemory.plan(ramMb, availMb, j.memLevel(s), ', self.src, "a step's workers follow its own ends")
        self.assertIn('if (j.memLevel(s) > 0 && (s.equals("split") || s.equals("shaders")))', self.src)

    def test_the_job_keeps_both_counts(self):
        up = re.search(r'synchronized void memLevelUp\(String s\) \{(.*?)\n    \}', self.job, re.S).group(1)
        self.assertLess(up.index('int now = memLevel(s);'), up.index('o.put("mem_steps"'), "an older job's count is read before the count by step starts")
        self.assertIn('o.put("mem_level", memLevel() + 1);', up, "the job's own count goes on")
        self.assertIn('return by == null ? memLevel() : by.optInt(s, 0);', self.job, 'an older job: its count for every step')


if __name__ == '__main__':
    unittest.main()
