"""The SD card with a mod's folder in front of it (DM_SDCARD_OVERLAY, crates/rt-horizon/src/host_os/fs): a file or folder the game creates there is found when it opens it.
The name index (names.rs Index) is built once per folder and never refreshed, so only read-only folders may use it; a writable mount walks its folder.
A path with no mount name never reaches an entry an Unmount freed (its name is empty).
A write never changes a mod's file: OpenFile for writing gets the game's own copy (made from the mod's), the game reads that copy back, and a delete of a file
only a mod has answers "not found" with the mod's file kept. The game's calls are in tests/native/t_fs_sd_card.c."""
from pathlib import Path
import subprocess
import tempfile
import unittest

if __package__:
    from .fs_host import CAN_RUN, build
else:
    from fs_host import CAN_RUN, build


@unittest.skipUnless(CAN_RUN, "the host's files build as if for Android on Linux")
class SdOverlay(unittest.TestCase):
    def test_the_game_s_files_and_the_mod_s(self):
        with tempfile.TemporaryDirectory() as t:
            d = Path(t)
            (d / 'mod/engage/config').mkdir(parents=True)
            (d / 'mod/engage/config/settings.txt').write_text('mods-settings')
            (d / 'mod/engage/config/other.txt').write_text('mod-other')
            r = subprocess.run([build('t_fs_sd_card', d), d], capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr[-1500:])
            self.assertEqual(sorted(p.name for p in (d / 'card/engage/config').iterdir()), ['save.bin', 'settings.txt'])   # no temporary copy left, no empty other.txt
            self.assertEqual((d / 'mod/engage/config/settings.txt').read_text(), 'mods-settings')
            self.assertEqual((d / 'card/engage/config/settings.txt').read_text(), 'GAME-settings')
            self.assertEqual((d / 'mod/engage/config/other.txt').read_text(), 'mod-other')


if __name__ == '__main__':
    unittest.main()
