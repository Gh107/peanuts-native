"""Live control's "env KEY=VALUE" lines and their readers (rt-vk-backend diag/live_switches.rs, diag/host/live.rs; peanuts-docs/development/android/TESTING.md "Live control").
A line sets the switch only in the replay's override table: the process environment is never changed while the game runs (bionic's setenv frees the environ array other
threads walk in getenv). So a switch in live_switches.rs's live table must be read through the table (VKA_ENV, VKA_ENV_STR, vka_env_str), never with getenv, except by a reader
that runs once at start. live_switches.rs tests the tables themselves."""
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
VK = ROOT / 'engine/gfx/vk_android'
DIAG = ROOT / 'crates/rt-vk-backend/src/diag'
# getenv readers of a live-table switch that run once, at start (the switch is not live there, and never was)
START_ONLY = {
    ('engine/host/loader.c', 'DM_VK_PICTURE_ASPECT'),            # the aspect plan, when main is loaded
    ('engine/gfx/vk_android/vka_framegen.c', 'DM_LSFG'),          # settings_init: the start's settings; live lines go through nxhost_framegen_set
    ('engine/gfx/vk_android/vka_framegen.c', 'DM_LSFG_MULT'),
    ('engine/gfx/vk_android/vka_framegen.c', 'DM_LSFG_TARGET'),
    ('engine/gfx/vk_android/vka_framegen.c', 'DM_LSFG_FLOW'),
    ('engine/host/probe.c', 'DM_DRS'),                            # drs_install: the start's range (drs_clamp reads it live through vka_env_str)
}


def code(text):
    """The text without // comments (enough for these files: no // inside the strings looked at)"""
    return '\n'.join(line.split('//', 1)[0] for line in text.splitlines())


def functions(text):
    """(name, body) of each top-level function definition: a line at column 0 ending a declarator with '{', its body to the matching brace"""
    for m in re.finditer(r'(?m)^[A-Za-z_][^;\n{}]*?\b([A-Za-z_]\w*)\s*\([^;{}]*\)\s*(?:__attribute__\s*\(\([^;{}]*\)\)\s*)?\{', text):
        depth, i = 0, m.end() - 1
        while i < len(text):
            if text[i] == '{':
                depth += 1
            elif text[i] == '}':
                depth -= 1
                if not depth:
                    break
            i += 1
        yield m.group(1), text[m.end():i]


def table(name):
    src = (DIAG / 'live_switches.rs').read_text(encoding='utf-8')
    body = src[src.index(f'const {name}: &[&str] = &['):]
    return re.findall(r'"([A-Z0-9_]+)"', code(body[:body.index('\n];')]))


