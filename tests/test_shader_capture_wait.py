"""The build's wait for a capture start (RuntimeShaders.capture, "Finishing graphics setup"): the method itself, run on the JVM against a phone made of a clock and
one ":game" process. #3400: the game's side gave its reason and ended 0.85 s after its start, before the first look a second in; the build waited 30 s for a
start that was over, and said only "could not start the game"."""
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
BUILD = ROOT / 'app/src/main/java/dev/peanuts/build'


def cut(source, start, end):
    return source[source.index(start):source.index(end)]


HARNESS = r'''
import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
public class CaptureWaitTest {
    static final String TAG = "t";
    static final long CAPTURE_MS = 150_000, START_MS = 30_000;
    // the phone: a clock, and a ":game" process that lives from starts to ends (ms after its start) and writes files on the way
    static long now, starts, ends, shaderAt; static String reason; static File dir; static boolean started, killed;
    static final class SystemClock { static long elapsedRealtime() { return now; } static void sleep(long ms) { long to = now + ms; while (now < to) { now += 50; tick(); } } }
    static void tick() {
        if (!started || killed) return;
        try {
            if (now >= shaderAt) for (int i = 0; i < 2; i++) Files.write(new File(dir, i + ".glslc").toPath(), new byte[1]);
            if (reason != null && now >= ends) { ShaderCapture.failure(dir, reason); reason = null; }
        } catch (IOException e) { throw new UncheckedIOException(e); }
    }
    static boolean gameAlive() { return started && !killed && now >= starts && now < ends; }
    static boolean ended(long from) { return started && now >= ends; }   // Android's record of it
    static void endGame() { killed = true; }
    static final class Log { static void w(String t, String m) { said.add(m); } }
    static List<String> said = new ArrayList<>();
    static final class Intent {}
    static final class Ctx { void startActivity(Intent i) { started = true; } }
    static Ctx c = new Ctx();
    static final class Prepare { static final String RETRY_SHARE = "RETRY"; interface Progress { void on(int pct, String detail); } }
    static String captureKeys(Ctx c, String id) { return ""; }
    static final class ShaderCapture {
        static Intent intent(Ctx c, String t, File g, File p, File d, File s, String k) { return new Intent(); }
        static void failure(File d, String why) throws IOException { Files.write(error(d).toPath(), why.getBytes(StandardCharsets.UTF_8)); }
        WORDS
    }
    CAPTURED
    CAPTURE
    static String run(long s, long e, long shaders, String why) throws Exception {
        dir = Files.createTempDirectory("cw").toFile(); File work = new File(dir, "work"); dir = new File(work, "glslc_capture");
        now = 1000; starts = now + s; ends = now + e; shaderAt = now + shaders; reason = why; started = killed = false; said.clear();
        long t0 = now; String r;
        try { r = String.valueOf(new CaptureWaitTest().capture("0100", work, new File("g"), new File("p"), 2, (p, d) -> {}, () -> false)); }
        catch (IOException x) { r = x.getMessage(); }
        if (started && !killed) throw new AssertionError("the game's process is always ended");
        return (now - t0) / 1000 + " s: " + r;
    }
    static void is(String got, String want) { if (!got.equals(want)) throw new AssertionError("got  " + got + "\nwant " + want); }
    public static void main(String[] a) throws Exception {
        final long NEVER = Long.MAX_VALUE / 4;
        is(run(100, NEVER, 20_000, null), "20 s: true");   // the shaders come
        is(run(100, 850, NEVER, "why it stopped"), "1 s: Finishing graphics setup stopped. RETRY\nwhy it stopped");   // #3400: over before the first look, with its reason
        String notReady = ShaderCapture.notReady("Missing: Placed memory maps, Swapchain", true, "[readiness] 0100: FAIL");
        is(run(100, 850, NEVER, notReady), "1 s: This phone is not ready for the game, so its graphics setup cannot finish. Missing: Placed memory maps, Swapchain."
                + " Another GPU driver may have it: pick one in Settings › GPU driver, then tap Retry.\n[readiness] 0100: FAIL");
        is(ShaderCapture.notReady("Missing: Swapchain", false, "x"), "This phone is not ready for the game, so its graphics setup cannot finish. Missing: Swapchain.\nx");
        is(run(100, 850, NEVER, null), "1 s: false");   // a crash as short, without a reason: the end is seen, the caller says that it stopped before it got any
        is(run(5_000, 9_000, NEVER, null), "9 s: false");   // a start that takes its time, then ends
        is(run(NEVER, NEVER, NEVER, null), "31 s: Finishing graphics setup could not start the game. RETRY");   // no process at all
        is(run(100, NEVER, NEVER, null), "151 s: false");   // it runs and compiles nothing
    }
}
'''


class ShaderCaptureWait(unittest.TestCase):
    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'JDK required')
    def test_the_wait_ends_with_the_game(self):
        rs = (BUILD / 'RuntimeShaders.java').read_text(encoding='utf-8')
        sc = (BUILD / 'ShaderCapture.java').read_text(encoding='utf-8')
        words = cut(sc, '    private static final String NOT_READY', '    static File error(File dir)') + '    static File error(File dir) { return new File(dir, "capture-error.txt"); }\n'
        captured = cut(rs, '    static File captureDir(File work)', '    /**\n     * Captures the game')
        capture = cut(rs, '    boolean capture(String titleId', '    /** Points the packer')
        with tempfile.TemporaryDirectory(prefix='capture-wait-') as td:
            path = Path(td) / 'CaptureWaitTest.java'
            path.write_text(HARNESS.replace('WORDS', words).replace('CAPTURED', captured).replace('CAPTURE\n', capture + '\n'), encoding='utf-8')
            subprocess.run(['javac', '-encoding', 'UTF-8', str(path)], check=True)
            r = subprocess.run(['java', f'-Djava.io.tmpdir={td}', '-Dfile.encoding=UTF-8', '-Dstderr.encoding=UTF-8', '-cp', td, 'CaptureWaitTest'], capture_output=True, text=True, encoding='utf-8')
            self.assertEqual(r.returncode, 0, r.stderr)

    def test_android_is_asked_for_the_end(self):
        rs = (BUILD / 'RuntimeShaders.java').read_text(encoding='utf-8')
        ended = cut(rs, '    private boolean ended(long from)', '    private boolean gameAlive()')
        self.assertIn('am.getHistoricalProcessExitReasons(c.getPackageName(), 0, 16)', ended)
        self.assertIn('if (e.getTimestamp() < from) break;', ended, 'an earlier run of the game is not this start')
        game = (ROOT / 'app/src/main/java/dev/peanuts/app/GameActivity.java').read_text(encoding='utf-8')
        self.assertIn('fail(dev.peanuts.build.ShaderCapture.notReady("Missing: " + String.join(", ", failTitles), otherDriver, readinessLine));', game)


if __name__ == '__main__':
    unittest.main()
