"""BuildMemory.plan() and BuildMemory.planShaders() (BuildMemoryJvmTest) and their wiring in PackService.java.
The JVM part is skipped without a JDK."""
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SRC = REPO / 'app/src/main/java/dev/peanuts/build/BuildMemory.java'
TEST = REPO / 'app/src/jvmtest/java/dev/peanuts/build/BuildMemoryJvmTest.java'
SERVICE = REPO / 'app/src/ondevice/java/dev/peanuts/app/PackService.java'


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class BuildMemoryJvm(unittest.TestCase):
    def test_jvm(self):
        with tempfile.TemporaryDirectory(prefix='build_memory_') as tmp:
            r = subprocess.run(
                ['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', tmp, str(SRC), str(TEST)],
                capture_output=True, text=True,
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            r = subprocess.run(
                ['java', '-Dstdout.encoding=UTF-8', '-cp', tmp, 'dev.peanuts.build.BuildMemoryJvmTest'],
                capture_output=True, text=True, encoding='utf-8',
            )
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


class PackServiceWiring(unittest.TestCase):
    def test_low_memory_prepare(self):
        src = SERVICE.read_text(encoding='utf-8')
        self.assertIn('Prefs.lowMemoryBuild(this)', src)
        self.assertIn('.forBuild(lowMemory)', src)
        self.assertIn('boolean besideOk = !lowMemory', src)
        self.assertIn('lowMemory ? engine.run(tool, argv, log.getPath()) : runSplitWithRustCutover', src)
        self.assertIn('PackEngine.setenv("DM_SPLIT_LOW_MEMORY", lowMemory && s.equals("split") ? "1" : "0")', src)

    def test_uses_plan_shaders_and_no_val(self):
        src = SERVICE.read_text(encoding='utf-8')
        # modShaders() resets DMSH_VK_NO_VAL so a prior shaders step cannot leak into it
        self.assertIn('{"SPIRV_VAL", "libSPIRV-Tools-shared.so"}, {"DMSH_VK_NO_VAL", "0"},', src)
        # noVal gates both planShaders() and DMSH_VK_NO_VAL in the step runner
        self.assertIn('final int cpuWorkers = engine.simulated() ? 4 : CpuCores.shaderWorkers();', src)
        no_val_decl = 'final boolean noVal = s.equals("shaders") && !checking && !j.tryAnyway();'
        self.assertIn(no_val_decl, src)
        self.assertIn('final BuildMemory.Plan mem = (noVal', src)
        self.assertIn('BuildMemory.planShaders(ramMb, availMb, j.memLevel(s), cpuWorkers)', src)
        self.assertIn('BuildMemory.plan(ramMb, availMb, j.memLevel(s), cpuWorkers)', src)
        val_line = 'PackEngine.setenv("SPIRV_VAL", "libSPIRV-Tools-shared.so");'
        no_val_line = 'PackEngine.setenv("DMSH_VK_NO_VAL", noVal ? "1" : "0");'
        self.assertEqual(src.count(no_val_line), 1)
        self.assertIn(val_line + '\n        ' + no_val_line, src)
        # checking keeps validation on even if env.txt sets DMSH_VK_NO_VAL=1
        env_loop = 'PackJobPlanner.readEnvAssignments(new File(od, "env.txt"))'
        check_guard = 'if (checking) PackEngine.setenv("DMSH_VK_NO_VAL", "0");'
        self.assertIn(check_guard, src)
        self.assertLess(src.index(env_loop), src.index(check_guard))


if __name__ == '__main__':
    unittest.main()
