#!/usr/bin/env python3
"""End-to-end test of `restroke test` with a fake mouse.

    cargo build && uv run --with evdev python tests/live/testmode_test.py
"""
import subprocess
import threading
import time

import evdev
from evdev import ecodes as e

from common import BIN, Session, settle, wait_for

FAKE_NAME = "fake-test-mouse"

CONFIG = f"""
[devices]
include = ["{FAKE_NAME}"]
allow_virtual = ["{FAKE_NAME}"]

[trail]
enabled = false

[[gesture]]
name = "Swipe right"
command = "touch {{tmp}}/right"
strokes = [[0, 0.5, 1, 0.5]]

[[gesture]]
name = "Swipe down"
command = "touch {{tmp}}/down"
strokes = [[0.5, 0, 0.5, 1]]
"""


def draw(ui, dx, dy, steps=25):
    ui.write(e.EV_KEY, e.BTN_RIGHT, 1); ui.syn(); time.sleep(0.01)
    for _ in range(steps):
        if dx:
            ui.write(e.EV_REL, e.REL_X, dx)
        if dy:
            ui.write(e.EV_REL, e.REL_Y, dy)
        ui.syn(); time.sleep(0.006)
    ui.write(e.EV_KEY, e.BTN_RIGHT, 0); ui.syn()


class Watcher:
    """Runs `restroke test` and collects its output."""

    def __init__(self, *args):
        self.proc = subprocess.Popen([str(BIN), "test", *args], stdout=subprocess.PIPE, text=True)
        self.out = []
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.proc.stdout:
            self.out.append(line)

    def text(self):
        return "".join(self.out)

    def stop(self):
        self.proc.terminate()
        self.proc.wait(timeout=5)


def main():
    s = Session("restroke-testmode-", CONFIG)
    tmp, check = s.tmp, s.check
    ui = evdev.UInput({e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT], e.EV_REL: [e.REL_X, e.REL_Y]},
                      name=FAKE_NAME, vendor=1, product=2)
    w = None
    try:
        s.start_daemon()
        if not check("daemon grabs the fake mouse", wait_for(lambda: s.grabbed(FAKE_NAME))):
            return
        w = Watcher()
        check("test mode starts", wait_for(lambda: "watching strokes" in w.text()), w.text())

        draw(ui, 15, 0); settle()
        out = w.text()
        check("stroke is reported with its match", "✔ 1.00  Swipe right  [global]" in out, out)
        check("other candidates are listed", "Swipe down" in out, out)
        check("action not run in test mode", not (tmp / "right").exists() and "(not run: test mode)" in out, out)

        ui.write(e.EV_KEY, e.BTN_RIGHT, 1); ui.syn()
        for _ in range(3):
            ui.write(e.EV_REL, e.REL_X, 2); ui.syn(); time.sleep(0.01)
        ui.write(e.EV_KEY, e.BTN_RIGHT, 0); ui.syn(); settle()
        check("plain clicks are not reported", w.text().count("→") == 1, w.text())

        w.stop()
        time.sleep(0.3)
        draw(ui, 15, 0); settle()
        check("actions run again once test mode ends", (tmp / "right").exists())

        w = Watcher("--run-actions")
        wait_for(lambda: "watching strokes" in w.text())
        draw(ui, 0, 15); settle()
        check("--run-actions runs the action", (tmp / "down").exists())
        check("--run-actions still reports", "✔ 1.00  Swipe down" in w.text(), w.text())
    finally:
        if w:
            w.stop()
        ui.close()
        s.finish()


if __name__ == "__main__":
    main()
