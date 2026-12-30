"""Automatic defaults by driver (crates/rt-gpu-hal/src/auto_defaults.rs): every VKA_ENV / VKA_ENVF default in engine/gfx/vk_android that reads the driver (driver_id, qcom_old) or the HAL's defaults (vka_hal_defaults) has a rule
there, so the log prints its "[auto]" line; every rule's switch is one the host reads; and its peanuts-docs/reference/advanced_settings.tsv row says in its `default` text which driver it
depends on (the player-facing side of the same rule)."""
from pathlib import Path
import re
import sys
import unittest

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'packer'))
import advanced_switches as A

VKA = REPO / 'engine/gfx/vk_android'
AUTO = REPO / 'crates/rt-gpu-hal/src/auto_defaults.rs'
DRIVER = re.compile(r'\b(driver_id|qcom_old|driverID|vka_hal_defaults)\b')   # a driver test, or the HAL's per-backend defaults that replace it
DRIVER_WORDS = {'VKA_DRV_QCOM': "Qualcomm", 'VKA_DRV_TURNIP': 'Turnip'}


def env_calls(text):
    """(key, default expression) of each VKA_ENV / VKA_ENVF call, the default up to the call's closing parenthesis"""
    for m in re.finditer(r'VKA_ENVF?\(\s*"(DM_VK_[A-Z0-9_]+)"\s*,', text):
        depth, i = 1, m.end()
        while i < len(text) and depth:
            depth += {'(': 1, ')': -1}.get(text[i], 0)
            i += 1
        yield m.group(1), text[m.end():i - 1]


def rules():
    """{key: driver word} of the rules in auto_defaults.rs"""
    src = AUTO.read_text(encoding='utf-8')
    body = src[src.index('\nfn rules('):]
    body = body[:body.index('\n}\n')]
    out = {}
    # add(condition on the HAL's defaults, c"KEY", value, "<driver>", why): the fourth argument names the driver
    for m in re.finditer(r'\badd\((.*?),\s*c"(DM_VK_[A-Z0-9_]+)",\s*([^,]+?),\s*"([A-Za-z]+)"', body):
        word = m.group(4)
        out[m.group(2)] = word if word in ('Turnip', 'Qualcomm') else None
    return out


class AutoDefaults(unittest.TestCase):
    def test_every_driver_default_has_a_rule(self):
        r = rules()
        self.assertGreater(len(r), 5)
        missing = []
        for p in sorted(VKA.glob('*.[ch]')):
            if p.name == 'vka.h': continue
            for key, dflt in env_calls(p.read_text()):
                if DRIVER.search(dflt) and key not in r: missing.append(f'{p.name}: {key}')
        self.assertEqual(missing, [], 'a default by driver without a rule in auto_defaults.rs (no [auto] line in the log)')

    def test_rules_name_their_driver_and_read_switches(self):
        # the host reads a switch in vk_android or through rt-config (crates/rt-config/src: env name to typed field)
        src = '\n'.join([p.read_text() for p in VKA.glob('*.c')] + [p.read_text(encoding='utf-8') for p in (REPO / 'crates/rt-config/src').glob('*.rs')])
        rows = {x['name']: x for x in A.load()}
        bad = []
        for key, word in rules().items():
            if word is None: bad.append(f'{key}: rule keys on no driver')
            if f'"{key}"' not in src: bad.append(f'{key}: no vk_android source reads it')
            row = rows.get(key)
            if not row: bad.append(f'{key}: no peanuts-docs/reference/advanced_settings.tsv row'); continue
            if word and word.lower() not in row['default'].lower(): bad.append(f'{key}: advanced_settings.tsv default text does not name {word} ({row["default"]!r})')
        self.assertEqual(bad, [])

    def test_env_calls_parser(self):
        t = 'x = VKA_ENV("DM_VK_A", f(V.driver_id == 1)) + VKA_ENVF("DM_VK_B", 2.0);'
        self.assertEqual(list(env_calls(t)), [('DM_VK_A', ' f(V.driver_id == 1)'), ('DM_VK_B', ' 2.0')])


if __name__ == '__main__':
    unittest.main()
