"""Spike F conformance & HAL probe wiring, Turnip driver ID 18 fix, and SelftestActivity decoupling tests."""
import copy
import json
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VKA = ROOT / 'engine/gfx/vk_android'
APP_JAVA = ROOT / 'app/src/main/java/dev/peanuts/app'
ONLINE_ENV = ROOT / 'app/src/main/java/dev/peanuts/online/OnlineEnv.java'


SUITE = ROOT / 'crates/rt-vk-backend/src/diag/host/conformance'


class ConformanceHalWiringTests(unittest.TestCase):
    def test_hal_probe_does_not_call_vka_init(self):
        facts = ROOT / 'crates/rt-vk-backend/src/diag/host/readiness'
        src = {p.stem: re.sub(r'//.*', '', p.read_text(encoding='utf-8')) for p in (facts.with_suffix('.rs'), facts / 'probe.rs', facts / 'profile.rs')}
        self.assertIn('fn nxhost_vk_hal_probe(to: *mut c_char, cap: c_int) -> c_int', src['profile'])
        for text in src.values():
            self.assertNotIn('vka_init', text)
        for needle in ('\\"peanuts-hal-probe/1\\"', 'selected_backend', 'memory_strategy', 'probe_memory(',
                       '("R8G8_USCALED", 18)', '("BC1_RGBA_UNORM", 133)', '("ASTC_4x4_UNORM", 157)'):
            self.assertIn(needle, src['profile'])
        for needle in ('pn_vkb_placed_works', 'pn_vkb_alias_works'):
            self.assertIn(needle, src['probe'])
        self.assertIn('nxhost_vk_hal_probe(char *json_buf, int cap)', (VKA / 'vk_android.h').read_text(encoding='utf-8'))

    def test_vka_rp_stats_exposed(self):
        h = (VKA / 'vka.h').read_text(encoding='utf-8')
        c = (VKA / 'vka_draw.c').read_text(encoding='utf-8')
        sig = 'void vka_rp_stats(uint64_t *rp, uint64_t *bar_full, uint64_t *bar_scoped, uint64_t *bar_kept)'
        self.assertIn(sig + ';', h)
        self.assertIn(sig, c)
        body = c[c.index(sig):c.index(sig) + 320]
        for sym in ('vka_n_rp', 'vka_n_bar', 'vka_n_sbar', 'g_bar_kept'):
            self.assertIn(sym, body)

    def test_conformance_registry_and_cli(self):
        header = (VKA / 'vk_android.h').read_text(encoding='utf-8')
        self.assertRegex(header, r'int nxhost_vk_conformance\((?:struct )?ANativeWindow \*\w*, const char \*filter, const char \*json_out\)')
        c = SUITE.with_suffix('.rs').read_text(encoding='utf-8')
        self.assertIn('unsafe extern "C" fn nxhost_vk_conformance(', c)
        self.assertIn('\\"peanuts-conformance/2\\"', c)
        self.assertIn('\\"driver_profile\\"', c)
        for field in ('\\"ram_total_mb\\"', '\\"ram_available_start_mb\\"', '\\"memory_class_mb\\"',
                      '\\"thermal_status_start\\"', '\\"passed_fallback\\"', '\\"mem_available_end_mb\\"'):
            self.assertIn(field, c)
        for sid in ('hal.probe', 'hal.adaptive', 'mem.alias', 'mem.leak_10k', 'tex.rgba_bcn', 'tex.rt_linger', 'rg.coalesce', 'perf.soak', 'pipe.bake_once'):
            self.assertIn(f'"{sid}"', c)
        cli = (ROOT / 'app/host/nxconformance.c').read_text(encoding='utf-8')
        self.assertIn('nxhost_conformance_run(', cli)
        self.assertIn('nxhost_env_get(', cli)
        self.assertNotIn('getenv(', cli)
        for flag in ('DM_VK_FORCE_SHADOW', 'DM_VK_FORCE_BCN_FALLBACK', 'DM_VK_FORCE_NO_NULL_DESC'):
            self.assertIn(flag, cli)
        cmake = (ROOT / 'app/host/CMakeLists.txt').read_text(encoding='utf-8')
        self.assertIn('add_executable(nxconformance EXCLUDE_FROM_ALL nxconformance.c)', cmake)
        self.assertIn('target_link_libraries(nxconformance PRIVATE nxhost)', cmake)

    def test_every_scenario_reports_the_metrics_it_is_judged_by(self):
        scenarios = tomllib.loads((ROOT / 'tests/conformance/scenarios.toml').read_text(encoding='utf-8'))['scenario']
        for new in ('queue.waits', 'buf.fill', 'tex.lone_rt', 'gfx.depth_equal', 'pipe.bake_once', 'tex.bc5_keep'):
            self.assertIn(new, scenarios)
        for sid, scenario in scenarios.items():
            path, name = scenario['source'].split(':')
            source = (ROOT / path).read_text(encoding='utf-8')
            bodies = {n: b for n, b in re.findall(r'\n(?:pub\(super\) )?fn (\w+)\((.*?)\n\}(?=\n)', source, re.S)}
            body = bodies[name]
            for helper in re.findall(r'\b(check|in_pool)\(out', body): body += bodies[helper]
            for rule in scenario.get('budgets', ()):
                self.assertRegex(body, r'out\.(?:number|flag|decimal)\(\s*"' + rule['metric'] + '"', sid)

    def test_clear_readback_omits_metrics_on_fence_timeout(self):
        src = (SUITE / 'textures.rs').read_text(encoding='utf-8')
        body = src[src.index('fn clears('):]
        body = body[:body.index('\n}\n')]
        told = body[body.index('    if ok {'):]
        told = told[:told.index('\n    }\n')]
        for metric in ('full_px_diff', 'scissor_px_diff', 'readback_ok'):
            self.assertIn(f'"{metric}"', told)
            self.assertEqual(body.count(f'"{metric}"'), 1)
        self.assertIn('if ok { "done" } else { "timed out" }', ' '.join(body.split()))

    def test_env_scenario_is_handled_by_every_registry_reader(self):
        sys.path.insert(0, str(ROOT / 'scripts'))
        import testlab

        scenarios_path = ROOT / 'tests/conformance/scenarios.toml'
        registry = tomllib.loads(scenarios_path.read_text(encoding='utf-8'))['scenario']
        env_scenarios = {
            sid: entry['env'] for sid, entry in registry.items() if entry.get('env')
        }
        self.assertNotIn('pipe.bake_once', env_scenarios)
        judge = testlab.ensure_judge_binary()

        # The registry loader (scenario-list) exposes the validated per-scenario env.
        proc = subprocess.run(
            [str(judge), 'scenario-list', '--scenarios', str(scenarios_path)],
            capture_output=True,
            text=True,
            check=True,
        )
        listed = json.loads(proc.stdout)
        self.assertEqual(listed['env'], env_scenarios)

        # device.py builds the env only into the env scenario's own command (the synthetic
        # env scenario is the fixture now that pipe.bake_once sets its own state).
        for sid, env in env_scenarios.items():
            command = testlab.device_run_shell_command(sid, extra_env=env)
            for key, value in env.items():
                self.assertIn(f'{key}={value}', command)
            plain = testlab.device_run_shell_command('hal.probe')
            for key in env:
                self.assertNotIn(f'{key}=', plain)
        command = testlab.device_run_shell_command(
            'test.env', extra_env={'DM_VK_PSO_ASYNC': '2'}
        )
        self.assertIn('DM_VK_PSO_ASYNC=2', command)
        plain = testlab.device_run_shell_command('hal.probe')
        self.assertNotIn('DM_VK_PSO_ASYNC=', plain)
        self.assertNotIn(
            'pipe.bake_once',
            [sid for sid, _ in testlab.env_scenarios_for_filter('pipe.')],
        )

        # validate-report and compare enforce the report's env against the registry.
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            temp_scenarios = base / 'scenarios.toml'
            temp_scenarios.write_text(
                'schema = "peanuts-testlab-scenarios/1"\n\n'
                '[scenario."test.env"]\n'
                'version = 1\n'
                'source = "crates/rt-vk-backend/src/diag/host/conformance/memory.rs:alias"\n'
                'env = { DM_VK_PSO_ASYNC = "2" }\n'
                'budgets = [ { metric = "pass1_ok", eq = 1 } ]\n',
                encoding='utf-8',
            )
            listed_temp = json.loads(
                subprocess.run(
                    [str(judge), 'scenario-list', '--scenarios', str(temp_scenarios)],
                    capture_output=True,
                    text=True,
                    check=True,
                ).stdout
            )
            self.assertEqual(
                listed_temp['env'], {'test.env': {'DM_VK_PSO_ASYNC': '2'}}
            )
            known = base / 'known'
            known.mkdir()
            (known / 'any.tsv').write_text(
                'scenario_id\tversion\texpect\tissue\tnote\n', encoding='utf-8'
            )
            fixture = json.loads(
                (ROOT / 'tests/testlab/fixtures/validate_report/report.json').read_text(
                    encoding='utf-8'
                )
            )
            template = next(row for row in fixture['results'] if row['id'] == 'mem.alias')
            report = copy.deepcopy(fixture)
            report['results'] = [
                dict(template, id='test.env', env={'DM_VK_PSO_ASYNC': '2'})
            ]
            matching = base / 'matching.json'
            matching.write_text(json.dumps(report), encoding='utf-8')
            mismatch = copy.deepcopy(report)
            del mismatch['results'][0]['env']
            wrong = base / 'wrong.json'
            wrong.write_text(json.dumps(mismatch), encoding='utf-8')

            def run(*args):
                return subprocess.run(
                    [str(judge), *args], capture_output=True, text=True
                )

            ok = run(
                'validate-report',
                str(matching),
                '--scenarios',
                str(temp_scenarios),
                '--known-dir',
                str(known),
            )
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            self.assertIn('overall: OK', ok.stdout)
            bad = run(
                'validate-report',
                str(wrong),
                '--scenarios',
                str(temp_scenarios),
                '--known-dir',
                str(known),
            )
            self.assertEqual(bad.returncode, 1, bad.stdout + bad.stderr)
            self.assertIn('env mismatch', bad.stdout)

            ok = run(
                'compare',
                str(matching),
                '--scenarios',
                str(temp_scenarios),
                '--known-dir',
                str(known),
            )
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            self.assertIn('PASS  test.env', ok.stdout)
            bad = run(
                'compare',
                str(wrong),
                '--scenarios',
                str(temp_scenarios),
                '--known-dir',
                str(known),
            )
            self.assertEqual(bad.returncode, 1, bad.stdout + bad.stderr)
            self.assertIn('NEW-FAIL  test.env', bad.stdout)
            self.assertIn('env mismatch', bad.stdout)

    def test_device_run_command_rejects_bad_scenario_env(self):
        sys.path.insert(0, str(ROOT / 'scripts'))
        import testlab

        for key in ('FOO', 'DM_lower', 'DM_X-Y', 'DM_'):
            with self.subTest(key=key), self.assertRaises(testlab.InputError):
                testlab.device_run_shell_command(
                    'test.env', extra_env={key: '1'}
                )
        for value in ('', '2 0', '2\t0', 'é', 'x' * 129):
            with self.subTest(value=value), self.assertRaises(testlab.InputError):
                testlab.device_run_shell_command(
                    'test.env', extra_env={'DM_VK_PSO_ASYNC': value}
                )

    def test_jni_and_selftest_decoupling(self):
        nx = (ROOT / 'app/src/main/cpp/nxlaunch.c').read_text(encoding='utf-8')
        for sym in ('#pragma weak nxhost_vk_hal_probe', '#pragma weak nxhost_vk_conformance',
                    'Java_dev_peanuts_app_Native_halProbe', 'Java_dev_peanuts_app_Native_hasConformance',
                    'Java_dev_peanuts_app_Native_conformance'):
            self.assertIn(sym, nx)
        nat = (APP_JAVA / 'Native.java').read_text(encoding='utf-8')
        for decl in ('static synchronized void loadStandalone()', 'static native String halProbe(String[] env);',
                     'static native boolean hasConformance();', 'static native int conformance(Surface surface, String filter, String outPath);'):
            self.assertIn(decl, nat)
        st = (APP_JAVA / 'SelftestActivity.java').read_text(encoding='utf-8')
        self.assertIn('Native.loadStandalone();', st)
        self.assertNotIn('Profile.first()', st)

    def test_turnip_driver_id_18(self):
        r = (APP_JAVA / 'Readiness.java').read_text(encoding='utf-8')
        rec = (APP_JAVA / 'Recommend.java').read_text(encoding='utf-8')
        self.assertIn('case "18": return "Turnip "', r)
        self.assertNotIn('case "13": return "Turnip "', r)
        self.assertIn('driver.id=18\\n', rec)
        self.assertNotIn('driver.id=13\\n', rec)

    @unittest.skipUnless(shutil.which('javac') and shutil.which('java'), 'JDK required')
    def test_turnip_driver_id_18_jvm(self):
        stub = '''package dev.peanuts.app;
public final class BuildConfig { public static final String NX_PROFILES = ""; }
'''
        test_java = '''package dev.peanuts.app;
import java.util.Map;
public final class TurnipIdTest {
    public static void main(String[] args) {
        String w18 = Readiness.driverWord(Readiness.facts("driver.id=18\\ndriver.version=0x6801000"));
        if (!"Turnip 26.1.0".equals(w18)) throw new AssertionError("expected Turnip 26.1.0, got " + w18);
        String w13 = Readiness.driverWord(Readiness.facts("driver.id=13\\ndriver.version=0x6801000"));
        if (w13 != null) throw new AssertionError("driver.id=13 (LLVMpipe) must not map to Turnip: " + w13);
        String gl = Recommend.glFacts("Qualcomm", "OpenGL ES 3.2 Mesa 25.1.0");
        if (!"gpu.vendor=0x5143\\ndriver.id=18\\n".equals(gl)) throw new AssertionError("unexpected glFacts: " + gl);
        System.out.println("ok");
    }
}
'''
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            (d / 'BuildConfig.java').write_text(stub, encoding='utf-8')
            (d / 'TurnipIdTest.java').write_text(test_java, encoding='utf-8')
            srcs = [APP_JAVA / 'Readiness.java', APP_JAVA / 'Recommend.java', APP_JAVA / 'Profile.java',
                    ONLINE_ENV, d / 'BuildConfig.java', d / 'TurnipIdTest.java']
            subprocess.run(['javac', '-Xlint:all,-try', '-Werror', '-encoding', 'UTF-8', '-d', str(d / 'cls'), *map(str, srcs)],
                           check=True, capture_output=True, text=True)
            res = subprocess.run(['java', '-cp', str(d / 'cls'), 'dev.peanuts.app.TurnipIdTest'],
                                 check=True, capture_output=True, text=True)
            self.assertEqual(res.stdout.strip(), 'ok')


if __name__ == '__main__':
    unittest.main()
