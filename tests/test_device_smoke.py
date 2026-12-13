"""scripts/device_smoke.py: the parts that need no device: a route as a phone plays it (android_ rows over the shared ones), a game log's numbers, a run's
reach, hang and window from its "stats" answers, the verdict of baseline against candidate runs, and the report's "Tested on:" block. The runs themselves need a
device with the game and are run by hand (devenv or a contributor's own phone)."""
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(REPO / 'scripts'))
import device_smoke as ds  # noqa: E402
import pr_ready  # noqa: E402

ROUTE = 'save\tsaves/title\nkeys\tf1000:A\nsecs\t110\nreach\t2400@60\nwindow\t60\t40\nshots\t70,95\nhang\t20\n'

LOG = '''[nxlaunch] build peanuts-native-0.2.0-dev \u00b7 signer 0000000000000000
[nxlaunch] env DM_SAVE=/sdcard/Android/data/app/files/saves-smoke/0100152000022000
[nxlaunch] env DM_BUILD_COMMIT=86357b585abc
[nxlaunch] env DM_VK_DRIVER=/data/user/0/app/files/gpu_drivers/Turnip_T30/
[nxlaunch] [readiness] 0100152000022000: PASS; Adreno (TM) 740, Vulkan 1.4.359; driver Turnip public driver (26.3.0), driver ID 18, version 0x6802063
[dm] DM_CTL: reading key presses and screenshot requests from /sdcard/Android/data/app/files/ctl.txt
[dm] [RED] gfx: mtl_bw not yet on Android (NVN → Vulkan replay)
[dm] [RED] fs: 0x1f open failed for /a/b/c.bin after 12 tries
[dm] [nvn] timing up to frame 300: frame time p50 16.71 / p95 17.69 / max 27.98 ms (299 frames); frame work p50 16.64
[dm] [nvn] timing up to frame 3900: frame time p50 16.70 / p95 17.50 / max 20.00 ms (299 frames)
[dm] [nvn] timing up to frame 4200: frame time p50 16.90 / p95 18.10 / max 21.00 ms (299 frames)
[dm] [vk] ctl: stats at frame 4210, last 60 frames: 59.9 fps (59.9 presented), 16.70 ms a frame
[dm] [vk] pace up to frame 4486 (5.0 s): interval 1 100 %; 59.8 fps; GPU busy p50/p90 4.1/4.5 ms
[dm] [gate] DM_VK_B=0.5: its default before epoch 5, which this game's baseline 4 has not taken
[dm] [vk] shader 00ff00ff00ff00ff not in the shader library
'''


def ticks(*pairs):   # (second, frame) as the "stats" answers give them
    return [{'at': s, 's': float(s), 'frame': f} for s, f in pairs]


def run(**kw):
    r = {'exit': 'stopped', 'error': None, 'red': {}, 'gates': [], 'missing_shaders': 0, 'fence_hangs': 0, 'timing': [], 'ticks': []}
    r.update(kw)
    return r


class Routes(unittest.TestCase):
    def test_shared_rows(self):
        r = ds.read_route(ROUTE)
        self.assertEqual((r['save'], r['keys'], r['secs'], r['reach'], r['window'], r['shots'], r['hang']),
                         ('saves/title', 'f1000:A', 110.0, (2400, 60.0), (60.0, 40.0), [70.0, 95.0], 20.0))

    def test_android_rows_win(self):
        r = ds.read_route(ROUTE + 'android_keys\tf1500:A,f1900:A\nandroid_reach\t2400@90\nandroid_save\tmenu\nandroid_secs\t140\n')
        self.assertEqual((r['save'], r['keys'], r['reach'], r['secs']), ('menu', 'f1500:A,f1900:A', (2400, 90.0), 140.0))
        self.assertEqual(r['window'], (60.0, 40.0))   # a row without an android_ one stays shared

    def test_phone_only(self):   # a route with only android_ rows (the Mac skips it): read as a phone plays it, the defaults for the rest
        r = ds.read_route('# phone only\nandroid_save\tnew\nandroid_keys\tf900:A\nandroid_reach\t1200@60\n')
        self.assertEqual((r['save'], r['keys'], r['reach'], r['secs'], r['window']), ('new', 'f900:A', (1200, 60.0), 90.0, None))
        with self.assertRaises(ds.Stop) as e:
            ds.read_route('android_save\tnew\n')
        self.assertIn('no android_reach row', str(e.exception))

    def test_refused(self):
        for text, why in ((ROUTE + 'android_reach\t90\n', 'android_reach <TAB>'),   # the pull request's own rule (pr_ready.route_problems)
                          ('save\trun\nreach\t100@30\n', 'android_save'),          # a Mac build's save: the phone needs its own
                          (ROUTE + 'android_shots\t130\n', 'after the run ends')):
            with self.subTest(why=why), self.assertRaises(ds.Stop) as e:
                ds.read_route(text)
            self.assertIn(why, str(e.exception))

    def test_committed_routes(self):   # every profile's route reads, or names the one row a phone still needs
        for f in sorted((REPO / 'dm/games').glob('*/smoke.tsv')):
            with self.subTest(route=f.parent.name):
                try: ds.read_route(f.read_text(encoding='utf-8'), f.parent.name)
                except ds.Stop as e: self.assertIn('android_save', str(e))


