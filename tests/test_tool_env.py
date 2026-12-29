"""issue #3928: the packer's process outlives a job, and a line of one game's ondevice/env.txt (DM_GLSLC_CAPTURE: the folder of the shaders captured while that game ran)
stayed set for every game built after it: its shaders went into their split, whose tables were then never the profile's. PackEngine and ToolEnv run here with stand-ins
for Android's classes, and a step's start is PackService's own text (clearenv, the saved shaders' folder, env.txt). Skipped without a JDK."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = REPO / 'app/src/ondevice/java/dev/peanuts/app'
SERVICE = (APP / 'PackService.java').read_text(encoding='utf-8')

STUBS = {
    'android/content/Context.java': '''package android.content;
public class Context {
    public static class Assets { public java.io.InputStream open(String name) throws java.io.IOException { android.system.Os.pythonStarts(); throw new java.io.IOException(name); } }
    public Context getApplicationContext() { return this; }
    public Assets getAssets() { return new Assets(); }
    public java.io.File getFilesDir() { return new java.io.File("."); }
}''',
    'android/system/ErrnoException.java': 'package android.system;\npublic class ErrnoException extends Exception { }',
    'android/system/Os.java': '''package android.system;
public class Os {
    public static final java.util.Map<String, String> env = new java.util.TreeMap<>(java.util.Map.of("PATH", "/system/bin", "TMPDIR", "/data/cache"));
    public static String atStart;   // the environment when the packer first opens its files, right before it starts Python
    public static void pythonStarts() { if (atStart == null) atStart = env.toString(); }
    public static String getenv(String k) { return env.get(k); }
    public static void setenv(String k, String v, boolean over) throws ErrnoException { env.put(k, v); }
    public static void unsetenv(String k) throws ErrnoException { env.remove(k); }
}''',
    'android/util/Log.java': '''package android.util;
public class Log {
    public static int i(String t, String m) { return 0; }
    public static int w(String t, String m) { return 0; }
    public static int e(String t, String m, Throwable e) { return 0; }
}''',
    'dev/peanuts/app/BuildConfig.java': 'package dev.peanuts.app;\nfinal class BuildConfig { static final String NX_PACK_ENGINE = String.valueOf("native"); }',
    'dev/peanuts/app/Job.java': 'package dev.peanuts.app;\nfinal class Job { static void deleteTree(java.io.File f) { } }',
    'dev/peanuts/app/FakeEngine.java': '''package dev.peanuts.app;
final class FakeEngine implements PackEngine {
    public int run(String tool, String[] argv, String logPath) { return 0; }
    public void interrupt() { }
    public boolean simulated() { return true; }
}''',
}

DRIVER = '''package dev.peanuts.app;
import java.io.File;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
public final class ToolEnvDriver {
    static File files, log;
    static final PackEngine engine = PackEngine.create(new android.content.Context());
    static File getExternalFilesDir(String type) { return files; }
    static class Mem { int xlate = 4; }
    static String capped(String key, String value, int w, int x) { return value; }
    static void upgrade() {   // as PackService.upgrade: the shader upgrade before a game's start, the first tool of this process
@CLEAR_UPGRADE@
        PackEngine.setenv("DM_VK_UPGRADE_INPUTS", "x");
        engine.run("packer/vk_android_upgrade.py", new String[0], log.getPath());
    }
    static void step(String titleId, File od) throws IOException {   // as PackService.step, from its first variable on
        Mem mem = new Mem();
        int shaderWorkers = 4, besideWorkers = 4;
        boolean besideCap = false, lowMemory = false, checking = false;
        String s = "shaders";
@CLEAR_STEP@
        PackEngine.setenv("DM_GAME", titleId);
        PackEngine.setenv("DMSH_VK_XLATE_J", "4");
        PackEngine.setenv("TMPDIR", "/job/cache");
@BLOCK@
    }
    static void show(String what) {
        for (String k : new String[] {"DM_GAME", "DM_GLSLC_CAPTURE", "DM_NVN_SHDUMP_DIR", "DMSH_VK_XLATE_J", "DM_VK_UPGRADE_INPUTS", "PATH", "TMPDIR"})
            System.out.println(what + "\\t" + k + "\\t" + PackEngine.ENV.get(k) + "\\t" + android.system.Os.env.get(k));
    }
    public static void main(String[] a) throws Exception {
        files = new File(a[0], "files"); log = new File(a[0], "split.log");
        File isaac = new File(a[0], "A"), next = new File(a[0], "B"), saved = new File(files, "nvn_shdump/00.ctl");
        isaac.mkdirs(); next.mkdirs(); saved.getParentFile().mkdirs();
        Files.write(log.toPath(), new byte[0]); Files.write(saved.toPath(), new byte[0]);
        Files.write(new File(isaac, "env.txt").toPath(), "# a test\\nDM_GLSLC_CAPTURE=/A/glslc_capture\\nDMSH_VK_XLATE_J=6\\nPATH=/A/bin\\n".getBytes(StandardCharsets.UTF_8));
        upgrade();
        step("A", isaac); show("A");
        Files.delete(saved.toPath());
        step("B", next); show("B");
        step("A", isaac); show("A again");
        System.out.println("python\\tstart\\t" + android.system.Os.atStart);
    }
}
'''


def between(text, a, b):
    i = text.index(a)
    return text[i:text.index(b, i)]


def clear(body):   # what the method does about the variables of the tools before it (nothing: an empty line)
    return '\n'.join(re.findall(r'^ +engine\.clearenv\(\);', body[:body.index('PackEngine.setenv(')], re.M))


STEP, UPGRADE, MOD_SHADERS = (between(SERVICE, f'private {m}', '\n    }\n') for m in ('String step(Job j, int i)', 'void upgrade(Message m)', 'void modShaders(Message m)'))


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class TwoJobs(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with tempfile.TemporaryDirectory(prefix='tool_env_') as d:
            for name, text in STUBS.items():
                p = Path(d, 'src', name); p.parent.mkdir(parents=True, exist_ok=True); p.write_text(text, encoding='utf-8')
            block = between(STEP, '        File shd = new File(getExternalFilesDir(null), "nvn_shdump");', '        if (s.equals("shaders")')
            driver = Path(d, 'src/dev/peanuts/app/ToolEnvDriver.java')
            driver.write_text(DRIVER.replace('@CLEAR_STEP@', clear(STEP)).replace('@CLEAR_UPGRADE@', clear(UPGRADE)).replace('@BLOCK@', block), encoding='utf-8')
            src = [str(p) for p in Path(d, 'src').rglob('*.java')] + [str(APP / n) for n in ('PackEngine.java', 'PackJobPlanner.java', 'ToolEnv.java') if (APP / n).is_file()]
            r = subprocess.run(['javac', '-encoding', 'UTF-8', '-d', f'{d}/classes', *src], capture_output=True, text=True)
            assert r.returncode == 0, r.stderr
            r = subprocess.run(['java', '-cp', f'{d}/classes', 'dev.peanuts.app.ToolEnvDriver', d], capture_output=True, text=True)
            assert r.returncode == 0, r.stderr
            cls.folder, cls.out = d, {tuple(l.split('\t')[:2]): l.split('\t')[2:] for l in r.stdout.splitlines()}

    def both(self, job, key, value):   # what a run is given (PackEngine.ENV), and the process's own environment (native code, and the processes a tool starts)
        self.assertEqual(self.out[job, key], [str(value).replace('None', 'null')] * 2, (job, key))

    def test_the_job_gets_its_own_lines(self):
        for job in ('A', 'A again'):
            self.both(job, 'DM_GLSLC_CAPTURE', '/A/glslc_capture')
            self.both(job, 'DMSH_VK_XLATE_J', 6)   # over the step's own value

    def test_the_next_game_does_not(self):
        self.both('B', 'DM_GAME', 'B')
        self.both('B', 'DM_GLSLC_CAPTURE', None)
        self.both('B', 'DMSH_VK_XLATE_J', 4)

    def test_nothing_else_stays(self):
        self.both('A', 'DM_VK_UPGRADE_INPUTS', None)
        self.both('A', 'DM_NVN_SHDUMP_DIR', Path(self.folder, 'files', 'nvn_shdump'))
        self.both('B', 'DM_NVN_SHDUMP_DIR', None)   # its folder is empty by then

    def test_the_process_gets_its_own_values_back(self):
        self.assertEqual(self.out['A', 'PATH'], ['/A/bin', '/A/bin'])
        self.assertEqual(self.out['B', 'PATH'], ['null', '/system/bin'])
        self.both('B', 'TMPDIR', '/job/cache')

    def test_python_starts_without_a_tools_variables(self):   # its copy of the environment stays for every later run (dm_pack.c RUNNER)
        self.assertEqual(self.out['python', 'start'], ['{PATH=/system/bin, TMPDIR=/data/cache}'])


class Service(unittest.TestCase):
    def test_every_tool_starts_from_a_clear_environment(self):
        """clearenv() before the first setenv of each method that sets variables for a tool, and no other method sets one"""
        sets = 0
        for body in (STEP, UPGRADE, MOD_SHADERS):
            name = body[:body.index('(')]
            self.assertEqual(body.count('engine.clearenv();'), 1, name)
            self.assertLess(body.index('engine.clearenv();'), body.index('PackEngine.setenv('), name)
            sets += body.count('PackEngine.setenv(')
        self.assertEqual(SERVICE.count('PackEngine.setenv('), sets)


if __name__ == '__main__':
    unittest.main()
