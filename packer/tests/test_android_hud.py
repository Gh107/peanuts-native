"""The in-game overlay's label / value table (Hud, HudSettings, FrameStats, HistogramSpan in app/src/main/java/dev/peanuts/overlay; the hooks in
Overlay.java, MainActivity.java, SidePanel.java, GameActivity.java): the hooks are there, the preferences file is
Prefs', the maths run on a JVM, and the Android classes compile against android.jar. The JVM parts are skipped without a JDK, the compile check without android.jar."""
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
APP = REPO / 'app/src'
PEA = APP / 'main/java/dev/peanuts'
OV = PEA / 'overlay'
NX = APP / 'main/java/dev/peanuts/app'
TEST = APP / 'jvmtest/java/dev/peanuts/overlay/FrameStatsJvmTest.java'
ANDROID_JAR = Path.home() / 'Library/Android/sdk/platforms/android-36/android.jar'


def jar():
    j = os.environ.get('ANDROID_JAR')
    if j and Path(j).exists():
        return Path(j)
    if ANDROID_JAR.exists():
        return ANDROID_JAR
    for sdk in (os.environ.get('ANDROID_HOME'), os.environ.get('ANDROID_SDK_ROOT')):   # a machine whose SDK is elsewhere: its newest platform
        jars = sorted(Path(sdk).glob('platforms/android-*/android.jar')) if sdk else []
        if jars:
            return jars[-1]
    return None


