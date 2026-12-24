"""Exercise the guest-buffer probes against mock drivers with broken mappings."""
import sys
import unittest

if __package__:
    from .native_tools import host_hal_lib, run_native
else:
    from native_tools import host_hal_lib, run_native


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux memfd_create required")
class PlacedMemoryProbeTest(unittest.TestCase):
    def test_advertised_but_broken_maps(self):
        self.run_probe("t_placed_memory.c")

    def test_fd_alias_probe_rejects_non_aliasing_export(self):
        self.run_probe("t_fd_alias.c")   # crates/rt-vk-backend/src/memory/alias.rs

    def run_probe(self, name):
        run_native(name, "-std=gnu11", "-g", "-fsanitize=address,undefined",
                   "-fno-sanitize-recover=all", "-I.", "-Ithird_party/vulkan-headers/include",
                   host_hal_lib(), "-lpthread", "-ldl", "-lm")


if __name__ == "__main__":
    unittest.main()
