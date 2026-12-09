#!/usr/bin/env python3
"""End-to-end test of window targeting (groups, apps, overrides, app
settings) with two real windows and a fake mouse. Needs Hyprland with
`follow_mouse = 1`; don't move the mouse while it runs.

    cargo build && uv run --with evdev python tests/live/targeting_test.py
"""
import time

import evdev
from evdev import ecodes as e

from common import Listener, Session, hypr, settle, wait_for

FAKE_NAME = "fake-test-mouse"
A, B = "restroke-test-a", "restroke-test-b"

CONFIG = f"""
[settings]
gesture_button = "right"

[devices]
include = ["{FAKE_NAME}"]
allow_virtual = ["{FAKE_NAME}"]

[trail]
enabled = false

[[group]]
name = "Test windows"

[[app]]
name = "Window A"
group = "Test windows"
match = {{ class = "{A}" }}

[[gesture]]
name = "Swipe right"
command = "touch {{tmp}}/global-right"
strokes = [[0, 0.5, 1, 0.5]]
override = {{ "Window A" = {{ command = "touch {{tmp}}/a-right" }} }}

[[gesture]]
name = "Swipe down"
in = "Test windows"
command = "touch {{tmp}}/group-down"
strokes = [[0.5, 0, 0.5, 1]]
"""


def make_fake_mouse():
    caps = {e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT, e.BTN_MIDDLE], e.EV_REL: [e.REL_X, e.REL_Y]}
    return evdev.UInput(caps, name=FAKE_NAME, vendor=0x1, product=0x2)


def nudge(ui):
    """A tiny real movement, so Hyprland's follow_mouse focuses the window."""
    for d in (2, -2):
        ui.write(e.EV_REL, e.REL_X, d); ui.syn(); time.sleep(0.03)


def draw(ui, dx, dy, btn=e.BTN_RIGHT, steps=25):
    ui.write(e.EV_KEY, btn, 1); ui.syn(); time.sleep(0.01)
    for _ in range(steps):
        if dx:
            ui.write(e.EV_REL, e.REL_X, dx)
        if dy:
            ui.write(e.EV_REL, e.REL_Y, dy)
        ui.syn(); time.sleep(0.006)
    ui.write(e.EV_KEY, btn, 0); ui.syn()


def main():
    s = Session("restroke-targeting-", CONFIG)
    tmp, check = s.tmp, s.check
    win_a = Listener(tmp, cls=A, title="Window A")
    win_b = Listener(tmp, cls=B, title="Window B")
    ui = make_fake_mouse()

    def over(win):
        win.center_cursor()
        nudge(ui)
        return wait_for(lambda: win.cls in hypr("activewindow"), timeout=2)

    def files():
        return sorted(p.name for p in tmp.iterdir() if p.suffix == "" and "-" in p.name and p.is_file())

    def clear():
        for f in files():
            (tmp / f).unlink()

    try:
        win_a.wait_ready()
        win_b.wait_ready()
        s.start_daemon()
        if not check("daemon grabs the fake mouse", wait_for(lambda: s.grabbed(FAKE_NAME)), s.daemon_log.read_text()):
            return

        check("focus window A", over(win_a))
        status = s.restroke("status").stdout
        check("status shows the app's chain", "applies: Window A › Test windows › global" in status, status)
        draw(ui, 15, 0); settle()
        check("override: swipe right runs A's action", files() == ["a-right"], str(files()))
        clear()
        draw(ui, 0, 15); settle()
        check("group gesture works in its app", files() == ["group-down"], str(files()))
        clear()

        check("focus window B", over(win_b))
        draw(ui, 15, 0); settle()
        check("elsewhere: the global action", files() == ["global-right"], str(files()))
        clear()
        draw(ui, 0, 15); settle()
        check("group gesture doesn't exist outside its group", files() == [], str(files()))

        # App settings: gestures off in window A.
        s.cfg.write_text(s.cfg.read_text().replace('match = { class = "' + A + '" }',
                                                   'match = { class = "' + A + '" }\ngestures = false'))
        check("reload", "reloaded" in s.restroke("reload").stdout)
        check("focus window A again", over(win_a))
        time.sleep(0.2)
        win_a.lines_since_mark()
        draw(ui, 15, 0); settle()
        got = win_a.text_since_mark()
        check("gestures off: no action", files() == [], str(files()))
        check("gestures off: right button reaches the app immediately", "PRESS button=3" in got, got)

        # App settings: a different gesture button in window A.
        s.cfg.write_text(s.cfg.read_text().replace("gestures = false", 'gesture_button = "middle"'))
        s.restroke("reload")
        over(win_a)
        time.sleep(0.2)
        draw(ui, 15, 0); settle()
        check("per-app button: right is a normal button there", files() == [], str(files()))
        draw(ui, 15, 0, btn=e.BTN_MIDDLE); settle()
        check("per-app button: middle draws gestures there", files() == ["a-right"], str(files()))
        clear()
        over(win_b)
        time.sleep(0.2)
        draw(ui, 15, 0); settle()
        check("other windows keep the global button", files() == ["global-right"], str(files()))
    finally:
        ui.close()
        win_a.close()
        win_b.close()
        s.finish()


if __name__ == "__main__":
    main()