class LiveEnvReaders(unittest.TestCase):
    def test_apply_never_changes_the_environment(self):
        for f in ('live_switches.rs', 'host/live.rs', 'host/ctl.rs'):
            text = code((DIAG / f).read_text(encoding='utf-8'))
            self.assertIsNone(re.search(r'\b(setenv|unsetenv|putenv|set_var|remove_var)\s*\(', text), f)

    def test_a_control_line_starts_from_frame_generations_own_defaults(self):
        ctl, fg = (f.read_text(encoding='utf-8') for f in (DIAG / 'host/live.rs', VK / 'vka_framegen.c'))
        start = ctl[ctl.index('fn at_start() -> Self {'):]
        line = ctl[ctl.index('fn take(&mut self, key: &CStr, value: &CStr) -> bool {'):]
        for key, name in (('MULT', 'g_mult'), ('TARGET', 'g_target'), ('FLOW', 'g_flow')):
            own = re.search(r'static _Atomic int g_on = -1,[^;]*\b' + name + r'(?: = (\d+))?[,;]', fg)
            default = own.group(1) or '0'
            self.assertEqual(re.search(r'number\(c"DM_LSFG_' + key + r'", (\d+)\)', start).group(1), default, key)
            self.assertEqual(re.search(r'b"DM_LSFG_' + key + r'" => self\.\w+ = number\((\d+)\)', line).group(1), default, key)   # "env KEY=" gives the same back

    def test_live_switches_are_not_read_with_getenv(self):
        live = table('LIVE')
        for k in ('DM_VK_PICTURE_ASPECT', 'DM_VK_SWAP_RB', 'DM_VK_SKIP_FS', 'DM_VK_BISECT', 'DM_VK_BIND_LOG', 'DM_VK_DRAW_SKIP_KEY', 'DM_VK_DISPATCH_SKIP',
                  'DM_VK_DISPATCH_SKIP_KEY', 'DM_VK_PEEK_DUMP', 'DM_VK_NANSCAN_DUMP', 'DM_VK_CRT', 'DM_VK_NDSR', 'DM_VK_FSR', 'DM_VK_PRESENT_SGSR'):
            self.assertIn(k, live)
        found = []
        for p in sorted((ROOT / 'engine').rglob('*')):
            if p.suffix not in ('.c', '.h', '.inc', '.cpp') or 'tests' in p.parts or 'test' in p.parts:
                continue
            text = code(p.read_text(encoding='utf-8', errors='replace'))
            rel = p.relative_to(ROOT).as_posix()
            for m in re.finditer(r'getenv\("([A-Z0-9_]+)"\)', text):
                if m.group(1) in live and (rel, m.group(1)) not in START_ONLY:
                    found.append(f'{rel}:{text.count(chr(10), 0, m.start()) + 1} {m.group(1)}')
        self.assertEqual(found, [], 'a live switch read with getenv: live control does not change the environment, read it with VKA_ENV / VKA_ENV_STR / vka_env_str')

    def test_no_getenv_where_the_generation_is_checked(self):
        # A function that looks at the live control's generation (vka_env_gen) to read a switch again must read it from the table: with getenv it sees only the start's
        # value, so the switch silently stopped being live when live control stopped calling setenv (probe.c's DM_PROBE_LIVE, DM_PROBE_WATCH and DM_DRS did)
        found = []
        for p in sorted((ROOT / 'engine').rglob('*')):
            if p.suffix not in ('.c', '.h', '.inc', '.cpp') or 'tests' in p.parts or 'test' in p.parts:
                continue
            text = code(p.read_text(encoding='utf-8', errors='replace'))
            if 'env_gen' not in text:
                continue
            for name, body in functions(text):
                if re.search(r'\benv_gen\b|\bvka_env_gen\b', body) and re.search(r'\bgetenv\s*\(', body):
                    found.append(f'{p.relative_to(ROOT).as_posix()}: {name}')
        self.assertEqual(found, [], 'reads a switch again when the generation moves, but with getenv: use VKA_ENV / VKA_ENV_STR / vka_env_str (or a weak vka_env_str)')

    def test_restart_only_switches(self):
        restart = table('RESTART')
        for k in ('DM_VK_FD_ALIAS', 'DM_VK_DISP_OBJ'):
            self.assertIn(k, restart)

    def test_framegen_lines_change_only_the_named_settings(self):
        src = code((DIAG / 'host/live.rs').read_text(encoding='utf-8'))
        apply = src[src.index('fn apply() {'):src.index('fn vka_ctl_sub() {')]
        self.assertNotIn('env::var', apply)
        self.assertIn('generation.take(', apply)
        line = src[src.index('fn take('):src.index('fn nxhost_framegen_request(')]
        for k in ('"DM_LSFG"', '"DM_LSFG_MULT"', '"DM_LSFG_TARGET"', '"DM_LSFG_FLOW"'):
            self.assertIn(k, line)
        launch = (ROOT / 'app/src/main/cpp/nxlaunch.c').read_text(encoding='utf-8')
        jni = launch[launch.index('Java_dev_peanuts_app_Native_frameGenSet'):launch.index('Java_dev_peanuts_app_Native_frameGenStatus')]
        self.assertIn('nxhost_framegen_request(', jni, 'the in-game panel\'s settings are kept for live control')


if __name__ == '__main__':
    unittest.main()
