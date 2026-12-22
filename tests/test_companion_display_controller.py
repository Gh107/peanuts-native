# Peanuts Native - CompanionDisplayController & Brightness Observer Tests
# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
"""Verifies Activity-scoped CompanionDisplayController extraction and CompanionPage pause/stop behavior:
1. Companion.java holds only the active CompanionDisplayController reference and gates Activity-scoped calls on owns(game).
2. CompanionDisplayController.java has zero mutable static fields and routes hide/resume/dismiss through unified helpers.
3. CompanionPage.pause() pauses polling and presentation presence WITHOUT unregistering brightnessObserver,
   while CompanionPage.stop() performs full teardown (including unregisterContentObserver).
4. CompanionPresentation.pausePage()/resumePage()/stopPage() wire pause(), Bridge.frameAgain(), and stop() cleanly.
5. Zero internal Class.forName calls (scripts/check_no_internal_reflection.py).
"""

from __future__ import annotations

import re
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PEANUTS = ROOT / "app/src/main/java/dev/peanuts/companion"


def body(src: str, head: str) -> str:
    b = src[src.index(head):]
    return b[:b.index("\n    }")]


class CompanionDisplayControllerTests(unittest.TestCase):
    def test_companion_facade_holds_only_active_controller_ref_and_checks_ownership(self) -> None:
        src = (PEANUTS / "Companion.java").read_text(encoding="utf-8")
        static_fields = [m.strip() for m in re.findall(r"^[ \t]*private\s+static\s+(?!final\b).+;", src, re.M)]
        self.assertEqual(
            static_fields,
            ["private static CompanionDisplayController active;"],
            f"Companion must hold only the active controller reference, found: {static_fields}",
        )
        for head in (
            "public static void stop(Activity game) {",
            "public static void away(Activity game) {",
            "public static void back(Activity game) {",
            "public static void gameOnTop(Activity game) {",
            "public static Boolean toggleScreen(Activity game) {",
            "public static Boolean screenShown(Activity game) {",
            "static boolean besideFree(Activity game) {",
            "public static String notHere(Activity game) {",
            "public static void openHere(Activity game) {",
        ):
            self.assertIn("controller.owns(game)", body(src, head), head)

    def test_controller_has_no_mutable_static_fields_and_unified_presentation_paths(self) -> None:
        ctrl = (PEANUTS / "CompanionDisplayController.java").read_text(encoding="utf-8")
        mutable_statics = re.findall(
            r"^\s*(?:private\s+|public\s+)?static\s+(?!final\b|void\b|boolean\b|int\b|String\b|Display\b).+;",
            ctrl,
            re.M,
        )
        self.assertEqual(mutable_statics, [], f"unexpected mutable static fields: {mutable_statics}")
        for token in (
            "private boolean hidePresentation()",
            "private boolean resumePresentation()",
            "private void dismissPresentation()",
            "shown.pausePage()",
            "shown.resumePage()",
            "shown.isShowing() && !shown.isPaused()",
            "p.dismiss()",
            "p.stopPage()",
            "listenerDm.unregisterDisplayListener(listener)",
        ):
            self.assertIn(token, ctrl)

    def test_companion_page_pause_preserves_brightness_observer_and_stop_tears_down(self) -> None:
        page = (PEANUTS / "CompanionPage.java").read_text(encoding="utf-8")
        pause = body(page, "void pause() {")
        stop = body(page, "void stop() {")

        self.assertIn("Bridge.present(false)", pause)
        self.assertIn("ui.removeCallbacksAndMessages(null);", pause)
        self.assertNotIn("brightnessObserver", pause)
        self.assertNotIn("unregisterContentObserver", pause)

        self.assertIn("pause();", stop)
        self.assertIn("unregisterContentObserver(brightnessObserver)", stop)
        self.assertIn("brightnessObserver = null;", stop)

        pres = (PEANUTS / "CompanionPresentation.java").read_text(encoding="utf-8")
        pause_page = body(pres, "void pausePage() {")
        resume_page = body(pres, "void resumePage() {")
        stop_page = body(pres, "void stopPage() {")
        self.assertIn("page.pause();", pause_page)
        self.assertNotIn("page.stop();", pause_page)
        self.assertIn("Bridge.frameAgain();", resume_page)
        self.assertIn("page.start();", resume_page)
        self.assertIn("page.stop();", stop_page)
        self.assertIn("page.stop();", pres[pres.index("protected void onStop()"):])

    def test_no_internal_reflection_guardrail(self) -> None:
        res = subprocess.run(
            [sys.executable, str(ROOT / "scripts/check_no_internal_reflection.py")],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)


if __name__ == "__main__":
    unittest.main()
