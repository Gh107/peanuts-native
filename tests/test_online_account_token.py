"""Online play: the provider game token and direct id_token handled by crates/rt-multiplayer/src/online/account.rs.
Tokens are validated where they enter (startup lines and renewals via Native.nextendoToken / Native.onlineIdToken -> nxlaunch.c -> nxhost_*)
and swapped under a lock without forcing early initialization."""
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
ACCOUNT = ROOT / 'crates/rt-multiplayer/src/online/account.rs'
NXLAUNCH = ROOT / 'app/src/main/cpp/nxlaunch.c'
NATIVE = ROOT / 'app/src/main/java/dev/peanuts/app/Native.java'


def function(text, head):
    a = text.index(head)
    return text[a:text.index('\n}\n', a) + 3]


class Wiring(unittest.TestCase):
    def test_renewal_reaches_the_host(self):
        native = NATIVE.read_text(encoding='utf-8')
        self.assertIn('static native void nextendoToken(String token);', native)
        self.assertIn('static native void onlineIdToken(String token);', native)
        launch = NXLAUNCH.read_text(encoding='utf-8')
        jni = function(launch, 'JNIEXPORT void JNICALL Java_dev_peanuts_app_Native_nextendoToken(')
        self.assertIn('#pragma weak nxhost_nextendo_token', launch)
        self.assertIn('if (!token || !nxhost_nextendo_token) return;', jni)
        self.assertNotIn('fprintf', jni)   # never logged on the way
        self.assertIn('#pragma weak nxhost_online_id_token', launch)
        for hidden in ('PN_ONLINE_PID', 'PN_ONLINE_TOKEN', 'PN_ONLINE_ID_TOKEN', 'PN_ONLINE_COUNTRY'):
            self.assertIn(f'"{hidden}"', launch, f'{hidden} must be masked in log_env')

        account = ACCOUNT.read_text(encoding='utf-8')
        renew = function(account, 'fn renew_game_token(t: &str) {')
        self.assertIn('if !token_ok(t)', renew)
        self.assertIn('lock_account().renew_game_token(t)', renew)
        self.assertNotIn('ensure_init', renew)   # a renewal before start must not settle the account on an empty env
        self.assertNotIn('{t}', renew)
        renew_id = function(account, 'fn renew_id_token(t: &str) {')
        self.assertIn('if !id_token_ok(t)', renew_id)
        self.assertIn('lock_account().renew_id_token(t)', renew_id)
        self.assertNotIn('ensure_init', renew_id)
        self.assertNotIn('{t}', renew_id)
        self.assertIn('pub unsafe extern "C" fn nxhost_nextendo_token(', account)
        self.assertIn('pub unsafe extern "C" fn nxhost_online_id_token(', account)
        self.assertIn('if !self.renewed {', account)
        self.assertIn('if !self.id_renewed {', account)
        self.assertIn('parse_decimal_u64(&p)', account)
        self.assertIn('PN_ONLINE_ID_TOKEN', account)
        self.assertIn('PN_ONLINE_PROVIDER', account)
        self.assertIn('token_kid_for_provider', account)
        self.assertIn('token_claim_for_provider', account)
        a = account.index('    unsafe extern "C" fn acc_load_token(')
        load_tok = account[a:account.index('\n    }\n', a) + 7]
        snap = load_tok.index('let (direct, nex) = {')
        build = load_tok.index('build_id_token_with(')
        self.assertLess(snap, build)
        self.assertNotIn('lock_account()', load_tok[build:])
        self.assertIn('fn token_validation_matrix()', account)
        self.assertIn('fn renewal_before_init_and_decimal_pid()', account)


if __name__ == '__main__':
    unittest.main()
