#!/usr/bin/env python3
"""End-to-end test of the on-screen trail, using a fake mouse.

Draws gestures through the real daemon and checks the screen with `grim`:
the trail appears at the cursor while drawing, turns green (match) or red
(no match), lets clicks through, and disappears afterwards. Your real devices
are left alone; don't move the mouse while it runs.

    cargo build && uv run --with evdev python tests/live/trail_test.py
"""
import json
import math
import subprocess
import time

import evdev
from evdev import ecodes as e

from common import Listener, Session, cursor_xy, hypr, settle, wait_for

FAKE_NAME = "fake-test-mouse"
DRAW, MATCH, NOMATCH = (255, 0, 255), (0, 160, 0), (255, 0, 0)

CONFIG = f"""
[devices]
include = ["{FAKE_NAME}"]
allow_virtual = ["{FAKE_NAME}"]

[trail]
color = "#ff00ff"
matched_color = "#00a000"  # dark enough for white label text
unmatched_color = "#ff0000"
width = 6
fade_ms = 1200

[[gesture]]
name = "Swipe right"
command = "true"
strokes = [[0, 0.5, 1, 0.5]]
"""


def make_fake_mouse():
    caps = {e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT], e.EV_REL: [e.REL_X, e.REL_Y]}
    return evdev.UInput(caps, name=FAKE_NAME, vendor=0x1, product=0x2)


def move(ui, dx, dy):
    if dx:
        ui.write(e.EV_REL, e.REL_X, dx)
    if dy:
        ui.write(e.EV_REL, e.REL_Y, dy)
    ui.syn()
    time.sleep(0.01)


def count_pixels(region, rgb, tol=70):
    """Pixels close to `rgb` in a screenshot of region (x, y, w, h), in
    global logical coordinates."""
    x, y, w, h = region
    ppm = subprocess.run(["grim", "-t", "ppm", "-g", f"{x},{y} {w}x{h}", "-"], capture_output=True).stdout
    # P6\n<w> <h>\n255\n<data>
    parts = ppm.split(b"\n", 3)
    data = parts[3]
    n = 0
    for i in range(0, len(data) - 2, 3):
        r, g, b = data[i], data[i + 1], data[i + 2]
        if abs(r - rgb[0]) < tol and abs(g - rgb[1]) < tol and abs(b - rgb[2]) < tol:
            n += 1
    return n


def trail_layers():
    out = []
    for mon, v in json.loads(hypr("layers", "-j") or "{}").items():
        for layers in v["levels"].values():
            out += [mon for l in layers if l["namespace"] == "restroke-trail"]
    return out


def cursor_monitor():
    cx, cy = cursor_xy()
    for m in json.loads(hypr("monitors", "-j")):
        w, h = m["width"] / m["scale"], m["height"] / m["scale"]
        if m["x"] <= cx < m["x"] + w and m["y"] <= cy < m["y"] + h:
            return m["name"]


def main():
    s = Session("restroke-trail-", CONFIG)
    check = s.check
    listener = Listener(s.tmp)
    ui = make_fake_mouse()
    try:
        listener.wait_ready()
        listener.center_cursor()
        s.start_daemon()
        if not check("daemon grabs the fake mouse", wait_for(lambda: s.grabbed(FAKE_NAME)), s.daemon_log.read_text()):
            return
        cx, cy = cursor_xy()
        monitor = cursor_monitor()
        region = (cx - 30, cy - 30, 330, 60)  # around a rightward stroke from the cursor
        check("no trail before drawing", not trail_layers() and count_pixels(region, DRAW) == 0)

        # Draw right, stop halfway and look.
        ui.write(e.EV_KEY, e.BTN_RIGHT, 1); ui.syn()
        for _ in range(25):
            move(ui, 15, 0)
        time.sleep(0.15)
        layers = trail_layers()
        drawn = count_pixels(region, DRAW)
        check("trail overlay exists while drawing", layers != [], str(layers))
        check("trail is on the cursor's monitor", layers == [monitor], f"{layers} vs {monitor}")
        check("trail is visible at the cursor", drawn > 200, f"{drawn} magenta pixels")
        check("cursor stays put while drawing", cursor_xy() == (cx, cy), f"{(cx, cy)} -> {cursor_xy()}")
        for _ in range(10):
            move(ui, 15, 0)
        time.sleep(0.05)
        more = count_pixels(region, DRAW)
        check("trail grows as you draw", more > drawn, f"{drawn} -> {more}")

        ui.write(e.EV_KEY, e.BTN_RIGHT, 0); ui.syn()
        time.sleep(0.15)
        green = count_pixels(region, MATCH)
        check("matched gesture turns the trail green", green > 200, f"{green} green pixels")
        # The name label sits below-right of the trail's end (35 x 15 counts
        # at 0.6 px per count to the right of the cursor).
        end_x = cx + round(35 * 15 * 0.6)
        label_region = (end_x, cy + 4, 260, 70)
        label_green = count_pixels(label_region, MATCH)
        label_white = count_pixels(label_region, (255, 255, 255), tol=40)
        check("the gesture's name is shown next to the trail", label_green > 300 and label_white > 30,
              f"{label_green} green, {label_white} white pixels")

        # Clicks go through the overlay while it fades.
        listener.lines_since_mark()
        ui.write(e.EV_KEY, e.BTN_LEFT, 1); ui.syn(); time.sleep(0.03)
        ui.write(e.EV_KEY, e.BTN_LEFT, 0); ui.syn()
        settle(0.3)
        check("clicks pass through the overlay", "PRESS button=1" in listener.text_since_mark())

        check("trail disappears after fading", wait_for(lambda: not trail_layers(), timeout=3))
        check("nothing left on screen", count_pixels(region, MATCH) + count_pixels(region, DRAW) == 0)

        # A circle doesn't match "Swipe right": red.
        listener.center_cursor()
        cx, cy = cursor_xy()
        ui.write(e.EV_KEY, e.BTN_RIGHT, 1); ui.syn()
        pts = [(100 * math.cos(2 * math.pi * i / 40), 100 * math.sin(2 * math.pi * i / 40)) for i in range(41)]
        for a, b in zip(pts, pts[1:]):
            move(ui, round(b[0] - a[0]), round(b[1] - a[1]))
        ui.write(e.EV_KEY, e.BTN_RIGHT, 0); ui.syn()
        time.sleep(0.15)
        red = count_pixels((cx - 120, cy - 120, 240, 240), NOMATCH)
        check("unmatched gesture turns the trail red", red > 100, f"{red} red pixels")
        wait_for(lambda: not trail_layers(), timeout=3)

        # Disabled via config + reload: no overlay at all.
        s.cfg.write_text(s.cfg.read_text().replace("[trail]\n", "[trail]\nenabled = false\n"))
        s.restroke("reload")
        listener.center_cursor()
        ui.write(e.EV_KEY, e.BTN_RIGHT, 1); ui.syn()
        for _ in range(25):
            move(ui, 15, 0)
        time.sleep(0.15)
        check("trail can be disabled", not trail_layers())
        ui.write(e.EV_KEY, e.BTN_RIGHT, 0); ui.syn()
        settle()
        check("daemon log has no trail errors", "trail" not in s.daemon_log.read_text().replace("restroke-trail", ""),
              s.daemon_log.read_text())
    finally:
        ui.close()
        listener.close()
        s.finish()


if __name__ == "__main__":
    main()
