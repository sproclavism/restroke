#!/usr/bin/env python3
"""Makes the README's screenshots and trail clip (docs/images/), using a demo
config, a test daemon, a fake mouse and restroke-gui. Needs Hyprland, grim,
wf-recorder and ffmpeg; don't touch the mouse while it runs.

    cargo build --features gui
    uv run --python /usr/bin/python3 --with evdev python tests/live/screenshots.py [NAME...]

With NAMEs (gui-gestures, gui-group, gui-test, gui-settings, trail) only those
are made.
"""
import json
import math
import os
import subprocess
import sys
import time

import evdev
from evdev import ecodes as e

import atspi
from atspi import Atspi
from common import ROOT, Listener, Session, hypr, wait_for

OUT = ROOT / "docs" / "images"
GUI = ROOT / "target" / "debug" / "restroke-gui"
FAKE = "fake-test-mouse"
CLASS = "io.github.restroke.Settings"


def flat(points):
    return "[" + ", ".join(f"{x:.3f}, {y:.3f}" for x, y in points) + "]"


def line(*corners, n=12):
    pts = []
    for (x0, y0), (x1, y1) in zip(corners, corners[1:]):
        pts += [(x0 + (x1 - x0) * i / n, y0 + (y1 - y0) * i / n) for i in range(n)]
    return pts + [corners[-1]]


def circle(n=40):
    return [(0.5 + 0.5 * math.cos(-math.pi / 2 + 2 * math.pi * i / n), 0.5 + 0.5 * math.sin(-math.pi / 2 + 2 * math.pi * i / n)) for i in range(n + 1)]


def s_curve():
    """An "S": the top half-circle counter-clockwise, the bottom clockwise."""
    top = [(0.5 + 0.5 * math.cos(math.radians(a)), 0.25 - 0.25 * math.sin(math.radians(a))) for a in range(0, 271, 10)]
    bottom = [(0.5 + 0.5 * math.cos(math.radians(a)), 0.75 - 0.25 * math.sin(math.radians(a))) for a in range(90, -181, -10)]
    return top + bottom


SHAPES = {
    "Back": line((1, 0.5), (0, 0.5)),
    "Forward": line((0, 0.5), (1, 0.5)),
    "New tab": line((0, 1), (0.5, 0), (1, 1)),
    "Close tab": line((0, 0), (0, 1), (1, 1)),
    "Reload": circle(),
    "Terminal": line((0, 0), (1, 0), (0.5, 0), (0.5, 1)),
    "Screenshot": s_curve(),
    "Next video": line((0, 0), (1, 0.5), (0, 1)),
}

CONFIG = f"""# restroke demo config
[devices]
include = ["{FAKE}"]
allow_virtual = ["{FAKE}"]

[trail]
fade_ms = 900

[[group]]
name = "Browsers"

[[group]]
name = "Video sites"
parent = "Browsers"

[[app]]
name = "Zen"
group = "Browsers"
match = {{ class = "zen" }}

[[app]]
name = "Firefox"
group = "Browsers"
match = {{ class = "firefox" }}

[[app]]
name = "YouTube"
group = "Video sites"
match = {{ class = "zen|firefox", title = "YouTube" }}

[[app]]
name = "Okular"
match = {{ class = "org.kde.okular" }}
gesture_button = "middle"

[[app]]
name = "Blender"
match = {{ class = "blender" }}
gestures = false

[[gesture]]
name = "Back"
key = "alt+left"
strokes = [{flat(SHAPES["Back"])}]
override = {{ Okular = {{ key = "pageup" }} }}

[[gesture]]
name = "Forward"
key = "alt+right"
strokes = [{flat(SHAPES["Forward"])}]
override = {{ Okular = {{ key = "pagedown" }} }}

[[gesture]]
name = "Terminal"
command = "ghostty"
strokes = [{flat(SHAPES["Terminal"])}]

[[gesture]]
name = "Screenshot"
command = "grim -g \\"$(slurp)\\""
strokes = [{flat(SHAPES["Screenshot"])}]

[[gesture]]
name = "New tab"
in = "Browsers"
key = "ctrl+t"
strokes = [{flat(SHAPES["New tab"])}]

[[gesture]]
name = "Close tab"
in = "Browsers"
key = "ctrl+w"
strokes = [{flat(SHAPES["Close tab"])}]

[[gesture]]
name = "Reload"
in = "Browsers"
key = "f5"
strokes = [{flat(SHAPES["Reload"])}]
override = {{ "Video sites" = "off" }}

[[gesture]]
name = "Next video"
in = "Video sites"
key = "shift+n"
strokes = [{flat(SHAPES["Next video"])}]
"""


def move(ui, dx, dy):
    if dx:
        ui.write(e.EV_REL, e.REL_X, dx)
    if dy:
        ui.write(e.EV_REL, e.REL_Y, dy)
    ui.syn()


def draw(ui, shape, size=260, step=0.014):
    pts = [(x * size, y * size) for x, y in shape]
    ui.write(e.EV_KEY, e.BTN_RIGHT, 1); ui.syn(); time.sleep(0.02)
    acc = [0.0, 0.0]
    for a, b in zip(pts, pts[1:]):
        # Interpolate so the movement is smooth.
        steps = max(1, int(math.hypot(b[0] - a[0], b[1] - a[1]) / 6))
        for i in range(steps):
            tx, ty = (b[0] - a[0]) / steps, (b[1] - a[1]) / steps
            acc[0] += tx; acc[1] += ty
            dx, dy = round(acc[0]), round(acc[1])
            acc[0] -= dx; acc[1] -= dy
            move(ui, dx, dy)
            time.sleep(step)
    ui.write(e.EV_KEY, e.BTN_RIGHT, 0); ui.syn()