class Logs(unittest.TestCase):
    def test_read_log(self):
        x = ds.read_log(LOG)
        self.assertEqual((x['build'], x['commit'], x['driver'], x['gpu'], x['vulkan']), ('peanuts-native-0.2.0-dev', '86357b585abc', 'Turnip_T30', 'Adreno (TM) 740', '1.4.359'))
        self.assertEqual(x['red'], {'gfx: mtl_bw not yet on Android (NVN → Vulkan replay)': 1, 'fs: # open failed for <path> after # tries': 1})
        self.assertEqual(x['gates'], ['[gate] DM_VK_B=0.5: its default before epoch 5, which this game\'s baseline 4 has not taken'])
        self.assertEqual((x['missing_shaders'], x['fence_hangs'], x['crash']), (1, 0, None))
        self.assertEqual(x['timing'][1], (3900, 16.70, 17.50))
        self.assertEqual(x['pace'], [(4486, 5.0, 59.8)])

    def test_window_reach_hang(self):
        route = ds.read_route(ROUTE)
        r = run(ticks=ticks((0, 0), (55, 3300), (60, 3600), (100, 6000)), timing=ds.read_log(LOG)['timing'])
        j = ds.judge_run(r, route)
        self.assertEqual((j['reached'], j['hang_at_s'], j['fps'], j['frame_p50'], j['frame_p95']), (True, None, 60.0, 16.8, 17.8))
        late = ds.judge_run(run(ticks=ticks((0, 0), (60, 2000), (100, 4400))), route)
        self.assertFalse(late['reached'])
        hung = ds.judge_run(run(ticks=ticks((0, 0), (10, 0), (40, 0), (50, 900), (60, 900), (75, 900), (80, 1000))), route)
        self.assertEqual(hung['hang_at_s'], 50.0)   # no new frame for 20 s once frames came; the start's 0 frames are no hang
        self.assertEqual(ds.judge_run(run(ticks=ticks((0, 0), (60, 3600)), fence_hangs=1), route)['hang_at_s'], 'fence')
        late_read = run(ticks=[*ticks((0, 0), (60, 3600)), {'at': 100, 's': 103.7, 'frame': 6000}], timing=[],   # the 100 s answer read 3.7 s late
                        pace=[(3300, 5.0, 59.0), (3900, 5.0, 59.8), (5700, 5.0, 59.6), (6300, 5.0, 59.9)])
        self.assertEqual(ds.judge_run(late_read, route)['fps'], 59.7)   # the game's own pace lines inside the window (3600, 6000], not the late clock
        self.assertEqual(ds.judge_run(dict(late_read, pace=[]), route)['fps'], 54.9)   # without them, frames over the runner's seconds
        self.assertIsNone(ds.judge_run(run(exit='died', ticks=ticks((60, 3600), (100, 6000))), route)['fps'])   # a run that did not end by Stop has no window


