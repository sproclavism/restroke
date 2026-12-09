#!/usr/bin/env python3
"""End-to-end test of the restroke daemon with a fake (uinput) mouse.

Your real mice are left alone: the test config only takes over the fake
device. Needs the udev rule from contrib/ (or equivalent access to
/dev/uinput and the fake mouse's event node) and a running Hyprland session.

    cargo build && uv run --with evdev python tests/live/live_test.py
"""
import json
import math
import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import evdev
from evdev import ecodes as e

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target" / "debug" / "restroke"
HERE = Path(__file__).resolve().parent
FAKE_NAME = "fake-test-mouse"

tmp = Path(tempfile.mkdtemp(prefix="restroke-live-"))
# Own control socket, so the test can run next to a real restroke daemon.
SOCKET = tmp / "restroke.sock"
os.environ["RESTROKE_SOCKET"] = str(SOCKET)
cfg = tmp / "config.toml"
cfg.write_text(f"""
[settings]
gesture_button = "right"
start_distance = 24
hold_timeout_ms = 250

[devices]
include = ["{FAKE_NAME}"]
allow_virtual = ["{FAKE_NAME}"]

[[gesture]]
name = "Swipe right"
command = "touch {tmp}/swipe-right"
strokes = [[0, 0.5, 1, 0.5]]

[[gesture]]
name = "Swipe down"
command = "touch {tmp}/swipe-down"
strokes = [[0.5, 0, 0.5, 1]]
""")

results = []


def check(name, ok, detail=""):
    results.append((name, ok))
    print(f"{'PASS' if ok else 'FAIL'}  {name}{'  -- ' + detail if detail and not ok else ''}", flush=True)


def hypr(*args):
    return subprocess.run(["hyprctl", *args], capture_output=True, text=True).stdout


def cursor():
    return hypr("cursorpos").strip()


def restroke(*args, **kw):
    return subprocess.run([str(BIN), *args], capture_output=True, text=True, **kw)


def make_fake_mouse():
    caps = {
        e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT, e.BTN_MIDDLE],
        e.EV_REL: [e.REL_X, e.REL_Y, e.REL_WHEEL, e.REL_WHEEL_HI_RES],
    }
    return evdev.UInput(caps, name=FAKE_NAME, vendor=0x1, product=0x2)


def wait_for(pred, timeout=5.0, step=0.05):
    end = time.time() + timeout
    while time.time() < end:
        if pred():
            return True
        time.sleep(step)
    return False


class Listener:
    def __init__(self):
        self.log = tmp / "listener.log"
        env = dict(os.environ, GDK_BACKEND="wayland")
        self.proc = subprocess.Popen(
            ["/usr/bin/python3", str(HERE / "listener.py")],  # needs system GTK bindings
            stdout=open(self.log, "w"), stderr=subprocess.STDOUT, env=env,
        )
        self.mark = 0

    def window(self):
        for w in json.loads(hypr("clients", "-j") or "[]"):
            if w["class"] == "restroke-live-test":
                return w
        return None

    def lines_since_mark(self):
        lines = self.log.read_text().splitlines()
        new = lines[self.mark:]
        self.mark = len(lines)
        return new

    def close(self):
        self.proc.terminate()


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


def settle():
    time.sleep(0.4)


