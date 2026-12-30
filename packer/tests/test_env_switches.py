"""peanuts-docs/reference/env_switches.tsv lists every DM_* switch the code reads, each with a class and a meaning (packer/env_switches.py writes it; class and meaning are kept by hand).
A switch the code reads that the table does not list, a row for a switch nothing reads any more, or a row without a meaning fails here; a profile option
that only packer/docs_patches.py OPTION_LEDGER names is no switch the code reads and needs no row. So does a default gate
(peanuts-docs/development/development.md "Default gates") that cannot hold against crates/rt-config/src/epochs.rs (EPOCH_GATES)."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'packer'))
import env_switches  # noqa: E402


class EnvSwitches(unittest.TestCase):
    def test_table_is_current_and_complete(self):
        r = subprocess.run([sys.executable, str(REPO / 'packer/env_switches.py'), '--check'], cwd=REPO, capture_output=True, text=True, encoding='utf-8')
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)


class LedgerOptions(unittest.TestCase):
    """A profile option row (game.tsv `option DM_...`) is named in docs_patches.py OPTION_LEDGER; that naming is not a read, so an option the host does not read gets no row"""
    def test_ledger_names_are_no_reads(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            (d / 'packer').mkdir(parents=True); (d / 'engine').mkdir(parents=True)
            (d / 'packer/docs_patches.py').write_text("OPTION_LEDGER = [('0100000000010000', 'DM_ONLY_OPT', {}), ('0100000000020000', 'DM_BOTH_OPT', {})]\nX = 'DM_NOT_OPT'\n", encoding='utf-8')
            (d / 'engine/host.c').write_text('read("DM_BOTH_OPT");\n', encoding='utf-8')
            (d / 'docs').mkdir()
            (d / 'docs/note.md').write_text('`DM_ONLY_OPT` and `DM_GONE`\n', encoding='utf-8')
            with mock.patch.object(env_switches, 'REPO', d), \
                    mock.patch.object(env_switches, 'tracked', lambda: ['packer/docs_patches.py', 'engine/host.c', 'docs/note.md']):
                self.assertEqual(env_switches.ledger_options(), {'DM_ONLY_OPT', 'DM_BOTH_OPT'}, 'read from the source, not imported')
                reads, docs = env_switches.scan()
        self.assertEqual(reads, {'DM_BOTH_OPT': {'engine/host.c'}, 'DM_NOT_OPT': {'packer/docs_patches.py'}}, 'only the option ledger\'s names lose docs_patches.py as a reader')
        self.assertEqual(set(docs), {'DM_GONE'}, 'a doc naming a profile option is not quoting a removed switch')

    def test_profile_options_of_the_repository(self):
        names = env_switches.ledger_options()
        self.assertIn('DM_LM3_FIXED_RES', names)
        reads, _ = env_switches.scan()
        self.assertNotIn('DM_LM3_FIXED_RES', reads, "Luigi's Mansion 3's option is applied by its option_patch rows, not read by the host")
        self.assertEqual(reads.get('DM_VK_TU_FLUSHALL'), {'crates/rt-config/src/parse.rs'}, 'an option the host reads keeps its row, read where the code reads it (rt-config)')
        self.assertIn('crates/rt-config/src/live.rs', reads.get('DM_VK_WATCHDOG', set()))


class Gates(unittest.TestCase):
    """A default gate holds where one reader applies one old default: the replay's VKA_ENV, or an rt-config epoch gate with the row's numbers. Checked on small trees
    (the repository's own switches move between readers)"""
    RT_GATES = ('pub const EPOCH_GATES: &[PnEpochGateInfo] = &[\n    PnEpochGateInfo {\n        id: PnEpochGateId::VkSame,\n        subsystem: PnEpochSubsystem::Vulkan,\n'
                '        epoch: 3,\n        old_default: 0,\n        retired: false,\n    },\n];\n')

    def tree(self, files):
        t = tempfile.TemporaryDirectory()
        self.addCleanup(t.cleanup)
        d = Path(t.name)
        files = dict(files, **{env_switches.RETIRED: 'name\tepoch\n', 'auto.rs': files.get('auto.rs', '')})
        for p, text in files.items():
            (d / p).parent.mkdir(parents=True, exist_ok=True)
            (d / p).write_text(text, encoding='utf-8')
        for patch in (mock.patch.object(env_switches, 'REPO', d), mock.patch.object(env_switches, 'tracked', lambda: list(files)),
                      mock.patch.object(env_switches, 'AUTO_H', d / 'auto.rs')):
            patch.start()
            self.addCleanup(patch.stop)

    def test_columns(self):
        self.tree({'engine/fsr.c': 'float s = VKA_ENVF("DM_VK_FSR", 0.5);\n'})
        self.assertEqual(env_switches.gate_problems({'DM_VK_FSR': ('3', '0.5', '2027-01-04')}), [])
        bad = env_switches.gate_problems({'DM_VK_FSR': ('0', 'on', '2027-02-30')})
        self.assertEqual([x.split(': ')[1].split(' ')[0] for x in bad], ['epoch', 'old_default', 'retire_by'], bad)

    def test_readers(self):
        self.tree({'auto.rs': 'add(mesh, c"DM_VK_MESH", 1, "Turnip", None);\n', 'engine/mesh.c': 'VKA_ENV("DM_VK_MESH", 1);\n',
                   'engine/host/hle_audio.c': 'read("DM_AUDIO");\n', 'engine/host/tests/t_audio.c': 'read("DM_AUDIO");\n',
                   'engine/floor.c': 'VKA_ENV("DM_VK_GPU_FLOOR_HI", 1); VKA_ENV("DM_VK_GPU_FLOOR_HI", 2);\n',
                   'engine/dev.c': 'VKA_ENV("DM_VK_UBWC_RAWVIEW", 0);\n', 'engine/tex.c': 'VKA_ENV("DM_VK_UBWC_RAWVIEW", 0);\n'})
        self.assertIn('DM_VK_MESH: its default depends on the driver (rt-gpu-hal auto_defaults.rs), so one old default cannot stand for it',
                      env_switches.gate_problems({'DM_VK_MESH': ('3', '1', '2027-01-04')}))
        audio = env_switches.gate_problems({'DM_AUDIO': ('3', '1', '2027-01-04')})
        self.assertIn('DM_AUDIO: nothing reads it through VKA_ENV or an rt-config epoch gate, the readers that apply default gates', audio)
        self.assertIn('DM_AUDIO: read besides VKA_ENV, where no default gate applies (engine/host/hle_audio.c)', audio, 'a test\'s own read does not count')
        self.assertIn('DM_VK_GPU_FLOOR_HI: its VKA_ENV reads do not share one number as their default, so one old default cannot stand for them',
                      env_switches.gate_problems({'DM_VK_GPU_FLOOR_HI': ('3', '2', '2027-01-04')}), 'a default that depends on the call site')
        self.assertEqual(env_switches.gate_problems({'DM_VK_UBWC_RAWVIEW': ('3', '0', '2027-01-04')}), [], 'two files read it through VKA_ENV, one default')

    def test_rt_config_epoch_gates(self):
        live = '/// `DM_VK_SAME`: `-1` = epoch gate `VkSame`, `0` = off, `1` = on.\n"DM_VK_SAME" => {}\n"DM_VK_PLAIN" => {}\n'
        self.tree({'crates/rt-config/src/epochs.rs': self.RT_GATES, 'crates/rt-config/src/live.rs': live, 'engine/plain.c': 'VKA_ENV("DM_VK_PLAIN", 0);\n'})
        reads, _ = env_switches.scan()
        self.assertEqual(reads['DM_VK_SAME'], {'crates/rt-config/src/live.rs'}, 'rt-config is a reader')
        self.assertEqual(env_switches.gate_problems({'DM_VK_SAME': ('3', '0', '2027-01-04')}), [])
        self.assertEqual(env_switches.gate_problems({'DM_VK_SAME': ('2', '0', '2027-01-04')}),
                         ["DM_VK_SAME: rt-config's epoch gate has epoch 3 and old default 0, the row 2 and 0"])
        self.assertEqual(env_switches.gate_problems({'DM_VK_PLAIN': ('3', '0', '2027-01-04')}),
                         ['DM_VK_PLAIN: read besides VKA_ENV, where no default gate applies (crates/rt-config/src/live.rs)'], 'rt-config reads it without an epoch gate')

    def test_rt_config_gate_read_elsewhere(self):
        live = '/// `DM_VK_SAME`: `-1` = epoch gate `VkSame`.\n"DM_VK_SAME" => {}\n'
        self.tree({'crates/rt-config/src/epochs.rs': self.RT_GATES, 'crates/rt-config/src/live.rs': live, 'engine/host/x.c': 'read("DM_VK_SAME");\n'})
        self.assertEqual(env_switches.gate_problems({'DM_VK_SAME': ('3', '0', '2027-01-04')}),
                         ['DM_VK_SAME: read besides rt-config, where its epoch gate does not apply (engine/host/x.c)'])

    def test_rt_config_gate_fn_cross_check(self):
        epochs = (
            self.RT_GATES
            + 'pub fn gate_id_from_env_key(key: &str) -> Option<PnEpochGateId> {\n'
            + '    match key {\n'
            + '        "DM_VK_SAME" => Some(PnEpochGateId::VkSame),\n'
            + '        "DM_VK_EXTRA" => Some(PnEpochGateId::VkSame),\n'
            + '        _ => None,\n'
            + '    }\n'
            + '}\n'
        )
        self.tree({'crates/rt-config/src/epochs.rs': epochs})
        probs = env_switches.gate_problems({'DM_VK_SAME': ('2', '1', '2027-01-04')})
        self.assertIn("DM_VK_SAME: rt-config's epoch gate has epoch 3 and old default 0, the row 2 and 1", probs)
        self.assertIn('DM_VK_EXTRA: registered in gate_id_from_env_key() (PnEpochGateId::VkSame) but missing from env_switches.tsv default gates', probs)
        self.tree({'crates/rt-config/src/epochs.rs': epochs})
        probs_missing = env_switches.gate_problems({
            'DM_VK_SAME': ('3', '0', '2027-01-04'),
            'DM_VK_EXTRA': ('3', '0', '2027-01-04'),
            'DM_VK_UNMAPPED': ('3', '0', '2027-01-04'),
        })
        self.assertIn(f'DM_VK_UNMAPPED: default gate in env_switches.tsv is missing from gate_id_from_env_key() in {env_switches.RT_CONFIG}/epochs.rs', probs_missing)

    def test_retire_by_status(self):
        import datetime
        gates = {
            'DM_A': ('1', '0', '2026-12-01'),
            'DM_B': ('2', '0', '2026-12-20'),
            'DM_C': ('3', '0', '2027-03-01'),
        }
        overdue, upcoming = env_switches.retire_by_status(gates, today=datetime.date(2026, 12, 16), warn_days=30)
        self.assertEqual(overdue, [('DM_A', '2026-12-01', -15)])
        self.assertEqual(upcoming, [('DM_B', '2026-12-20', 4)])

    def test_window(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            self.assertEqual(env_switches.window(d), (0, 0), 'no table')
            (d / 'peanuts-docs/reference').mkdir(parents=True)
            table = d / 'peanuts-docs/reference/env_switches.tsv'
            table.write_text('name\tclass\tmeaning\nDM_VK_A\tswitch\tA.\n', encoding='utf-8')
            self.assertEqual(env_switches.window(d), (0, 0), 'a table without the gate columns')
            table.write_text(env_switches.HEAD + 'DM_VK_A\tswitch\tA.\t4\t1\t2027-01-04\nDM_VK_B\tswitch\tB.\nDM_VK_C\tswitch\tC.\t9\t\t2027-01-04\n', encoding='utf-8')
            self.assertEqual(env_switches.window(d), (0, 4), 'a gate needs its old default')
            (d / env_switches.RETIRED).write_text('name\tepoch\nDM_VK_OLD\t2\n', encoding='utf-8')
            self.assertEqual(env_switches.window(d), (2, 4))
            (d / env_switches.RETIRED).write_text('name\tepoch\nDM_VK_OLD\t2\nDM_VK_NEWER\t6\n', encoding='utf-8')
            self.assertEqual(env_switches.window(d), (6, 6), 'the newest epoch never falls when a gate retires')

    def test_gate_lag(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            for g, rows in (('A', 'name\tA\n'), ('B', 'name\tB\nbaseline\t2\n'), ('C', 'baseline\t5\nname\tC\n')):
                (d / g).mkdir()
                (d / g / 'game.tsv').write_text(rows, encoding='utf-8')
            (d / 'notes').mkdir()   # a folder without a game.tsv is no profile
            self.assertEqual(env_switches.gate_lag(0, d), ([], 3), 'no default gates')
            self.assertEqual(env_switches.gate_lag(2, d), (['A'], 3), 'a game without the row is at 0')
            self.assertEqual(env_switches.gate_lag(6, d), (['A', 'B', 'C'], 3))
        lag, n = env_switches.gate_lag(env_switches.window()[1])
        self.assertGreater(n, 0)
        r = subprocess.run([sys.executable, str(REPO / 'packer/env_switches.py'), '--check'], capture_output=True, text=True, encoding='utf-8')
        self.assertIn(f'gate lag: {len(lag)} of {n} games have a baseline below the newest epoch', r.stdout)


if __name__ == '__main__':
    unittest.main()
