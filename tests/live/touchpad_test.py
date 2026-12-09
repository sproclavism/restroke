#!/usr/bin/env python3
"""End-to-end test of restroke's touchpad support with a fake touchpad.

The fake touchpad goes through the real daemon and Hyprland's libinput, so
this checks that normal touchpad use (pointer, taps, two-finger scrolling,
tap-and-drag) is unaffected, and that "two-finger tap, then draw" triggers
gestures. Your real devices are left alone.

Needs contrib/70-restroke.rules and contrib/71-restroke-touchpad.rules, a
running Hyprland session with tap-to-click enabled, and no mouse movement
while it runs.

    cargo build && uv run --with evdev python tests/live/touchpad_test.py
"""
import math
import subprocess
import time

import evdev
from evdev import AbsInfo, ecodes as e

from common import BIN, Listener, Session, cursor, cursor_xy, settle, wait_for

FAKE_NAME = "fake-test-touchpad"
RES = 12  # units per mm
W, H = 100 * RES, 70 * RES

CONFIG = f"""
[devices]
include = ["{FAKE_NAME}"]
allow_virtual = ["{FAKE_NAME}"]

[touchpad]
enabled = true

[[gesture]]
name = "Swipe right"
command = "touch {{tmp}}/swipe-right"
strokes = [[0, 0.5, 1, 0.5]]

[[gesture]]
name = "Swipe down"
command = "touch {{tmp}}/swipe-down"
strokes = [[0.5, 0, 0.5, 1]]
"""

TOOLS = [e.BTN_TOOL_FINGER, e.BTN_TOOL_DOUBLETAP, e.BTN_TOOL_TRIPLETAP]


class FakePad:
    """A multitouch (protocol B) touchpad that, like the kernel, only
    reports values that changed."""

    def __init__(self):
        caps = {
            e.EV_KEY: [e.BTN_LEFT, e.BTN_TOUCH, *TOOLS],
            e.EV_ABS: [
                (e.ABS_X, AbsInfo(0, 0, W, 0, 0, RES)),
                (e.ABS_Y, AbsInfo(0, 0, H, 0, 0, RES)),
                (e.ABS_MT_SLOT, AbsInfo(0, 0, 4, 0, 0, 0)),
                (e.ABS_MT_POSITION_X, AbsInfo(0, 0, W, 0, 0, RES)),
                (e.ABS_MT_POSITION_Y, AbsInfo(0, 0, H, 0, 0, RES)),
                (e.ABS_MT_TRACKING_ID, AbsInfo(0, 0, 65535, 0, 0, 0)),
            ],
        }
        self.ui = evdev.UInput(
            caps, name=FAKE_NAME, vendor=0x1, product=0x3, bustype=0x18,
            input_props=[e.INPUT_PROP_POINTER, e.INPUT_PROP_BUTTONPAD],
        )
        self.slot = 0
        self.slots = [{"id": -1, "x": None, "y": None} for _ in range(5)]
        self.abs = {}
        self.keys = set()
        self.next_id = 1

    def _abs(self, code, value):
        if self.abs.get(code) != value:
            self.abs[code] = value
            self.ui.write(e.EV_ABS, code, value)

    def _key(self, code, down):
        if (code in self.keys) != down:
            (self.keys.add if down else self.keys.discard)(code)
            self.ui.write(e.EV_KEY, code, int(down))

    def frame(self, touches, dt=0.01):
        """touches: list of (x_mm, y_mm), one per finger (slot = index)."""
        for i, s in enumerate(self.slots):
            t = touches[i] if i < len(touches) else None
            changes = []
            if t is None:
                if s["id"] >= 0:
                    changes.append((e.ABS_MT_TRACKING_ID, -1))
                    s["id"] = -1
            else:
                x, y = round(t[0] * RES), round(t[1] * RES)
                if s["id"] < 0:
                    s["id"] = self.next_id
                    self.next_id += 1
                    changes.append((e.ABS_MT_TRACKING_ID, s["id"]))
                if s["x"] != x:
                    changes.append((e.ABS_MT_POSITION_X, x)); s["x"] = x
                if s["y"] != y:
                    changes.append((e.ABS_MT_POSITION_Y, y)); s["y"] = y
            if changes:
                if self.slot != i:
                    self.ui.write(e.EV_ABS, e.ABS_MT_SLOT, i)
                    self.slot = i
                for code, v in changes:
                    self.ui.write(e.EV_ABS, code, v)
        if touches:
            self._abs(e.ABS_X, round(touches[0][0] * RES))
            self._abs(e.ABS_Y, round(touches[0][1] * RES))
        self._key(e.BTN_TOUCH, bool(touches))
        for n, tool in enumerate(TOOLS, start=1):
            self._key(tool, len(touches) == n)
        self.ui.syn()
        time.sleep(dt)

    def tap(self, fingers, x=50, y=35):
        pts = [(x + 15 * i, y) for i in range(fingers)]
        for _ in range(4):
            self.frame(pts)
        self.frame([])

    def stroke(self, path):
        """One finger along `path` (mm), then lift."""
        for p in path:
            self.frame([p])
        self.frame([])

    def close(self):
        self.ui.close()


def line(x0, y0, x1, y1, n=25):
    return [(x0 + (x1 - x0) * i / n, y0 + (y1 - y0) * i / n) for i in range(n + 1)]