class Verdict(unittest.TestCase):
    def setUp(self):
        self.route = ds.read_route(ROUTE)
        self.ok = run(reached=True, fps=59.8, frame_p95=17.7, red={'a #': 2})

    def test_same(self):
        status, why, known, d = ds.judge([self.ok, dict(self.ok, fps=59.6)], [dict(self.ok, fps=59.7), dict(self.ok, fps=59.9)], self.route)
        self.assertEqual((status, why, known), ('PASS', [], []))
        self.assertEqual(d['fps']['spread'], 0.2)

    def test_new_fail_and_known(self):
        died = dict(self.ok, exit='died', crash='Fatal signal 11')
        status, why, known, _ = ds.judge([self.ok], [died], self.route)
        self.assertEqual(status, 'NEW-FAIL'); self.assertIn('the game ended before the route did', why[0])
        status, why, known, _ = ds.judge([died], [dict(died, crash='Fatal signal 6')], self.route)   # the baseline ends too: known
        self.assertEqual((status, known), ('PASS', ['the game ended before the route did']))
        self.assertEqual(ds.judge([self.ok], [dict(self.ok, reached=False)], self.route)[0], 'NEW-FAIL')

    def test_regression(self):
        status, why, _, d = ds.judge([self.ok, self.ok], [dict(self.ok, fps=52.0, red={'a #': 1, 'b #': 4})], self.route)
        self.assertEqual(status, 'REGRESSION')
        self.assertTrue(any(x.startswith('fps 59.8 → 52') for x in why) and any('new [RED]' in x for x in why), why)
        self.assertEqual(d['new_red'], ['b #'])
        once = [dict(self.ok, red={'a #': 2, 'c #': 1}), dict(self.ok)]   # a kind only one candidate run prints (a periodic line): not new
        self.assertEqual(ds.judge([self.ok, self.ok], once, self.route)[3]['new_red'], [])
        noisy = [dict(self.ok, fps=50.0), dict(self.ok, fps=59.8)]   # a baseline that moves 9.8 fps by itself: twice that is the tolerance
        self.assertNotEqual(ds.judge(noisy, [dict(self.ok, fps=46.0)], self.route)[0], 'REGRESSION')
        self.assertEqual(ds.judge([self.ok], [dict(self.ok, frame_p95=21.0)], self.route)[0], 'REGRESSION')
        self.assertEqual(ds.judge([dict(self.ok, missing_shaders=3)], [dict(self.ok, missing_shaders=40)], self.route)[0], 'REGRESSION')

    def test_changed(self):
        status, why, _, d = ds.judge([self.ok], [dict(self.ok, gates=['[gate] DM_VK_X=1: its default'])], self.route)
        self.assertEqual((status, d['gates']['added']), ('CHANGED', ['[gate] DM_VK_X=1: its default']))


class Report(unittest.TestCase):
    def test_tested_on_block(self):
        ok = run(reached=True, fps=59.8, frame_p95=17.7)
        rep = {'device': {'model': 'AYN Thor', 'chip': 'QCS8550', 'ram_gib': 11, 'gpu': 'Adreno (TM) 740', 'driver': 'Turnip_T30', 'android': '13'}, 'order': 'ABBA', 'secs': 110.0,
               'baseline': {'apk': 'a.apk', 'commit': '86357b585abc'}, 'candidate': {'apk': 'b.apk', 'commit': '8299ad9ba123'},
               'games': {'0100152000022000': {'name': 'Mario Kart 8 Deluxe', 'status': 'PASS', 'route': ds.read_route(ROUTE),
                                              'runs': [dict(ok, side='baseline'), dict(ok, side='candidate')],
                                              'diff': ds.judge([ok], [ok], ds.read_route(ROUTE))[3]}}}
        text = ds.tested_on(rep)
        self.assertTrue(pr_ready.TESTED_LINE.search(text))   # the regress guardrail's own check finds it in a pull request body
        self.assertIn('Tested on: AYN Thor (QCS8550, 11 GiB RAM, Adreno (TM) 740, driver Turnip_T30, Android 13) with', text)   # chip and RAM, as the template asks
        self.assertIn('baseline 86357b585abc against candidate 8299ad9ba123, runs ABBA', text)
        del rep['device']['chip'], rep['device']['ram_gib']
        self.assertIn('Tested on: AYN Thor (Adreno (TM) 740, driver Turnip_T30, Android 13) with', ds.tested_on(rep))   # a stored report from before still reads
        self.assertIn('| Mario Kart 8 Deluxe (0100152000022000) | PASS | 1/1 → 1/1 | 59.8 → 59.8 | 17.7 → 17.7 | none | same | 0 → 0 |', text)


if __name__ == '__main__':
    unittest.main()