class Wiring(unittest.TestCase):
    def test_hooks(self):
        o = (NX / 'Overlay.java').read_text()
        self.assertIn('&& !dev.peanuts.overlay.Hud.extra(ctx)) return null;', o)
        self.assertIn("boolean classic = dev.peanuts.overlay.Hud.classic(ctx);", o)
        self.assertIn("if (bat || !classic) readBattery();", o)
        self.assertIn('return dev.peanuts.overlay.Hud.table(ctx, s, rate, fresh, level, mainCap(), batTemp, batLevel, batteryState, rss, memTotal, memAvail, memLow);', o)
        self.assertRegex((NX / 'MainActivity.java').read_text(), r'Overlay\.rows\(this, box, null\);\n\s*dev\.peanuts\.overlay\.HudSettings\.rows\(this, box\);')
        sp = (NX / 'SidePanel.java').read_text(encoding='utf-8')
        self.assertIn('dev.peanuts.overlay.HudSettings.level(act, i);', sp)   # the in-game menu: the overlay as one slider
        self.assertRegex(sp, r'dev\.peanuts\.ui\.PanelPolish\.apply\(box\);')
        g = (NX / 'GameActivity.java').read_text()
        self.assertRegex(g, r'dev\.peanuts\.overlay\.Hud\.driver\(.*\);')
        for f, n in (('Overlay.java', 14), ('MainActivity.java', 3), ('GameActivity.java', 5)):   # the hooks in upstream's files, and no other line
            self.assertEqual(sum('dev.peanuts.overlay.Hud' in l for l in (NX / f).read_text().splitlines()), n, f + ': a hook added or gone; change the count with the hook')
        b = (PEA / 'Bridge.java').read_text()
        self.assertIn('public static native int frameTimes(float[] out);', b)
        self.assertIn('public static native void graphRect(int x, int y, int w, int h);', b)
        self.assertIn('public static native void graphBars(int n);', b)
        self.assertIn('Bridge.graphBars(bars)', (OV / 'HistogramSpan.java').read_text())
        self.assertIn('Java_dev_peanuts_Bridge_graphBars', (REPO / 'crates/rt-companion/src/graph.rs').read_text())
        self.assertIn('dev.peanuts.overlay.Hud.generator(gen);', o)   # the generator's name for the table and the pill (Native.frameGenBackend)
        self.assertIn('PILL_BARS = 6, PILL_FRAMES = 20;', (OV / 'Hud.java').read_text())
        self.assertIn('SECONDARY_SIZE = 1f, GRAPH_SIZE = 1f;', (OV / 'Hud.java').read_text())   # the pill in the in-game menu's look (#1201)
        self.assertIn('new ChipSpan(col)', (OV / 'Hud.java').read_text())
        self.assertIn('view.setBackground(new PillBg(radius));', (OV / 'Hud.java').read_text())
        self.assertIn('EDGE = dev.peanuts.ingame.Look.HAIRLINE', (OV / 'PillBg.java').read_text())   # the pill in the in-game menu's look (#1201)

    def test_graph_hook(self):
        n = (REPO / 'app' / 'src' / 'main' / 'cpp' / 'nxlaunch.c').read_text()
        self.assertRegex(n, r'#pragma weak peanuts_ovl_block')
        self.assertRegex(n, r'if \(peanuts_ovl_block\) peanuts_ovl_block\(slot, \(void \*\)p, p \? w : 0, p \? h : 0, stride\);')
        self.assertLess(n.index('if (peanuts_ovl_block)'), n.index('return nxhost_overlay_set(slot'))
        self.assertRegex((REPO / 'app' / 'host' / 'libnxhost.map').read_text(), r'peanuts_ovl_block;')
        cm = (REPO / 'app' / 'host' / 'CMakeLists.txt').read_text()
        for f in ('graphRect', 'graphPlain', 'graphSolid', 'graphBars', 'graphColumns', 'systemLatency', 'overlayCorner'):   # looked up by name: the link must keep them
            self.assertIn('Java_dev_peanuts_Bridge_' + f, cm)
        self.assertRegex(cm, r'peanuts_ovl_block peanuts_ovl_corner\b')
        self.assertIn('pn_graph_frame(Some(c::nxhost_overlay_set), Some(c::nxhost_overlay_state))', (REPO / 'crates/rt-companion/src/host.rs').read_text(encoding='utf-8'))
        v = (REPO / 'engine' / 'gfx' / 'vk_android' / 'vka_present.c').read_text()
        self.assertRegex(v, r'__attribute__\(\(weak\)\) int peanuts_ovl_corner\(int slot, int dflt\);')
        self.assertIn('.corner = peanuts_ovl_corner,', v)
        self.assertIn('public static native void overlayCorner(int corner);', (PEA / 'Bridge.java').read_text())
        h = (OV / 'Hud.java').read_text()
        for k in ('"pn_overlay_corner"', '"pn_overlay_scale"', '{"tl", "tr", "bl", "br", "tc", "bc"}', '{0, 1, 2, 3, 4, 6}', 'Bridge.overlayCorner(c)', 'new RelativeSizeSpan(scale / 100f)'):
            self.assertIn(k, h)
        self.assertIn('Java_dev_peanuts_Bridge_overlayCorner', (REPO / 'crates/rt-companion/src/graph.rs').read_text())
        self.assertIn('Java_dev_peanuts_Bridge_graphRect', (REPO / 'crates/rt-companion/src/graph.rs').read_text())
        # the host's side of these values: place() and its tests in the same file
        o = (REPO / 'crates/rt-vk-backend/src/present/overlay.rs').read_text(encoding='utf-8')
        for k in ('const RIGHT: c_int = 1;', 'const BOTTOM: c_int = 2;', 'const CENTER: c_int = 4;'):
            self.assertIn(k, o)
        self.assertIn('matches!(corner, 0..=4 | 6)', (REPO / 'crates/rt-companion/src/graph.rs').read_text())

    def test_pill_tag_keeps_the_table_tag(self):
        # #538 landing: the pill hides the build tag without writing overlay_tag=false for the table
        s = (OV / 'HudSettings.java').read_text()
        self.assertIn('if (pill && "tag".equals(k) && !"full".equals(preset)) e.remove("overlay_tag");', s)

    def test_custom_has_every_line(self):
        # Settings' sheet and the in-game menu offer the same switches: every line the style can show, written by the player's tap only
        s = (OV / 'HudSettings.java').read_text()
        self.assertIn('String[][][] all = {PILL_LINES, TABLE_LINES, CLASSIC_LINES};', s)
        self.assertIn('b.setOnClickListener(v -> { line(c, key, b.isChecked()); sync[0].run(); });', s)
        items = set(re.findall(r'"(\w+)"', re.search(r'String\[\] ITEMS = \{(.*?)\};', s)[1]))
        self.assertEqual(len(items), 12)
        own = set(re.findall(r'"(\w+)", "\w+"', re.search(r'PARENT = java\.util\.Map\.of\((.*?)\);', s)[1]))
        lines = set(re.findall(r'\{"([a-z]+)", "[^"]*", "[a-z-]+"\}', s[s.index('PILL_LINES = '):s.index('lines(Context c)')]))
        self.assertEqual(lines, items | own)   # no switch without a line, no line without a switch

    def test_pill(self):
        h = (OV / 'Hud.java').read_text()
        self.assertIn('return p.getString(STYLE, "table");', h)
        self.assertIn('return p.getString(CORNER, "pill".equals(style(p)) ? "tc" : "tr");', h)
        self.assertIn('return p.getString(PRESET, "pill".equals(style(p)) ? "normal" : HudSettings.DEFAULT_PRESET);', h)
        self.assertIn('if ("pill".equals(style)) return fit(c, pill(', h)
        self.assertIn('return fit(c, pill(c, p, rate, fresh, level, batTemp, batLevel, batteryState, memTotal, memAvail, memLow), Math.round(scale * PILL_BASE));', h)
        self.assertIn('PILL_MAX_WIDTH = 0.75f;', h)
        self.assertIn('getCurrentWindowMetrics().getBounds().width()', h)
        self.assertIn('if (pill) fitTo(view, view.getMeasuredWidth());', h)
        self.assertIn('return p.contains("overlay_tag") ? p.getBoolean("overlay_tag", true) : !"pill".equals(style(p));', h)
        g = (NX / 'GameActivity.java').read_text()
        self.assertEqual(g.count('dev.peanuts.overlay.Hud.tagOn(this)'), 2)
        self.assertNotIn('Prefs.overlayItem(this, "tag")', g)
        self.assertIn('PILL_BASE = 1.5f;', h)
        o = (NX / 'Overlay.java').read_text()
        self.assertIn('int[] pm = slot == 1 ? dev.peanuts.overlay.Hud.margins(view, h, this.inL, this.inT, this.inR) : null;', o)
        self.assertLess(o.index('Hud.margins(view'), o.index('int bw = w + inL + inR, bh = h + inT;'))
        self.assertIn('public static int[] margins(android.view.View view, int h, int l, int t, int r)', h)
        for k in ('icon(d, IconSpan.TEMP, lv)', 'icon(d, IconSpan.BATTERY, lv)', 'icon(d, IconSpan.RAM, lv)', 'GREY = dev.peanuts.ingame.Look.QUIET, ICON = dev.peanuts.ingame.Look.TEXT'):   # the pill in the in-game menu's look (#1201)
            self.assertIn(k, h)
        hud = (OV / 'Hud.java').read_text()
        self.assertIn('p.getBoolean("overlay_latency", false)', hud)
        self.assertIn('&& item(c, "latency");', hud)
        span = (OV / 'HistogramSpan.java').read_text()
        self.assertIn('{0xFF4CAF50, 0xFFFFC107, 0xFFF44336}', span)
        self.assertIn('PLAIN = 0xFFBDBDBD', span)                       # light grey bars for the pill and the table
        self.assertIn('new HistogramSpan(PILL_BARS, true)', (OV / 'Hud.java').read_text())
        self.assertRegex((REPO / 'crates/rt-companion/src/graph.rs').read_text(), r'\(true, _\) => 0xFFD54F,\s+\(_, true\) => 0xBDBDBD,\s+_ => 0x4CAF50,')   # the pill in the in-game menu's look (#1201)
        s = (OV / 'HudSettings.java').read_text()
        self.assertIn('PILL_MINIMAL = {"fps"}', s)
        self.assertIn('PILL_NORMAL = {"fps", "soc"}', s)   # the pill in the in-game menu's look (#1201)
        self.assertIn('PILL_FULL = {"fps", "graph", "frame", "latency", "low", "cpuusage", "gpu", "soc", "battery", "power", "memory"}', s)
        self.assertIn('STYLES = {"pill", "table", "classic"}, STYLE_NAMES = {"Pill", "Table", "Classic"}', s)
        self.assertIn('new String[] {"t", "b"}, () -> Hud.corner(p).substring(0, 1)', s)
        self.assertIn('new String[] {"l", "c", "r"}, () -> Hud.corner(p).substring(1)', s)
        labels = set(re.findall(r'"(\w+)"', re.search(r'String\[\] ITEMS = \{(.*?)\};', s)[1]))
        for name in ('PILL_MINIMAL', 'PILL_NORMAL', 'PILL_FULL'):
            block = s[s.index(name + ' = {'):]
            self.assertLessEqual(set(re.findall(r'"(\w+)"', block[:block.index('}')])), labels | {'low', 'frame', 'cpuusage'}, name)

    def test_overlay_controls(self):
        settings = (OV / 'HudSettings.java').read_text()
        self.assertIn('getBoolean("overlay_graph_bars", true)', settings)
        for style in ('PILL', 'TABLE', 'CLASSIC'):
            lines = settings.split(style + '_LINES = ', 1)[1].split(';', 1)[0]
            for key in ('graph', 'frame', 'latency', 'cpuusage', 'gpu'):
                self.assertIn('{"' + key + '",', lines, style)
        span = (OV / 'HistogramSpan.java').read_text()
        self.assertIn('canvas.drawLine(', span)
        self.assertIn('canvas.drawRect(', span)
        self.assertIn('Bridge.graphColumns(columns)', span)
        self.assertIn('bar = h * (FrameStats.bucketOf(c) * 8 / FrameStats.BUCKETS + 1) / 8;', span)   # the height the host gives them, or they would jump
        self.assertIn('getBoolean("overlay_graph_bars", true)', settings)   # columns until the player picks the line
        self.assertIn('Hud.followLine(fps)', (NX / 'GameActivity.java').read_text())
        self.assertIn('view.postOnAnimation(this)', span)
        self.assertIn('if (columns || following) return;', span)
        # A graph-only table has no text rows to supply its width.
        self.assertIn('if (r.hist != null) em = Math.max(em, 8f);', (OV / 'Hud.java').read_text())

    def test_table(self):
        # the table in the pill's look: its background with firmer corners, floating, the presets' rows, the power row, no throttle dot
        h = (OV / 'Hud.java').read_text()
        self.assertIn('radius = pill ? -1f : TABLE_CORNER_DP * dp;', h)
        self.assertIn('int gap = pill || table ? Math.round(FLOAT_DP * dp) : 0, side = Math.max(l, r);', h)
        self.assertIn('if (table) tableFitTo(view, view.getMeasuredHeight());', h)
        self.assertIn('java.util.Set<String> on = HudSettings.tableItems(preset(p));', h)
        self.assertIn('new RowSpan(r.label, r.value, r.icon, GREY, r.color, r.big, tableEm, lead, first, last)', h)
        self.assertIn('new HistogramSpan(tableEm / GRAPH_LINE, RowSpan.PAD / GRAPH_LINE, BARS, first, last)', h)
        self.assertIn('Bridge.graphSolid(solid)', (OV / 'HistogramSpan.java').read_text())
        self.assertIn('public static native void graphSolid(boolean on);', (PEA / 'Bridge.java').read_text())
        self.assertIn('Java_dev_peanuts_Bridge_graphSolid', (REPO / 'crates/rt-companion/src/graph.rs').read_text())
        rs = (OV / 'RowSpan.java').read_text()
        self.assertNotIn('BIG', rs)   # the fps value is the rows' size, medium
        self.assertIn('static int edge(float size)', rs)   # the same room above, below and at the sides
        self.assertIn('new Row(2, "", drv)', h)   # the driver: a centred caption, not counted in the width
        for k in ('IconSpan.TEMP', 'IconSpan.POWER', 'IconSpan.BATTERY', 'IconSpan.GAME', 'IconSpan.RAM'):
            self.assertIn(k, h)
        self.assertNotIn('TypefaceSpan("monospace")', h)
        self.assertIn('POWER = 3, GAME = 4', (OV / 'IconSpan.java').read_text())
        self.assertIn('PEANUT = 5', (OV / 'IconSpan.java').read_text())
        self.assertIn('case PEANUT:', (OV / 'IconSpan.java').read_text())
        self.assertIn('OFFICIAL_DRIVER_LABEL = "Peanuts-Turnip"', h)
        self.assertIn('OFFICIAL_ICON_COLOR = 0xFFFFFFFF', h)
        self.assertIn('public static void driver(String label, boolean official)', h)
        self.assertIn('Readiness.tag(pickedDir).equals(ran)', (NX / 'GameActivity.java').read_text())
        s = (OV / 'HudSettings.java').read_text()
        self.assertIn('TABLE_MINIMAL = {"fps", "graph"}', s)
        self.assertIn('TABLE_NORMAL = {"fps", "graph", "low", "frame", "soc", "power", "battery"}', s)
        self.assertNotIn('noPower', s)
        self.assertIn('float w = has.test("power") ? power(c, batteryState) : Float.NaN;', h)
        self.assertIn('Prefs.overlayItem(ctx, "power") && classic', (NX / 'Overlay.java').read_text())
        labels = set(re.findall(r'"(\w+)"', re.search(r'String\[\] ITEMS = \{(.*?)\};', s)[1]))
        for name in ('TABLE_MINIMAL', 'TABLE_NORMAL', 'TABLE_FULL', 'NORMAL'):
            block = s[s.index('    static final String[] ' + name + ' = {'):]
            self.assertLessEqual(set(re.findall(r'"(\w+)"', block[:block.index('}')])), labels | {'low', 'frame', 'cpuusage'}, name)
        # the switches a table preset ticks read what its rows show
        norm = s[s.index('    static final String[] NORMAL = {'):]
        for k in ('fps', 'graph', 'soc', 'battery', 'power'):
            self.assertIn('"%s"' % k, norm[:norm.index('}')])

    def test_peanuts_md(self):
        # the hook list and the status log were one file, PEANUTS.md: Bridge.frameTimes is named in the log only
        t = (REPO / 'peanuts-docs/development/hooks.md').read_text() + (REPO / 'peanuts-docs/project/status-log.md').read_text()
        for w in ('Hud.extra', 'Hud.table', 'HudSettings.rows', 'Hud.driver', 'SidePanel.java', 'Bridge.frameTimes', 'peanuts_ovl_block', 'graph.rs', 'peanuts_ovl_corner'):
            self.assertIn(w, t)

    def test_prefs_file_name(self):
        p = (NX / 'Prefs.java').read_text()
        m = re.search(r'static SharedPreferences of\(Context c\) \{ return open\(c, "(\w+)"\); \}', p)
        self.assertIsNotNone(m)
        self.assertIn('PREFS = "%s";' % m.group(1), (OV / 'Hud.java').read_text())
        self.assertIn('return c.getSharedPreferences(name, Context.MODE_MULTI_PROCESS)', p)
        self.assertIn('"overlay_" + key', p)


@unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'no JDK')
class FrameStatsJvm(unittest.TestCase):
    def test_stats(self):
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-Xlint:all', '-Werror', '-encoding', 'UTF-8', '-d', d, str(PEA / 'ui/GameStats.java'), str(OV / 'FrameStats.java'), str(TEST)], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)
            r = subprocess.run(['java', '-cp', d, 'dev.peanuts.overlay.FrameStatsJvmTest'], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), 'ok')


@unittest.skipUnless(shutil.which('javac') and jar(), 'no JDK or android.jar')
class Compiles(unittest.TestCase):
    def test_android_classes(self):
        srcs = [OV / n for n in ('Hud.java', 'HudSettings.java', 'HistogramSpan.java', 'IconSpan.java', 'RowSpan.java', 'ChipSpan.java', 'PillBg.java', 'SocTemp.java', 'SocZones.java', 'FrameStats.java')] + [PEA / 'Bridge.java', PEA / 'ui/PanelPolish.java', PEA / 'ingame/Look.java']   # the pill in the in-game menu's look (#1201)
        srcs.append(PEA / 'ui/GameStats.java')   # the table's power row reads watts as the bottom stats page does
        srcs.append(PEA / 'ui/DeviceStats.java')   # Hud.gpuText reads kgsl load % and clock via DeviceStats
        srcs.append(PEA / 'local/RoomState.java')   # Bridge.localRoomSafe parses with dev.peanuts.local.RoomState (Peanuts Local)
        with tempfile.TemporaryDirectory() as d:
            c = subprocess.run(['javac', '-encoding', 'UTF-8', '-Xlint:-deprecation', '-cp', str(jar()), '-d', d] + [str(s) for s in srcs], capture_output=True, text=True)
            self.assertEqual(c.returncode, 0, c.stderr)


if __name__ == '__main__':
    unittest.main()