def circle(cx=50, cy=35, r=18, n=50):
    return [(cx + r * math.cos(2 * math.pi * i / n), cy + r * math.sin(2 * math.pi * i / n)) for i in range(n + 1)]


def tap_then(pad, path, gap=0.05):
    pad.tap(2)
    time.sleep(gap)
    pad.stroke(path)


def pointer_move(pad, listener, mm=20):
    """Moves one finger right by `mm`; returns how far the cursor moved."""
    listener.center_cursor()
    x0, _ = cursor_xy()
    pad.stroke(line(30, 35, 30 + mm, 35, n=30))
    settle(0.2)
    return cursor_xy()[0] - x0


def basics(pad, listener, check, label):
    """Normal touchpad use; must behave the same with and without restroke."""
    moved = pointer_move(pad, listener)
    check(f"{label}: one-finger move moves the pointer", moved > 10, f"moved {moved}px")

    listener.center_cursor(); listener.lines_since_mark()
    pad.tap(1); settle(0.6)
    got = listener.text_since_mark()
    check(f"{label}: one-finger tap left-clicks", "PRESS button=1" in got, got)

    pad.tap(2); settle(0.9)
    got = listener.text_since_mark()
    check(f"{label}: two-finger tap right-clicks", "PRESS button=3" in got and "RELEASE button=3" in got, got)

    for i in range(15):
        pad.frame([(40, 20 + i * 2), (55, 20 + i * 2)])
    pad.frame([]); settle(0.5)
    got = listener.text_since_mark()
    check(f"{label}: two-finger scroll scrolls", "SCROLL" in got, got)
    return moved


def main():
    s = Session("restroke-touchpad-", CONFIG)
    tmp, check = s.tmp, s.check
    listener = Listener(tmp)
    pad = FakePad()
    try:
        listener.wait_ready()
        time.sleep(0.5)

        # Baseline: the fake touchpad straight into libinput, no restroke.
        base_moved = basics(pad, listener, check, "baseline")

        s.start_daemon()
        if not check("daemon grabs the fake touchpad", wait_for(lambda: s.grabbed(FAKE_NAME)), s.daemon_log.read_text()):
            return
        settle(0.3)

        moved = basics(pad, listener, check, "restroke")
        check("pointer speed unchanged", abs(moved - base_moved) <= max(4, base_moved * 0.2), f"{base_moved}px vs {moved}px")

        listener.center_cursor(); listener.lines_since_mark()
        before = cursor()
        tap_then(pad, line(30, 35, 70, 35)); settle()
        got = listener.text_since_mark()
        check("tap + draw right runs its action", (tmp / "swipe-right").exists(), s.daemon_log.read_text()[-500:])
        check("tap + draw: no click reaches the window", "PRESS" not in got, got)
        check("tap + draw: cursor does not move", cursor() == before, f"{before} -> {cursor()}")

        tap_then(pad, line(50, 10, 50, 60)); settle()
        check("tap + draw down runs its action", (tmp / "swipe-down").exists())

        # After swallowed gestures the mirror must still be in sync.
        moved = pointer_move(pad, listener)
        check("after gestures: pointer moves normally", abs(moved - base_moved) <= max(4, base_moved * 0.2), f"{base_moved}px vs {moved}px")
        listener.center_cursor(); listener.lines_since_mark()
        pad.tap(1); settle(0.6)
        check("after gestures: tap still clicks", "PRESS button=1" in listener.text_since_mark())

        # Tap, then hold still: libinput's two-finger tap-and-drag (right drag).
        listener.center_cursor(); listener.lines_since_mark()
        pad.tap(2)
        time.sleep(0.05)
        for _ in range(35):
            pad.frame([(50, 35)])
        for p in line(50, 35, 60, 35, n=10):
            pad.frame([p])
        got_during = listener.text_since_mark()
        pad.frame([]); settle(1.0)
        got_after = listener.text_since_mark()
        check("tap + hold becomes a right-button drag", "PRESS button=3" in got_during, got_during)
        check("right-button drag is released after lifting", "RELEASE button=3" in got_after, got_after)

        # Too slow: the drawing touch comes after tap_wait_ms.
        (tmp / "swipe-right").unlink()
        listener.center_cursor(); listener.lines_since_mark()
        tap_then(pad, line(30, 35, 70, 35), gap=0.5); settle(0.6)
        got = listener.text_since_mark()
        check("slow follow-up is not a gesture", not (tmp / "swipe-right").exists())
        check("slow follow-up: the tap still right-clicks", "PRESS button=3" in got, got)

        rec = subprocess.Popen(
            [str(BIN), "record", "Circle", "--command", f"touch {tmp}/circle", "-c", str(s.cfg)],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        time.sleep(0.6)
        tap_then(pad, circle())
        out, _ = rec.communicate(timeout=10)
        check("record a touchpad gesture", rec.returncode == 0 and "Circle" in s.cfg.read_text(), out)
        time.sleep(0.3)
        tap_then(pad, circle(r=12, n=40)); settle()
        check("recorded touchpad gesture is recognised", (tmp / "circle").exists(), s.daemon_log.read_text()[-500:])

        check("daemon exits cleanly", s.stop_daemon() == 0)
        settle(0.3)
        moved = pointer_move(pad, listener)
        check("touchpad works directly after daemon exit", moved > 10, f"moved {moved}px")
    finally:
        pad.close()
        listener.close()
        s.finish()


if __name__ == "__main__":
    main()
