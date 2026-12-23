"""Occlusion queries handed to the completion thread at each submission's end (vka_exec.c sub_commit, #1955).

A game that begins queries every frame and reports rarely kept them all in flight until the ring was full. The flush posts the queries closed in a
submission as a segment without a record; the completion thread adds it to the running count and gives the queries back. What it does is held in
crates/rt-vk-backend/src/exec/reference.rs (rare_reports_do_not_fill_the_ring); here only when it is called."""
from pathlib import Path
import re
import unittest

REPO = Path(__file__).resolve().parents[2]
SOURCE = REPO / 'engine/gfx/vk_android/vka_exec.c'


class OcclusionFlush(unittest.TestCase):
    def test_flush_before_the_post_list_is_taken(self) -> None:   # the segment goes with this submission's fence, after the pass (and its query) ends
        source = SOURCE.read_text()
        body = source[source.index('static uint64_t sub_commit('):]
        body = body[:body.index('\n}\n')]
        flush = re.search(r'vka_rp_end(_why\(PN_RG_END_SUBMISSION\)|\(\));\s*pn_vkb_oq_flush\(g_cb\);', body)
        self.assertIsNotNone(flush, 'sub_commit: the pass end then the flush')
        self.assertLess(flush.start(), body.index('pn_vkb_effects_commit(fence, signal, &carried);'))


if __name__ == '__main__':
    unittest.main()
