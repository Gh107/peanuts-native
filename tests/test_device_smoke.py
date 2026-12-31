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
    def test_mac_run_routes_have_android_save_sources(self):
        for title, save in [('010047000E9AA000', 'new'), ('0100F2C0115B6000', 'opening-cave')]:
            with self.subTest(title=title):
                text = (REPO / 'games' / title / 'smoke.tsv').read_text(encoding='utf-8')
                self.assertIn('save\trun', text.splitlines())
                route = ds.read_route(text)
                self.assertEqual(route['save'], save)
                self.assertIsNotNone(route['reach'])
                if save != 'new':
                    self.assertTrue(route['keys'])
                    self.assertIsNotNone(route['window'])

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
        for f in sorted((REPO / 'games').glob('*/smoke.tsv')):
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
    def test_rejudge_saved_measurements(self):
        import json
        import tempfile
        from contextlib import redirect_stdout
        from io import StringIO
        from types import SimpleNamespace

        route = ds.read_route(ROUTE)
        runs = [run(n=i, side=side, ticks=ticks((60, 3600), (100, 4800)), shots={'70': 'obsolete'})
                for i, side in enumerate(('baseline', 'candidate'), 1)]
        rep = {'device': {}, 'order': 'AB', 'secs': 110, 'baseline': {'apk': 'a'}, 'candidate': {'apk': 'b'},
               'games': {'empty': {'name': 'Empty', 'status': 'ERROR', 'route': route, 'runs': []},
                         'game': {'name': 'Game', 'status': 'PASS', 'route': route, 'runs': runs}}}
        sample = 'gpuctr t_ms=1000 dt_ms=1000 ext_rd_by=900000000 ext_wr_by=0 gpu_cy=0 frag_cy=na tiler_cy=0\n'
        with tempfile.TemporaryDirectory() as tmp, redirect_stdout(StringIO()):
            root = Path(tmp)
            for r in runs:
                rd = root / 'game' / f'{r["n"]:02d}-{r["side"]}'
                rd.mkdir(parents=True)
                (rd / 'game.log').write_text('', encoding='utf-8')
                r['gpuctr'] = ds.parse_gpuctr(sample)
            (rd / 'gpuctr.txt').write_text(sample.replace('900000000', '1800000000'), encoding='utf-8')
            (rd / 'shot-70.png').write_bytes(b'broken')
            report = root / 'report.json'
            report.write_text(json.dumps(rep), encoding='utf-8')
            ds.cmd_rejudge(SimpleNamespace(folder=root))
            games = json.loads(report.read_text(encoding='utf-8'))['games']
            self.assertEqual(games['empty']['status'], 'ERROR')
            game = games['game']
            self.assertEqual(game['status'], 'REGRESSION')
            self.assertEqual([r['ext_rd_mb_per_frame'] for r in game['runs']], [30, 60])
            for r in game['runs']:
                self.assertNotIn('shots', r)
                self.assertTrue(set(r).isdisjoint({'timing', 'interval', 'pace', 'pace_perf', 'pace_cost',
                                                   'replay_stats', 'shadow', 'pass_ends'}))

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


