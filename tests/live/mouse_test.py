#!/usr/bin/env python3
"""End-to-end test of the restroke daemon with a fake (uinput) mouse.

Your real mice are left alone: the test config only takes over the fake
device. Needs contrib/70-restroke.rules and a running Hyprland session.

    cargo build && uv run --with evdev python tests/live/mouse_test.py
"""
import math
import subprocess
import time

import evdev
from evdev import ecodes as e

from common import BIN, Listener, Session, cursor, settle, wait_for

FAKE_NAME = "fake-test-mouse"

CONFIG = f"""
[settings]
gesture_button = "right"
start_distance = 24
hold_timeout_ms = 250

[devices]
include = ["{FAKE_NAME}"]
allow_virtual = ["{FAKE_NAME}"]

[[gesture]]
name = "Swipe right"
command = "touch {{tmp}}/swipe-right"
strokes = [[0, 0.5, 1, 0.5]]

[[gesture]]
name = "Swipe down"
command = "touch {{tmp}}/swipe-down"
strokes = [[0.5, 0, 0.5, 1]]
"""


def make_fake_mouse():
    caps = {
        e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT, e.BTN_MIDDLE],
        e.EV_REL: [e.REL_X, e.REL_Y, e.REL_WHEEL, e.REL_WHEEL_HI_RES],
    }
    return evdev.UInput(caps, name=FAKE_NAME, vendor=0x1, product=0x2)


def click(ui, btn, hold=0.03):
    ui.write(e.EV_KEY, btn, 1); ui.syn(); time.sleep(hold)
    ui.write(e.EV_KEY, btn, 0); ui.syn()


def draw(ui, pts, btn=e.BTN_RIGHT):
    """Hold `btn` and move through the given relative steps."""
    ui.write(e.EV_KEY, btn, 1); ui.syn(); time.sleep(0.01)
    for dx, dy in pts:
        if dx:
            ui.write(e.EV_REL, e.REL_X, int(dx))
        if dy:
            ui.write(e.EV_REL, e.REL_Y, int(dy))
        ui.syn()
        time.sleep(0.006)
    ui.write(e.EV_KEY, btn, 0); ui.syn()


def circle_steps(r=150, n=60):
    pts = [(r * math.cos(2 * math.pi * i / n), r * math.sin(2 * math.pi * i / n)) for i in range(n + 1)]
    return [(round(b[0] - a[0]), round(b[1] - a[1])) for a, b in zip(pts, pts[1:])]


def main():
    s = Session("restroke-mouse-", CONFIG)
    tmp, check = s.tmp, s.check
    listener = Listener(tmp)
    ui = make_fake_mouse()
    try:
        listener.wait_ready()
        listener.center_cursor()

        s.start_daemon()
        if not check("daemon grabs the fake mouse", wait_for(lambda: s.grabbed(FAKE_NAME)), s.daemon_log.read_text()):
            return
        listener.lines_since_mark()

        click(ui, e.BTN_LEFT); settle()
        got = listener.text_since_mark()
        check("left click passes through", "PRESS button=1" in got and "RELEASE button=1" in got, got)

        click(ui, e.BTN_RIGHT); settle()
        got = listener.text_since_mark()
        check("short right click is replayed", "PRESS button=3" in got and "RELEASE button=3" in got, got)

        ui.write(e.EV_REL, e.REL_WHEEL, -1); ui.write(e.EV_REL, e.REL_WHEEL_HI_RES, -120); ui.syn(); settle()
        got = listener.text_since_mark()
        check("scroll wheel passes through", "SCROLL" in got, got)

        before = cursor()
        draw(ui, [(15, 0)] * 25); settle()
        got = listener.text_since_mark()
        check("swipe right runs its action", (tmp / "swipe-right").exists())
        check("swipe right: no click reaches the window", "PRESS" not in got, got)
        check("swipe right: cursor does not move", cursor() == before, f"{before} -> {cursor()}")

        draw(ui, [(0, 15)] * 25); settle()
        check("swipe down runs its action", (tmp / "swipe-down").exists())

        ui.write(e.EV_KEY, e.BTN_RIGHT, 1); ui.syn(); time.sleep(0.45)
        ui.write(e.EV_KEY, e.BTN_RIGHT, 0); ui.syn(); settle()
        got = listener.text_since_mark()
        check("holding still becomes a normal press", "PRESS button=3" in got and "RELEASE button=3" in got, got)

        (tmp / "swipe-right").unlink()
        ui.write(e.EV_KEY, e.BTN_RIGHT, 1); ui.syn()
        for _ in range(25):
            ui.write(e.EV_REL, e.REL_X, 15); ui.syn(); time.sleep(0.006)
        click(ui, e.BTN_LEFT)
        ui.write(e.EV_KEY, e.BTN_RIGHT, 0); ui.syn(); settle()
        got = listener.text_since_mark()
        check("other button mid-gesture cancels it", not (tmp / "swipe-right").exists())
        check("cancelled gesture leaks no clicks", "PRESS" not in got, got)

        rec = subprocess.Popen(
            [str(BIN), "record", "Circle", "--command", f"touch {tmp}/circle", "-c", str(s.cfg)],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        time.sleep(0.6)
        draw(ui, circle_steps())
        out, _ = rec.communicate(timeout=10)
        check("record saves a new gesture", rec.returncode == 0 and "Circle" in s.cfg.read_text(), out)
        check("recording does not run actions", not any((tmp / f).exists() for f in ("circle", "swipe-right")))
        time.sleep(0.3)
        draw(ui, circle_steps(r=90, n=50)); settle()
        check("recorded gesture is recognised", (tmp / "circle").exists(), s.daemon_log.read_text()[-600:])

        ui.close(); time.sleep(0.5)
        check("unplug is noticed", f"released {FAKE_NAME}" in s.daemon_log.read_text())
        ui = make_fake_mouse()
        check("replug is grabbed again", wait_for(lambda: s.grabbed(FAKE_NAME)))
        listener.lines_since_mark()
        click(ui, e.BTN_LEFT); settle()
        check("clicks work after replug", "PRESS button=1" in listener.text_since_mark())

        check("daemon exits cleanly on SIGINT", s.stop_daemon() == 0)
        check("control socket removed", not s.socket.exists())
        listener.lines_since_mark()
        click(ui, e.BTN_LEFT); settle()
        check("mouse works directly after daemon exit", "PRESS button=1" in listener.text_since_mark())
    finally:
        ui.close()
        listener.close()
        s.finish()


if __name__ == "__main__":
    main()