def main():
    if not BIN.exists():
        sys.exit("build first: cargo build")
    listener = Listener()
    daemon = None
    ui = make_fake_mouse()
    try:
        if not wait_for(lambda: listener.window() is not None):
            sys.exit("listener window did not appear")
        time.sleep(0.5)
        w = listener.window()
        cx, cy = w["at"][0] + w["size"][0] // 2, w["at"][1] + w["size"][1] // 2
        hypr("dispatch", f"hl.dsp.cursor.move({{x={cx},y={cy}}})")

        daemon_log = tmp / "daemon.log"
        daemon = subprocess.Popen(
            [str(BIN), "run", "-c", str(cfg), "--exit-after", "90", "-v"],
            stdout=subprocess.DEVNULL, stderr=open(daemon_log, "w"),
        )
        grabbed = wait_for(lambda: FAKE_NAME in restroke("status").stdout)
        check("daemon grabs the fake mouse", grabbed, daemon_log.read_text())
        if not grabbed:
            return
        print(restroke("status").stdout.strip())
        listener.lines_since_mark()

        click(ui, e.BTN_LEFT); settle()
        got = listener.lines_since_mark()
        check("left click passes through", "PRESS button=1" in " ".join(got) and "RELEASE button=1" in " ".join(got), str(got))

        click(ui, e.BTN_RIGHT); settle()
        got = " ".join(listener.lines_since_mark())
        check("short right click is replayed", "PRESS button=3" in got and "RELEASE button=3" in got, got)

        ui.write(e.EV_REL, e.REL_WHEEL, -1); ui.write(e.EV_REL, e.REL_WHEEL_HI_RES, -120); ui.syn(); settle()
        got = " ".join(listener.lines_since_mark())
        check("scroll wheel passes through", "SCROLL" in got, got)

        before = cursor()
        draw(ui, [(15, 0)] * 25); settle()
        got = " ".join(listener.lines_since_mark())
        check("swipe right runs its action", (tmp / "swipe-right").exists())
        check("swipe right: no click reaches the window", "PRESS" not in got, got)
        check("swipe right: cursor does not move", cursor() == before, f"{before} -> {cursor()}")

        draw(ui, [(0, 15)] * 25); settle()
        check("swipe down runs its action", (tmp / "swipe-down").exists())

        ui.write(e.EV_KEY, e.BTN_RIGHT, 1); ui.syn(); time.sleep(0.45)
        ui.write(e.EV_KEY, e.BTN_RIGHT, 0); ui.syn(); settle()
        got = " ".join(listener.lines_since_mark())
        check("holding still becomes a normal press", "PRESS button=3" in got and "RELEASE button=3" in got, got)

        (tmp / "swipe-right").unlink()
        ui.write(e.EV_KEY, e.BTN_RIGHT, 1); ui.syn()
        for _ in range(25):
            ui.write(e.EV_REL, e.REL_X, 15); ui.syn(); time.sleep(0.006)
        click(ui, e.BTN_LEFT)
        ui.write(e.EV_KEY, e.BTN_RIGHT, 0); ui.syn(); settle()
        got = " ".join(listener.lines_since_mark())
        check("other button mid-gesture cancels it", not (tmp / "swipe-right").exists())
        check("cancelled gesture leaks no clicks", "PRESS" not in got, got)

        rec = subprocess.Popen(
            [str(BIN), "record", "Circle", "--command", f"touch {tmp}/circle", "-c", str(cfg)],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        time.sleep(0.6)
        draw(ui, circle_steps())
        out, _ = rec.communicate(timeout=10)
        check("record saves a new gesture", rec.returncode == 0 and "Circle" in cfg.read_text(), out)
        check("recording does not run actions", not any((tmp / f).exists() for f in ("circle", "swipe-right")))
        time.sleep(0.3)
        draw(ui, circle_steps(r=90, n=50)); settle()
        check("recorded gesture is recognised", (tmp / "circle").exists(), daemon_log.read_text()[-600:])

        ui.close(); time.sleep(0.5)
        check("unplug is noticed", f"released {FAKE_NAME}" in daemon_log.read_text())
        ui = make_fake_mouse()
        check("replug is grabbed again", wait_for(lambda: FAKE_NAME in restroke("status").stdout))
        listener.lines_since_mark()
        click(ui, e.BTN_LEFT); settle()
        check("clicks work after replug", "PRESS button=1" in " ".join(listener.lines_since_mark()))

        daemon.send_signal(signal.SIGINT)
        daemon.wait(timeout=5)
        check("daemon exits cleanly on SIGINT", daemon.returncode == 0)
        check("control socket removed", not SOCKET.exists())
        daemon = None
        listener.lines_since_mark()
        click(ui, e.BTN_LEFT); settle()
        check("mouse works directly after daemon exit", "PRESS button=1" in " ".join(listener.lines_since_mark()))
    finally:
        if daemon and daemon.poll() is None:
            daemon.send_signal(signal.SIGINT)
            daemon.wait(timeout=5)
        ui.close()
        listener.close()
        print(f"\nlogs and config: {tmp}")
        failed = [n for n, ok in results if not ok]
        print(f"{len(results) - len(failed)}/{len(results)} passed")
        sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