class Telemetry(unittest.TestCase):
    def test_parse_telemetry_discharging_qualcomm(self):
        raw = (
            'bat_status=Discharging\n'
            'bat_temp=285\n'
            'bat_current_now=-750000\n'
            'bat_voltage_now=4000000\n'
            'VmHWM:\t 1228800 kB\n'
            'VmRSS:\t 1048576 kB\n'
            'RssAnon:\t 524288 kB\n'
            'RssFile:\t 512000 kB\n'
            'RssShmem:\t 12288 kB\n'
            'cpu_policy=policy0:3532800:3532800\n'
            'cpu_policy=policy6:4320000:4320000\n'
            'gpu_gpuclk=680000000\n'
            'gpu_max_gpuclk=1100000000\n'
            'gpu_thermal_pwrlevel=0\n'
        )
        t = ds.parse_telemetry(raw)
        self.assertEqual(t['bat_status'], 'Discharging')
        self.assertEqual(t['bat_temp_c'], 28.5)
        self.assertEqual(t['power_w'], 3.0)
        self.assertEqual(t['rss_mib'], 1024.0)
        self.assertEqual(t['hwm_mib'], 1200.0)
        self.assertEqual(t['rss_anon_mib'], 512.0)
        self.assertFalse(t['cpu_capped'])
        self.assertEqual(t['gpu_mhz'], 680)
        self.assertEqual(t['gpu_max_mhz'], 1100)
        self.assertEqual(t['gpu_thermal_pwrlevel'], 0)
        self.assertFalse(t['throttled'])

    def test_parse_telemetry_charging_and_caps(self):
        raw = (
            'bat_status=Charging\n'
            'bat_temp=310\n'
            'bat_current_now=1500000\n'
            'bat_voltage_now=4200000\n'
            'cpu_policy=policy0:2400000:3532800\n'
        )
        t = ds.parse_telemetry(raw)
        self.assertNotIn('power_w', t)
        self.assertEqual(t['bat_temp_c'], 31.0)
        self.assertTrue(t['cpu_capped'])
        self.assertTrue(t['throttled'])

    def test_parse_telemetry_ma_mv_and_missing_nodes(self):
        raw = 'bat_status=Discharging\nbat_current_now=-600\nbat_voltage_now=4000\n'
        t = ds.parse_telemetry(raw)
        self.assertEqual(t['power_w'], 2.4)
        self.assertNotIn('throttled', t)

    def test_parse_env(self):
        raw = (
            'bat_status=Discharging\n'
            'screen_brightness=121\n'
            'screen_brightness_mode=0\n'
            'fan_mode=0\n'
            'performance_mode=null\n'
            'cpu_policy=policy0:3532800:3532800\n'
            'gpu_max_gpuclk=1100000000\n'
            'gpu_thermal_pwrlevel=0\n'
        )
        e = ds.parse_env(raw)
        self.assertEqual(e['bat_status'], 'Discharging')
        self.assertEqual(e['screen_brightness'], 121)
        self.assertEqual(e['screen_brightness_mode'], 0)
        self.assertEqual(e['fan_mode'], 0)
        self.assertIsNone(e['performance_mode'])
        self.assertFalse(e['cpu_capped'])
        self.assertEqual(e['gpu_max_mhz'], 1100)

    def test_read_log_and_judge_run_telemetry(self):
        log_with_iv = LOG + '[dm] [nvn] frame interval up to frame 3900: >16.7ms 2 / 299 frames, p99 18.20 ms\n'
        x = ds.read_log(log_with_iv)
        self.assertEqual(x['interval'], [(3900, 18.20)])
        route = ds.read_route(ROUTE)
        tks = [
            {'at': 0, 's': 0.0, 'frame': 0, 'tel': {'power_w': 9.0, 'bat_temp_c': 25.0, 'rss_mib': 200.0, 'throttled': True}},   # warmup: ignored
            {'at': 60, 's': 60.0, 'frame': 3600, 'tel': {'power_w': 2.5, 'bat_temp_c': 30.0, 'rss_mib': 500.0, 'hwm_mib': 510.0, 'throttled': False}},
            {'at': 90, 's': 90.0, 'frame': 5400, 'tel': {'power_w': 3.5, 'bat_temp_c': 32.0, 'rss_mib': 520.0, 'hwm_mib': 530.0, 'throttled': False}},
            {'at': 100, 's': 100.0, 'frame': 6000, 'tel': {'power_w': 3.0, 'bat_temp_c': 33.5, 'rss_mib': 530.0, 'hwm_mib': 540.0, 'throttled': True}},
        ]
        j = ds.judge_run(run(ticks=tks, timing=x['timing'], interval=x['interval']), route)
        self.assertEqual(j['frame_p99'], 18.20)
        self.assertEqual(j['power_w'], 3.0)
        self.assertEqual(j['mw_per_frame'], 50.0)
        self.assertEqual((j['temp_start_c'], j['temp_end_c'], j['temp_delta_c'], j['temp_peak_c']), (30.0, 33.5, 3.5, 33.5))
        self.assertEqual((j['rss_start_mib'], j['rss_end_mib'], j['rss_drift_mib'], j['rss_peak_mib']), (500.0, 530.0, 30.0, 540.0))
        self.assertEqual(j['rss_drift_mib_per_min'], 45.0)
        self.assertEqual((j['throttled_ticks'], j['throttled_at_s']), (1, 100))

    def test_judge_telemetry_regressions_and_spread(self):
        route = ds.read_route(ROUTE)
        base = [
            run(reached=True, fps=60.0, frame_p95=17.0, frame_p99=18.0, power_w=2.5, mw_per_frame=41.7, temp_delta_c=2.0, temp_end_c=30.0, rss_drift_mib=10.0, rss_peak_mib=500.0, throttled_ticks=0),
            run(reached=True, fps=59.8, frame_p95=17.2, frame_p99=18.2, power_w=2.6, mw_per_frame=43.5, temp_delta_c=2.2, temp_end_c=30.2, rss_drift_mib=12.0, rss_peak_mib=504.0, throttled_ticks=0),
        ]
        # Clean pass
        st, _, _, _ = ds.judge(base, [dict(base[0])], route)
        self.assertEqual(st, 'PASS')
        # Power regression
        st, why, _, _ = ds.judge(base, [dict(base[0], mw_per_frame=53.5, power_w=3.21)], route)
        self.assertEqual(st, 'REGRESSION')
        self.assertTrue(any('mw_per_frame' in w for w in why), why)
        # Temp regression
        st, why, _, _ = ds.judge(base, [dict(base[0], temp_delta_c=5.5)], route)
        self.assertEqual(st, 'REGRESSION')
        self.assertTrue(any('temp_delta_c' in w for w in why), why)
        # RSS drift regression
        st, why, _, _ = ds.judge(base, [dict(base[0], rss_drift_mib=90.0)], route)
        self.assertEqual(st, 'REGRESSION')
        self.assertTrue(any('rss_drift_mib' in w for w in why), why)
        # Throttling is CHANGED, not REGRESSION
        st, why, _, _ = ds.judge(base, [dict(base[0], throttled_ticks=3)], route)
        self.assertEqual(st, 'CHANGED')
        self.assertTrue(any('throttling' in w for w in why), why)

    def test_report_with_telemetry(self):
        import tempfile
        route = ds.read_route(ROUTE)
        b = run(side='baseline', n=1, reached=True, fps=60.0, frame_p50=16.6, frame_p95=17.2, frame_p99=18.1, power_w=2.6, mw_per_frame=43.3, temp_start_c=28.0, temp_end_c=31.0, temp_delta_c=3.0, rss_start_mib=500.0, rss_end_mib=505.0, rss_drift_mib=5.0, rss_peak_mib=512.0)
        c = dict(b, side='candidate', n=2, power_w=3.4, mw_per_frame=56.7, temp_end_c=34.5, temp_delta_c=6.5, rss_end_mib=620.0, rss_drift_mib=120.0)
        _, _, _, d = ds.judge([b], [c], route)
        rep = {
            'device': {'model': 'AYN Odin3', 'chip': 'CQ8725S', 'ram_gib': 15, 'gpu': 'Adreno 830', 'driver': 'Turnip_V39', 'android': '15', 'env': {'bat_status': 'Discharging', 'fan_mode': 0, 'cpu_capped': False}},
            'order': 'AB', 'secs': 110.0,
            'baseline': {'apk': 'a.apk', 'commit': 'aaaa'}, 'candidate': {'apk': 'b.apk', 'commit': 'bbbb'},
            'games': {'0100000000010000': {'name': 'Super Mario Odyssey', 'status': 'REGRESSION', 'route': route, 'runs': [b, c], 'diff': d}},
        }
        with tempfile.TemporaryDirectory() as td:
            out = Path(td)
            ds.write_report(rep, out)
            md = (out / 'report.md').read_text(encoding='utf-8')
            self.assertTrue(pr_ready.TESTED_LINE.search(md))
            self.assertIn('Power (W / mW/f)', md)
            self.assertIn('Temp Δ (°C)', md)
            self.assertIn('RSS drift (MiB)', md)
            self.assertIn('Env: bat_status=Discharging, fan_mode=0, cpu_capped=False', md)
            self.assertIn('56.7 mW/f', md)


    def test_read_ext_fallback(self):
        dev = ds.Device('serial', 'dev.nxnative.android.peanutscore')
        calls = []
        def fake_read(path, as_app=False):
            calls.append((path, as_app))
            return b'from-shell' if not as_app else b'from-app'
        dev.read = fake_read
        self.assertEqual(dev.read_ext('/sdcard/Android/data/p/files/ctl/status.json'), b'from-shell')
        self.assertEqual(calls, [('/sdcard/Android/data/p/files/ctl/status.json', False)])

        calls.clear()
        def fake_read_fallback(path, as_app=False):
            calls.append((path, as_app))
            return None if not as_app else b'from-app'
        dev.read = fake_read_fallback
        self.assertEqual(dev.read_ext('/sdcard/Android/data/p/files/ctl/status.json'), b'from-app')
        self.assertEqual(calls, [('/sdcard/Android/data/p/files/ctl/status.json', False), ('/sdcard/Android/data/p/files/ctl/status.json', True)])

    def test_fan_mode_settings_and_cli(self):
        dev = ds.Device('serial', 'dev.nxnative.android.peanutscore')
        seen = []
        dev.sh = lambda cmd, timeout=180: (seen.append(cmd), '5' if 'settings get' in cmd else '')[1]
        self.assertEqual(dev.get_setting('fan_mode'), '5')
        dev.put_setting('fan_mode', '0')
        self.assertIn('settings put system fan_mode 0', seen[-1])

    def test_parse_env_args(self):
        self.assertEqual(ds._parse_env_args(['DM_VK_CHUNK=600', 'DM_VK_DRIVER=/a/b']), ['DM_VK_CHUNK=600', 'DM_VK_DRIVER=/a/b'])
        for bad in (['NO_EQUALS'], ['=val'], ['DM_SAVE=/tmp/x']):
            with self.assertRaises(ds.Stop):
                ds._parse_env_args(bad)

    def test_driver_override_wins(self):
        log_drv = LOG + '[nxlaunch] env DM_VK_DRIVER=/data/user/0/app/files/gpu_drivers/mainline-turnip-V32\n'
        self.assertEqual(ds.read_log(log_drv)['driver'], 'mainline-turnip-V32')
        log_sys = LOG + '[nxlaunch] env DM_VK_DRIVER=system\n'
        self.assertEqual(ds.read_log(log_sys)['driver'], 'system')

    def test_route_sets_and_soak(self):
        self.assertEqual(ds.expand_games('0100000000010000, mali-core,0100abc'), ['0100000000010000', '010015100B514000', '0100B99019412000', '0100ABC'])
        for g in {g for x in ds.route_sets().values() for g in x}: self.assertTrue((REPO / 'games' / g / 'smoke.tsv').is_file(), g)   # every set's game has its route
        r = ds.soak(ds.read_route(ROUTE), 30)
        self.assertEqual((r['secs'], r['window'], r['reach'], r['shots']), (1800.0, (60.0, 1740.0), (2400, 60.0), [70.0, 95.0]))
        self.assertEqual(ds.soak(ds.read_route('save\tnew\nreach\t1800@60\n'), 2)['window'], (60.0, 60.0))   # no window: from the reach second
        with self.assertRaises(ds.Stop): ds.soak(ds.read_route(ROUTE), 1)

    def test_shadow_copies(self):   # vka_perf.c's "shadow pool" line after each pace line: MB copied and time in the syncs a frame, the window's median
        log = ''.join(f'[dm] [vk] pace up to frame {f} (5.0 s): interval 2 100 %; 30.0 fps; GPU busy p50/p90 20.0/30.0 ms\n'
                      f'[dm] [vk] shadow pool (5.0 s): slabs=3 syncs=150 fast_skips=10 (0.1 slabs a sync) pages_copied=900 hot_chunks=2; a frame: copied {mb} MB, sync {ms} ms\n'
                      for f, mb, ms in ((3500, 9.0, 0.9), (3800, 2.0, 0.2), (4100, 2.4, 0.3), (4400, 2.2, 0.25)))
        x = ds.read_log(log)
        self.assertEqual(x['shadow'][0], (3500, 9.0, 0.9))
        j = ds.judge_run(run(ticks=ticks((60, 3600), (100, 6000)), **{k: x[k] for k in ('pace', 'shadow')}), ds.read_route(ROUTE))
        self.assertEqual((j['shadow_mb_per_frame'], j['shadow_cpu_ms']), (2.2, 0.25))   # 3500 is before the window
        self.assertEqual(ds.read_log(log.replace('; a frame: copied', '; old line'))['shadow'], [])   # older builds print no per-frame part

    def test_pass_end_causes(self):   # vka_perf.c's "pass ends" line a window: causes summed over the route window, a frame; unnamed ends counted
        log = ('[dm] [vk] pass ends up to frame 3500 (150 frames, 900 ends): targets 600, barrier 300\n'
               '[dm] [vk] pass ends up to frame 3800 (300 frames, 3600 ends): targets 2400, barrier 900, bar_hazard 300; flags area_crop 30\n'
               '[dm] [vk] pass ends up to frame 4100 (300 frames, 3630 ends): targets 2400, barrier 900, bar_hazard 300, unknown 30\n'
               '[dm] [vk] pass ends up to frame 4400 (300 frames, 0 ends): none\n')
        x = ds.read_log(log)
        self.assertEqual(x['pass_ends'][1], (3800, 300, {'targets': 2400, 'barrier': 900, 'bar_hazard': 300, 'area_crop': 30}, {}))
        self.assertEqual(x['pass_ends'][3], (4400, 300, {}, {}))
        j = ds.judge_run(run(ticks=ticks((60, 3600), (100, 6000)), pace=[], pass_ends=x['pass_ends']), ds.read_route(ROUTE))
        self.assertEqual(j['pass_ends_unknown'], 30)   # 3500 is before the window
        self.assertEqual(j['pass_ends_per_frame'], round(7230 / 900, 2))
        self.assertEqual(j['pass_end_causes']['targets'], round(4800 / 900, 3))
        self.assertIsNone(j['attachments'])   # builds without the attachments part

    def test_attachment_ops(self):   # the "; attachments" part of the pass ends line: load / store ops per kind and the MB loaded and stored, a frame over the window
        log = ('[dm] [vk] pass ends up to frame 3800 (300 frames, 900 ends): targets 600, barrier 300; flags area_crop 3; attachments '
               'color load=600/300.0MB clear=300 dont_care=0 store=870/600.0MB store_dont_care=30, depth load=0/0.0MB clear=300 dont_care=0 store=300/150.0MB store_dont_care=0\n'
               '[dm] [vk] pass ends up to frame 4100 (300 frames, 900 ends): none; attachments color load=600/300.0MB clear=300 dont_care=0 store=900/600.0MB store_dont_care=0\n')
        x = ds.read_log(log)
        self.assertEqual(x['pass_ends'][0][2], {'targets': 600, 'barrier': 300, 'area_crop': 3})
        self.assertEqual(x['pass_ends'][0][3]['depth'], [0, 300, 0, 300, 0, 0.0, 150.0])
        j = ds.judge_run(run(ticks=ticks((60, 3600), (100, 6000)), pace=[], pass_ends=x['pass_ends']), ds.read_route(ROUTE))
        self.assertEqual(j['attachments']['color'], [2.0, 1.0, 0.0, 2.95, 0.05, 1.0, 2.0])
        self.assertEqual((j['att_load_mb_per_frame'], j['att_store_mb_per_frame']), (1.0, 2.25))

    def test_cb_switches(self):   # the replay line's "(N parts; switches C chunk, G gate, W flush wait)": command buffer switches a frame by reason, the window's median
        line = '[dm] [vk] replay up to frame {f}: per frame 700 draws, 54 render passes, 9 clears / copies (8 in a pass), 90 barriers (80 full, 10 scoped), 5 inline uniform updates, 1.0 submissions (3.0 parts; switches {c} chunk, 1.00 gate, 0.50 flush wait); recording 4.00 ms a frame (5.71 us a draw)\n'
        x = ds.read_log(''.join(line.format(f=f, c=c) for f, c in ((3500, 9.0), (3800, 1.0), (4100, 1.0))))
        self.assertEqual(x['replay_stats'][1], (3800, 54.0, 90.0, (1.0, 1.0, 0.5)))
        j = ds.judge_run(run(ticks=ticks((60, 3600), (100, 6000)), pace=[], replay_stats=x['replay_stats']), ds.read_route(ROUTE))
        self.assertEqual(j['cb_switches'], {'chunk': 1.0, 'gate': 1.0, 'flush_wait': 0.5})
        old = line.replace('(3.0 parts; switches {c} chunk, 1.00 gate, 0.50 flush wait)', '(3.0 parts)').format(f=3800)
        self.assertIsNone(ds.read_log(old)['replay_stats'][0][3])   # older lines: no switch part

    def test_game_death_needs_more_than_one_empty_pidof(self):   # an adb hiccup once judged a running game dead and left it running for the next start
        class Fake(ds.Device):
            def __init__(self, pids, running=False, age_s=1):
                super().__init__('x', 'pkg'); self.pids, self.running, self.age, self.cmds = list(pids), running, age_s, []
            def sh(self, cmd, timeout=180):
                self.cmds.append(cmd)
                if cmd.startswith('pidof'): return self.pids.pop(0) if self.pids else ''
                if cmd.startswith('date'): return '1000000'
                return ''
            def status(self): return {'written': (1000000 - self.age) * 1000, 'game': {'running': self.running}}
            def ctl(self, cmd, wait=90, **args): self.cmds.append(f'ctl {cmd} {args}'); return {'ok': True}
        self.assertFalse(Fake(['', '123']).game_gone(gap=0))   # empty once, there again: alive
        self.assertFalse(Fake(['', '', ''], running=True).game_gone(gap=0))   # no pid three times but the app says it runs
        self.assertTrue(Fake(['', '', '']).game_gone(gap=0))
        self.assertTrue(Fake(['', '', ''], running=True, age_s=60).game_gone(gap=0))   # the app's main process is dead too: its last word is stale
        orig = ds.time.sleep; ds.time.sleep = lambda s: None
        try:
            f = Fake(['123', '123'] + [''] * 3)   # running, then gone after Stop
            self.assertTrue(f.stop_game()); self.assertTrue(any(c.startswith('ctl game') for c in f.cmds)); self.assertFalse(any('force-stop' in c for c in f.cmds))
            f = Fake(['123'] * 30)   # never leaves: force-stop, which the fake cannot do
            self.assertFalse(f.stop_game()); self.assertTrue(any('force-stop' in c for c in f.cmds))
            self.assertTrue(Fake(['', '']).stop_game())   # nothing ran (two looks): nothing sent
            f = Fake(['', '123'] + [''] * 3)   # one empty answer, then the game: it is stopped
            self.assertTrue(f.stop_game()); self.assertTrue(any(c.startswith('ctl game') for c in f.cmds))
        finally: ds.time.sleep = orig

    def test_install_waits_for_the_new_apk(self):   # "Success", then pm path named the old, deleted APK for a moment: judged a failed install
        class Fake(ds.Device):
            def __init__(self, shas):
                super().__init__('x', 'pkg'); self.shas = list(shas)
            def apk_sha(self): return self.shas.pop(0) if len(self.shas) > 1 else self.shas[0]
        orig = ds.time.sleep; ds.time.sleep = lambda s: None
        try:
            self.assertTrue(Fake([None, 'old', 'new']).has_apk('new'))
            self.assertFalse(Fake(['old']).has_apk('new', wait=0))
        finally: ds.time.sleep = orig

        class Gone(ds.Device):   # pm path names an APK that sha256sum can no longer read: no hash, not an IndexError
            def __init__(self): super().__init__('x', 'pkg')
            def sh(self, cmd, timeout=180): return 'package:/data/app/old/base.apk' if cmd.startswith('pm path') else ''
        self.assertIsNone(Gone().apk_sha())

    def test_play_after_a_shader_update(self):   # a new build: Play refuses while the app updates the game's shaders, then starts the game itself
        msg = "Updating the game's shaders for this app version.\nThis usually takes a few seconds. Then the game starts."
        self.assertTrue(ds.starts_later({'ok': False, 'error': 'refused', 'message': msg}))
        self.assertFalse(ds.starts_later({'ok': False, 'error': 'refused', 'message': 'Prepare this game first'}))
        self.assertFalse(ds.starts_later({'ok': True}))

        class Fake(ds.Device):   # the refusal is not the run's end: one_run waits for the start (here none comes: nostart, no "play refused")
            def __init__(self): super().__init__('x', 'pkg')
            def ctl(self, cmd, wait=90, **args): return {'ok': False, 'error': 'refused', 'message': msg}
            def status(self): return {}
        orig = ds.time.sleep; ds.time.sleep = lambda s: None
        try: r = ds.one_run(Fake(), '0100000000000001', ds.read_route(ROUTE), None, 0.0001)
        finally: ds.time.sleep = orig
        self.assertEqual(r['exit'], 'nostart'); self.assertFalse(r['error'].startswith('play refused'))

    def test_runs_that_measured_other_scenes(self):   # MvDK 2026-12-17: a cold first start drew frame 1 at 12 s (frame 60 at 13 s), the other run at once; its keys met a loading screen
        cold = {'ticks': [{'at': 5, 's': None, 'frame': None}, {'at': 10, 's': 11.79, 'frame': 1}, {'at': 15, 's': 15.86, 'frame': 207}],
                'submits_per_frame': 1.0, 'passes_per_frame': 56.0}
        warm = {'ticks': [{'at': 0, 's': 1.2, 'frame': 184}, {'at': 5, 's': 6.8, 'frame': 401}], 'submits_per_frame': 2.0, 'passes_per_frame': 60.0}
        self.assertEqual(ds.start_lag(cold), 13.0)
        self.assertEqual(ds.start_lag(warm), -2.0)   # frame 184 at 1.2 s and 401 at 6.8 s: frame 60 before the host's line
        self.assertIsNone(ds.start_lag({'ticks': [{'at': 0, 's': 0.5, 'frame': 3}]}))
        missed = {'ticks': [{'at': 0, 's': None, 'frame': None}, {'at': 5, 's': 5.0, 'frame': 300}, {'at': 10, 's': 10.0, 'frame': 600}]}
        self.assertEqual(ds.start_lag(missed), 1.0)   # tick 0 unanswered: back from the rate, not the 5 s tick
        why = ds.other_scene([cold], [warm])
        self.assertEqual(len(why), 1); self.assertIn('frame 60 came 13 (baseline run 1), -2 (candidate run 1)', why[0])
        self.assertEqual(ds.other_scene([warm, dict(warm)], [warm]), [])
        why = ds.other_scene([warm, dict(warm, passes_per_frame=56.0)], [warm])   # within one side: another scene, whatever the change does
        self.assertEqual(why, ['the baseline runs measured other scenes: passes_per_frame 60 / 56'])
        self.assertEqual(ds.other_scene([warm], [dict(warm, passes_per_frame=50.0, submits_per_frame=1.0)]), [], 'the sides may differ')
        self.assertEqual(ds.judge([cold], [warm], ds.read_route(ROUTE))[0], 'ERROR')

    def test_route_behind_its_end(self):   # ticks that come late (slow adb) do not stretch a 110 s route to minutes
        route = {'secs': 110}
        self.assertIsNone(ds.behind(1000.0, route, 1000.0 + 110 + ds.LATE_S))
        self.assertEqual(ds.behind(1000.0, route, 1000.0 + 110 + ds.LATE_S + 5), ds.LATE_S + 5)
        stopped = []

        class Slow(ds.Device):   # the game runs; every read of its log costs a minute of the fake clock
            def __init__(self): super().__init__('x', 'pkg')
            def ctl(self, cmd, wait=90, **args): return {'ok': True}
            def status(self): return {'game': {'running': True, 'log': 'g.log'}}
            def read_ext(self, path): clock[0] += 60; return b'[dm] DM_CTL: reading key presses\n'
            def game_gone(self): return False
            def stop_game(self): stopped.append(clock[0])
            def sample_telemetry(self): return None
            def sh(self, cmd, timeout=180): return ''
            def read(self, path, app=False): return b''
        clock = [0.0]
        orig = ds.time.time, ds.time.sleep
        ds.time.time = lambda: clock[0]; ds.time.sleep = lambda s: clock.__setitem__(0, clock[0] + max(0.0, s))
        try:
            import tempfile
            with tempfile.TemporaryDirectory() as d:
                r = ds.one_run(Slow(), '0100000000000001', ds.read_route(ROUTE), Path(d), 10)
        finally: ds.time.time, ds.time.sleep = orig
        self.assertTrue(r['error'].startswith(ds.LATE_ERROR), r.get('error'))
        self.assertEqual((r['exit'], len(stopped)), ('stopped', 1))
        late = dict(r, n=1)
        self.assertEqual(ds.judge([dict(late)], [dict(late)], ds.read_route(ROUTE))[0], 'ERROR')   # no verdict from a slow PC

    def test_play_past_the_driver_notice(self):   # a run with a DM_VK_DRIVER line asks Play to skip the driver notices, a run without one does not
        asked = []

        class Fake(ds.Device):
            def __init__(self): super().__init__('x', 'pkg')
            def ctl(self, cmd, wait=90, **args): asked.append(args); return {'ok': False, 'error': 'refused', 'message': 'no'}
        ds.one_run(Fake(), '0100000000000001', ds.read_route(ROUTE), None, 0.0001)
        ds.one_run(Fake(), '0100000000000001', ds.read_route(ROUTE), None, 0.0001, driver_notice=True)
        self.assertEqual(asked, [{'title_id': '0100000000000001'}, {'title_id': '0100000000000001', 'driver_notice': 'accept'}])
        src = Path(ds.__file__).read_text(encoding='utf-8')
        self.assertEqual(src.count('driver_notice=picks_driver'), 2, 'both starts of a run (and its start after Prepare)')
        msg = "Updating the game's shaders for this app version. Then the game starts."

        class Later(ds.Device):
            def __init__(self): super().__init__('x', 'pkg')
            def ctl(self, cmd, wait=90, **args): return {'ok': False, 'error': 'refused', 'message': msg}
        r = ds.one_run(Later(), '0100000000000001', ds.read_route(ROUTE), None, 0.0001, driver_notice=True)
        self.assertIn('without DM_VK_DRIVER first', r['error'])

    def test_kept_on_disk(self):   # the backup a run takes is on disk as it is taken: a run stopped before its restore can be put back later
        import tempfile, types
        with tempfile.TemporaryDirectory() as d:
            out = Path(d)
            k = ds.Kept.__new__(ds.Kept)
            k.dev, k.folder, k.apk_sha, k.fan_mode, k.screen_timeout = types.SimpleNamespace(serial='S', pkg='p'), out, 'abc', '4', None
            k.prefs, k.state = {'a.xml': b'<map/>', 'b.xml': b'x'}, {'last-exit.txt': None, 'peanuts-recent.json': b'[]'}
            k.shared = {'/sdcard/env-1.txt': None, '/sdcard/ctl.txt': b'log'}
            k.save()
            back = ds.Kept.load('dev', out)
            self.assertEqual((back.prefs, back.state, back.shared, back.apk_sha, back.fan_mode), (k.prefs, k.state, k.shared, 'abc', '4'))
            k.shared['/a/first.txt'] = b'later'; k.save()   # a key kept later that sorts first: no file of the earlier keys changes
            self.assertEqual(ds.Kept.load('dev', out).shared, k.shared)
            k.forget()
            self.assertFalse((out / 'kept' / ds.KEPT_MANIFEST).exists())
            self.assertEqual(ds.cmd_restore(types.SimpleNamespace(folder=str(out), serial=None)), 0)   # nothing left to put back

    def test_env_for_one_game(self):   # one job for several games, each with its own capture time
        lines = ds._parse_env_args(['DM_VK_X=1', '010015100B514000:DM_NVN_CAPTURE=@70:1:/a.nvncap', '0100b99019412000:DM_NVN_CAPTURE=@165:1:/b.nvncap'])
        self.assertEqual(ds.env_for(lines, '010015100B514000'), ['DM_VK_X=1', 'DM_NVN_CAPTURE=@70:1:/a.nvncap'])
        self.assertEqual(ds.env_for(lines, '0100B99019412000'), ['DM_VK_X=1', 'DM_NVN_CAPTURE=@165:1:/b.nvncap'])
        with self.assertRaises(ds.Stop): ds._parse_env_args(['010015100B514000:DM_SAVE=/x'])
        rep = {'baseline': {'env': ['010015100B514000:DM_VK_DRIVER=/a']}, 'candidate': {'env': ['010015100B514000:DM_VK_DRIVER=/b']}}
        self.assertEqual((ds.drivers_on_purpose(rep, '010015100B514000'), ds.drivers_on_purpose(rep, '0100B99019412000')), (True, False))

    def test_upload_ms(self):   # --upload-ms: DM_NVN_TSV's @upload_ms rows, a frame's texture upload time, median and p95 over the route window
        tsv = b''.join(b'%d\t@upload_ms\t%.3f\n%d\t@present_ms\t1.0\n' % (f, 9.0 if f < 3600 else 2.0 + (f % 4), f) for f in range(3500, 6100, 10))
        ups = ds.read_uploads(tsv)
        self.assertEqual(ups[0], (3500, 9.0))
        j = ds.judge_run(run(ticks=ticks((60, 3600), (100, 6000)), pace=[], uploads=ups), ds.read_route(ROUTE))
        self.assertEqual((j['upload_ms'], j['upload_ms_p95']), (3.0, 4.0))   # frames up to 3600 are before the window
        self.assertIsNone(ds.judge_run(run(ticks=ticks((60, 3600), (100, 6000)), pace=[]), ds.read_route(ROUTE))['upload_ms'])

    def test_faults(self):   # a job's failure named by kind: the runner's own, adb losing the device, or the game
        rep = {'games': {'g': {'name': 'G', 'status': 'ERROR', 'reasons': ['install of c.apk failed (installed now: none, after 20 s): Success'],
                               'runs': [dict(n=1, side='baseline', exit='died', max_frame=486), dict(n=2, side='candidate', exit=None, error='adb shell did not answer in 180 s')]}},
               'restore': []}
        f = ds.faults(rep)
        self.assertEqual([len(f[k]) for k in ('harness', 'device', 'game')], [1, 1, 1])
        self.assertTrue(ds.fault_line(f).startswith('Faults: harness 1, device 1, game 1\n'))
        rep['games']['g'].update(status='PASS', reasons=['install of c.apk failed'])   # reasons of a judged game are no errors
        self.assertEqual(len(ds.faults(rep)['harness']), 0)
        runs = [dict(n=1, side='baseline', exit='died', error='the game ended before its host started'),
                dict(n=2, side='baseline', exit='nostart', error='no game start in 10 min', log='x.log'),
                dict(n=3, side='candidate', exit='nostart', error='no game start in 10 min', log=None),
                dict(n=4, side='candidate', exit='stopped', error='the app did not answer `game` in 30 s (seen)')]
        f = ds.faults({'games': {'g': {'name': 'G', 'status': 'ERROR', 'reasons': ['GPU drivers differ between the runs: a | b'], 'runs': runs}}, 'restore': []})
        self.assertEqual([len(f[k]) for k in ('harness', 'device', 'game')], [2, 1, 2])
        self.assertEqual(ds.fault_kind("adb: device 'RG406V' not found"), 'device')

    def test_screenshots(self):   # PNG thumbnails with every filter type, and shots judged against the baseline's own spread as regress.py does
        import struct, zlib

        def png(px, W, H, bpp=4):   # rows filtered in turn with filters 0..4, as an encoder may
            raw, prev = b'', bytes(W * bpp)
            for y in range(H):
                row, f, out = bytes(px[y * W * bpp:(y + 1) * W * bpp]), y % 5, bytearray()
                for i, v in enumerate(row):
                    a, b, c = (row[i - bpp], prev[i], prev[i - bpp]) if i >= bpp else (0, prev[i], 0)
                    p = a + b - c; pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                    out.append((v - (0, a, b, (a + b) // 2, a if pa <= pb and pa <= pc else b if pb <= pc else c)[f]) & 255)
                raw += bytes([f]) + bytes(out); prev = row
            chunk = lambda k, d: struct.pack('>I', len(d)) + k + d + struct.pack('>I', zlib.crc32(k + d))
            return b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', W, H, 8, 6 if bpp == 4 else 2, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b'')
        W, H = 32, 20
        grad = [v for y in range(H) for x in range(W) for v in (x * 8, y * 12, (x * y) % 256, 255)]
        self.assertEqual(ds.png_thumb(png(grad, W, H), 2, 1), [(60, 114, 68), (188, 114, 112)])   # box averages of each half
        rgb = [v for i, v in enumerate(grad) if i % 4 != 3]
        self.assertEqual(ds.png_thumb(png(rgb, W, H, 3), 2, 1), ds.png_thumb(png(grad, W, H), 2, 1))
        self.assertIsNone(ds.png_thumb(b'not a png', 2, 2))
        good = png(grad, W, H)
        for bad in (good[:60], good[:33] + good[40:], good[:-40]):   # cut off, a short header, a cut stream: no thumbnail, never an exception
            self.assertIsNone(ds.png_thumb(bad, 2, 1))
        self.assertIsNone(ds.shot_hashes(good[:60]))
        same, black = ds.shot_hashes(png(grad, W, H)), ds.shot_hashes(png([0, 0, 0, 255] * (W * H), W, H))
        self.assertEqual(ds.shot_distance(same, same), (0, 0.0))
        route = ds.read_route(ROUTE)
        import tempfile
        with tempfile.TemporaryDirectory() as tmp:
            rd = Path(tmp)
            (rd / 'shot-70.png').write_bytes(good)
            (rd / 'shot-95.png').write_bytes(good)   # left over from an older run
            (rd / 'gpuctr.txt').write_text('stale', encoding='utf-8')
            current = run(captured_shots=['70'])
            ds.read_run_files(current, rd, route, LOG)
            self.assertEqual(current['shots'], {'70': same})
            self.assertNotIn('gpuctr', current)
            (rd / 'shot-70.png').unlink()
            ds.read_run_files(current, rd, route, LOG)
            self.assertNotIn('shots', current)
        ok = run(reached=True, fps=59.8, shots={'70': same})
        self.assertEqual(ds.judge([ok, ok], [ok], route)[0], 'PASS')
        status, why, _, d = ds.judge([ok, ok], [dict(ok, shots={'70': black})], route)
        self.assertEqual(status, 'REGRESSION'); self.assertTrue(why[0].startswith('screenshot at 70 s differs'), why)
        status, _, _, d = ds.judge([ok, ok], [dict(ok, shots={'70': black}), ok], route)   # one candidate run caught a fade: not every run shows it
        self.assertEqual((status, d['shots']['70']['rgb_diff']), ('PASS', 0.0)); self.assertGreater(d['shots']['70']['worst_rgb_diff'], 100)

    def test_simpleperf_report(self):   # --simpleperf: the flat report's rows, each thread's share, the record command as the app
        text = ('Cmdline: /system/bin/simpleperf record --app dev.x --duration 29 -o /data/local/tmp/device-smoke/perf.data\nArch: arm64\n'
                'Event: cpu-cycles (type 0, config 0)\nSamples: 54321\nEvent count: 54321000000\n\n'
                'Overhead  Command     Shared Object                                    Symbol\n'
                '12.50%    vk-replay   /data/app/~~a/dev.x-1/lib/arm64/libnxhost.so      vka_draw\n'
                '8.25%     vk-replay   /vendor/lib64/egl/libGLES_mali.so                 libGLES_mali.so[+3f2a10]\n'
                '5.00%     GameThread  [anon:dm_guest]                                   [anon:dm_guest][+2010]\n'
                '0.75%     vk-replay   /data/app/~~a/dev.x-1/lib/arm64/libnxhost.so      vka_exec_submit(int, void*)\n'
                '0.50%     RenderThread [JIT app cache]                                  void android.view.View.draw(Canvas)\n')
        p = ds.parse_perf(text)
        self.assertEqual(p['samples'], 54321)
        self.assertEqual(p['threads'], {'vk-replay': 21.5, 'GameThread': 5.0, 'RenderThread': 0.5})
        self.assertEqual(p['top'][4], [0.5, 'RenderThread', '[JIT app cache]', 'void android.view.View.draw(Canvas)'])   # a name with spaces stays in its column
        self.assertEqual(p['top'][0], [12.5, 'vk-replay', 'libnxhost.so', 'vka_draw'])
        self.assertEqual(p['top'][3], [0.75, 'vk-replay', 'libnxhost.so', 'vka_exec_submit(int, void*)'])
        self.assertIsNone(ds.parse_perf('simpleperf E cmd_record.cpp:123] failed to record\n'))
        self.assertEqual(ds.perf_record_cmd('dev.x', 29), 'simpleperf record --app dev.x --duration 29 -o /data/local/tmp/device-smoke/perf.data')

    def test_gpu_counters_per_frame(self):   # tools/gpuctr's windows over the game's frame rate; `na` (a counter the GPU lacks) stays na and is not compared
        text = ('gpuctr gpu hwcpipe_id=14 cores=4 bus_width=128\ngpuctr skip name=frag_cy msg=x\n'
                'gpuctr t_ms=1000 dt_ms=1000 ext_rd_by=900000000 ext_wr_by=600000000 gpu_cy=300000000 frag_cy=na tiler_cy=6000000\n'
                'gpuctr error=sample_now msg=x\n'
                'gpuctr t_ms=3000 dt_ms=2000 ext_rd_by=1800000000 ext_wr_by=1200000000 gpu_cy=600000000 frag_cy=na tiler_cy=12000000\n')
        g = ds.parse_gpuctr(text)
        self.assertEqual(g, {'ext_rd_by': 2700000000, 'ext_wr_by': 1800000000, 'gpu_cy': 900000000, 'frag_cy': 'na', 'tiler_cy': 18000000, 'ms': 3000})
        self.assertIsNone(ds.parse_gpuctr('gpuctr error=open_dev_mali0 errno=13 (Permission denied)\n'))
        self.assertEqual(ds.parse_gpuctr(text + 'gpuctr t_ms=4000 dt_ms=1000 ext_rd_by=9'), g)   # a line the stopped sampler cut off is left out
        self.assertEqual(ds.parse_gpuctr(text + 'gpuctr t_ms=4000 dt_ms=1000 ext_rd_by=9\n'), g)
        window = text.splitlines(keepends=True)[2]
        for bad in ('dt_ms=na', 'dt_ms=0', 'dt_ms=1.5', 'dt_ms=-1', 'gpu_cy=bad', 'gpu_cy=1!', 't_ms=bad'):
            field = bad.split('=')[0]
            broken = ' '.join(bad if v.startswith(field + '=') else v for v in window.split()) + '\n'
            self.assertEqual(ds.parse_gpuctr(broken + text), g, bad)
        route = ds.read_route(ROUTE)
        j = ds.judge_run(run(ticks=ticks((60, 3600), (100, 4800)), gpuctr=g), route)   # 30 fps
        self.assertEqual((j['fps'], j['ext_rd_mb_per_frame'], j['ext_wr_mb_per_frame'], j['gpu_mcy_per_frame'], j['frag_mcy_per_frame'], j['tiler_mcy_per_frame']),
                         (30.0, 30.0, 20.0, 10.0, 'na', 0.2))
        self.assertIsNone(ds.judge_run(run(ticks=ticks((60, 3600), (100, 4800))), route)['ext_rd_mb_per_frame'])   # no --gpu-counters
        ok = run(reached=True, fps=30.0, frame_p95=34.0, ext_rd_mb_per_frame=30.0, ext_wr_mb_per_frame=20.0, frag_mcy_per_frame='na')
        status, why, _, d = ds.judge([ok, dict(ok, ext_rd_mb_per_frame=30.4)], [dict(ok, ext_rd_mb_per_frame=36.0)], route)
        self.assertEqual(status, 'REGRESSION'); self.assertTrue(any(x.startswith('ext_rd_mb_per_frame 30.2 → 36') for x in why), why)
        self.assertIsNone(d['frag_mcy_per_frame'])
        self.assertEqual(ds.judge([ok], [dict(ok, ext_rd_mb_per_frame=24.0)], route)[0], 'CHANGED')   # less traffic: reported, never a failure

    def test_drivers_must_match(self):   # runs on two GPU drivers measure the drivers: no verdict
        route = ds.read_route(ROUTE)
        panvk = run(reached=True, fps=30.0, driver='panvk', driver_name='PanVK', driver_version='0x6802063')
        stock = dict(panvk, driver='system', driver_name='Mali-G57', driver_version='0x1')
        status, why, _, d = ds.judge([panvk], [stock], route)
        self.assertEqual(status, 'ERROR'); self.assertIn('GPU drivers differ', why[0]); self.assertEqual(len(d['drivers']), 2)
        self.assertEqual(ds.judge([panvk], [dict(panvk, driver_version='0x2')], route)[0], 'ERROR')   # another version of the same driver
        self.assertEqual(ds.judge([panvk], [dict(panvk, fps=30.1)], route)[0], 'PASS')
        self.assertEqual(ds.judge([panvk], [run(reached=True, fps=30.0)], route)[0], 'PASS')   # a run whose log names no driver (it ended early) does not count
        self.assertEqual(ds.read_log(LOG)['driver_version'], '0x6802063')
        mali = '[nxlaunch] [readiness] 010015100B514000: WARN; Mali-G57, Vulkan 1.3.225; driver Mali-G57 (v1.r40p0-01eac0.b0), driver ID 9, version 0xa000000, the system\'s driver; RAM 7.7 GiB\n'
        self.assertEqual((ds.read_log(mali)['driver_name'], ds.read_log(mali)['driver_version']), ('Mali-G57 (v1.r40p0-01eac0.b0)', '0xa000000'))
        early = run(exit='died', driver='panvk')   # ended before the readiness line: only the launcher's pick, no other driver
        self.assertEqual(ds.judge([panvk], [early], route)[0], 'NEW-FAIL')
        self.assertEqual(ds.judge([panvk], [stock], route, drivers_compared=True)[0], 'PASS')   # --candidate-env DM_VK_DRIVER=...: two drivers on purpose
        for base, cand in (([panvk, stock], [stock]), ([panvk], [stock, panvk])):
            self.assertEqual(ds.judge(base, cand, route, drivers_compared=True)[0], 'ERROR')
        self.assertTrue(ds.drivers_on_purpose({'baseline': {}, 'candidate': {'env': ['DM_VK_DRIVER=system']}}))
        self.assertFalse(ds.drivers_on_purpose({'baseline': {'env': ['X=1']}, 'candidate': {'env': ['X=2']}}))

    def test_vka_perf_counters_and_fallback(self):
        log = LOG + (
            '[dm] [vk] pace up to frame 4000 (5.0 s): interval 1 100 %; 59.8 fps; GPU busy p50/p90 12.1/21.0 ms, recording start to GPU end p50/p90 14.0/15.0 ms; replay recording 3.3 ms a frame (its CPU 3.1), 713 draws\n'
            '[dm] [vk] pace cost up to frame 4000, a frame: recording 3.3 ms = draws 2.4; all queue submits 5.5 a frame: their lock 0.0 ms; encoder calls ms (count): draws 0.80 (713), passes 0.25 (114), barriers 0.03 (115)\n'
        )
        x = ds.read_log(log)
        route = ds.read_route(ROUTE)
        tks = ticks((0, 0), (60, 3600), (100, 6000))
        j = ds.judge_run(run(ticks=tks, **x), route)
        self.assertEqual((j['submits_per_frame'], j['passes_per_frame'], j['barriers_per_frame']), (5.5, 114.0, 115.0))
        self.assertEqual((j['replay_ms'], j['gpu_busy_p50_ms']), (3.3, 8.1))
        # Fallback to replay up to frame when encoder calls are absent
        fb_log = LOG + '[dm] [vk] replay up to frame 4000: per frame 712 draws, 54 render passes, 9 clears / copies (8 in a pass), 87 full barriers, 52 inline uniform updates, 1.0 submissions (2.0 parts)\n'
        j_fb = ds.judge_run(run(ticks=tks, **ds.read_log(fb_log)), route)
        self.assertEqual((j_fb['passes_per_frame'], j_fb['barriers_per_frame']), (54.0, 87.0))
        self.assertIsNone(j_fb['submits_per_frame'])

    def test_odin3_aa_noise_floor_calibration(self):
        route = ds.read_route(ROUTE)
        base = [
            run(reached=True, fps=59.8, frame_p95=17.17, frame_p99=17.48, power_w=4.585, mw_per_frame=76.67, temp_delta_c=1.0, temp_end_c=33.0, rss_drift_mib=19.5, rss_peak_mib=3064.8, submits_per_frame=5.5, passes_per_frame=114.0, barriers_per_frame=115.0),
            run(reached=True, fps=59.8, frame_p95=17.13, frame_p99=17.43, power_w=4.654, mw_per_frame=77.83, temp_delta_c=0.0, temp_end_c=35.0, rss_drift_mib=-3.6, rss_peak_mib=2789.8, submits_per_frame=5.5, passes_per_frame=114.0, barriers_per_frame=115.0),
        ]
        aa_cand = [
            run(reached=True, fps=59.8, frame_p95=17.13, frame_p99=17.36, power_w=4.664, mw_per_frame=77.99, temp_delta_c=0.0, temp_end_c=33.0, rss_drift_mib=-4.2, rss_peak_mib=2792.8, submits_per_frame=5.5, passes_per_frame=114.0, barriers_per_frame=115.0),
            run(reached=True, fps=59.8, frame_p95=17.14, frame_p99=17.43, power_w=5.129, mw_per_frame=85.77, temp_delta_c=0.0, temp_end_c=34.0, rss_drift_mib=-3.7, rss_peak_mib=2787.5, submits_per_frame=5.5, passes_per_frame=114.0, barriers_per_frame=115.0),
        ]
        self.assertEqual(ds.judge(base, aa_cand, route)[0], 'PASS')
        self.assertEqual(ds.judge(base, [dict(aa_cand[0], submits_per_frame=2.0)], route)[0], 'CHANGED')
        self.assertEqual(ds.judge(base, [dict(aa_cand[0], mw_per_frame=92.0, power_w=5.5)], route)[0], 'REGRESSION')


if __name__ == '__main__':
    unittest.main()