def gui_window(pid):
    for c in json.loads(hypr("clients", "-j")):
        if c["class"] == CLASS and c["pid"] == pid:
            return c


def gui_app(pid, timeout=10.0):
    """Our restroke-gui on the accessibility bus (another one may be open)."""
    end = time.time() + timeout
    while time.time() < end:
        d = Atspi.get_desktop(0)
        for i in range(d.get_child_count()):
            a = d.get_child_at_index(i)
            if a is not None and a.get_name() == "restroke-gui" and a.get_process_id() == pid:
                return a
        time.sleep(0.2)
    raise RuntimeError("restroke-gui did not appear on the accessibility bus")


def shot(pid, name, region=None):
    c = gui_window(pid)
    if region is None:
        (x, y), (w, h) = c["at"], c["size"]
        region = (x, y, w, h)
    x, y, w, h = region
    subprocess.run(["grim", "-g", f"{x},{y} {w}x{h}", str(OUT / f"{name}.png")], check=True)
    print("wrote", OUT / f"{name}.png")


def main():
    want = set(sys.argv[1:]) or {"gui-gestures", "gui-group", "gui-test", "gui-settings", "trail"}
    OUT.mkdir(parents=True, exist_ok=True)
    s = Session("restroke-shots-", CONFIG)
    ui = evdev.UInput({e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT], e.EV_REL: [e.REL_X, e.REL_Y]}, name=FAKE, vendor=1, product=2)
    gui = None
    try:
        s.start_daemon()
        assert wait_for(lambda: s.grabbed(FAKE)), s.daemon_log.read_text()
        gui = subprocess.Popen([str(GUI), "--config", str(s.cfg)], env=dict(os.environ))
        app = gui_app(gui.pid)
        assert wait_for(lambda: gui_window(gui.pid) is not None)
        sel = f"pid:{gui.pid}"
        hypr("dispatch", f'hl.dsp.window.float({{action = "enable", window = "{sel}"}})')
        hypr("dispatch", f'hl.dsp.window.resize({{x = 1280, y = 820, window = "{sel}"}})')
        hypr("dispatch", f'hl.dsp.window.center({{window = "{sel}"}})')
        time.sleep(1.0)

        def lists():
            ls = atspi.lists(app)
            ls.sort(key=lambda n: Atspi.Component.get_extents(n, Atspi.CoordType.WINDOW).x)
            return ls

        tree = lists()[0]
        if "gui-gestures" in want:
            atspi.select_row(tree, "Okular")
            atspi.select_row(lists()[1], "Back")
            time.sleep(0.5)
            shot(gui.pid, "gui-gestures")

        if "gui-group" in want:
            atspi.select_row(lists()[0], "Browsers")
            atspi.select_row(lists()[1], "Reload")
            time.sleep(0.5)
            shot(gui.pid, "gui-group")

        tabs = atspi.find(app, "page tab list")
        if "gui-settings" in want:
            Atspi.Selection.select_child(tabs, 2)
            time.sleep(0.8)
            shot(gui.pid, "gui-settings")

        # Test tab: draw a gesture over the window.
        if "gui-test" in want:
            Atspi.Selection.select_child(tabs, 1)
            time.sleep(0.8)
            c = gui_window(gui.pid)
            hypr("dispatch", f"hl.dsp.cursor.move({{x={c['at'][0] + 900},y={c['at'][1] + 420}}})")
            time.sleep(0.3)
            draw(ui, SHAPES["Terminal"], size=220)
            time.sleep(1.5)
            draw(ui, SHAPES["Reload"], size=220)
            time.sleep(1.5)
            shot(gui.pid, "gui-test")

        if "trail" not in want:
            return

        # Trail clip: drawn over a blank window.
        os.environ["LISTENER_TEXT"] = ""
        canvas = Listener(s.tmp, cls="restroke-canvas", title="canvas")
        canvas.wait_ready()
        csel = "class:^(restroke-canvas)$"
        hypr("dispatch", f'hl.dsp.window.float({{action = "enable", window = "{csel}"}})')
        hypr("dispatch", f'hl.dsp.window.resize({{x = 600, y = 380, window = "{csel}"}})')
        hypr("dispatch", f'hl.dsp.window.center({{window = "{csel}"}})')
        time.sleep(0.8)
        w = canvas.window()
        (wx, wy), (ww, wh) = w["at"], w["size"]
        cx, cy = wx + 300, wy + 90
        hypr("dispatch", f"hl.dsp.cursor.move({{x={cx},y={cy}}})")
        time.sleep(0.3)
        region = (wx, wy, ww, wh)
        mp4 = s.tmp / "trail.mp4"
        rec = subprocess.Popen(["wf-recorder", "-y", "-g", f"{region[0]},{region[1]} {region[2]}x{region[3]}",
                                "-f", str(mp4)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(1.0)
        draw(ui, SHAPES["Terminal"], size=330, step=0.012)
        time.sleep(1.4)
        hypr("dispatch", f"hl.dsp.cursor.move({{x={cx + 130},y={cy + 20}}})")
        time.sleep(0.2)
        draw(ui, SHAPES["Screenshot"], size=330, step=0.012)
        time.sleep(1.6)
        rec.send_signal(2)
        rec.wait(timeout=10)
        gif = OUT / "trail.gif"
        subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", str(mp4), "-vf",
                        "fps=24,scale=560:-1:flags=lanczos,split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=4",
                        str(gif)], check=True)
        print("wrote", gif, f"({gif.stat().st_size // 1024} KiB)")
        canvas.close()
    finally:
        if gui:
            gui.terminate()
            gui.wait(timeout=5)
        ui.close()
        s.stop_daemon()


if __name__ == "__main__":
    main()
