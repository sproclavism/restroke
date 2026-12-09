"""Shared helpers for the end-to-end tests in this directory.

Each test runs its own restroke daemon (with its own control socket, so a
real daemon can keep running) against fake uinput devices, and checks what a
small GTK window receives.
"""
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = ROOT / "target" / "debug" / "restroke"
HERE = Path(__file__).resolve().parent


def hypr(*args):
    return subprocess.run(["hyprctl", *args], capture_output=True, text=True).stdout


def cursor():
    return hypr("cursorpos").strip()


def cursor_xy():
    x, y = cursor().split(",")
    return int(x), int(y)


def wait_for(pred, timeout=5.0, step=0.05):
    end = time.time() + timeout
    while time.time() < end:
        if pred():
            return True
        time.sleep(step)
    return False


def settle(seconds=0.4):
    time.sleep(seconds)


class Listener:
    """The GTK window that logs the pointer events it receives."""

    def __init__(self, tmp, cls="restroke-live-test", title="restroke-live-test"):
        self.cls = cls
        self.log = tmp / f"listener-{cls}.log"
        env = dict(os.environ, GDK_BACKEND="wayland", LISTENER_CLASS=cls, LISTENER_TITLE=title)
        self.proc = subprocess.Popen(
            ["/usr/bin/python3", str(HERE / "listener.py")],  # needs system GTK bindings
            stdout=open(self.log, "w"), stderr=subprocess.STDOUT, env=env,
        )
        self.mark = 0

    def window(self):
        for w in json.loads(hypr("clients", "-j") or "[]"):
            if w["class"] == self.cls:
                return w
        return None

    def wait_ready(self):
        if not wait_for(lambda: self.window() is not None):
            sys.exit("listener window did not appear")
        time.sleep(0.5)  # let it settle into the layout

    def center_cursor(self):
        w = self.window()
        cx, cy = w["at"][0] + w["size"][0] // 2, w["at"][1] + w["size"][1] // 2
        hypr("dispatch", f"hl.dsp.cursor.move({{x={cx},y={cy}}})")
        time.sleep(0.1)

    def lines_since_mark(self):
        lines = self.log.read_text().splitlines()
        new = lines[self.mark:]
        self.mark = len(lines)
        return new

    def text_since_mark(self):
        return " ".join(self.lines_since_mark())

    def close(self):
        self.proc.terminate()


class Session:
    """Temp dir, config, control socket, daemon and results of one test run."""

    def __init__(self, prefix, config):
        if not BIN.exists():
            sys.exit("build first: cargo build")
        self.tmp = Path(tempfile.mkdtemp(prefix=prefix))
        self.socket = self.tmp / "restroke.sock"
        os.environ["RESTROKE_SOCKET"] = str(self.socket)
        self.cfg = self.tmp / "config.toml"
        self.cfg.write_text(config.replace("{tmp}", str(self.tmp)))
        self.daemon_log = self.tmp / "daemon.log"
        self.daemon = None
        self.results = []

    def check(self, name, ok, detail=""):
        self.results.append((name, ok))
        extra = f"  -- {detail}" if detail and not ok else ""
        print(f"{'PASS' if ok else 'FAIL'}  {name}{extra}", flush=True)
        return ok

    def restroke(self, *args, **kw):
        return subprocess.run([str(BIN), *args], capture_output=True, text=True, **kw)

    def start_daemon(self):
        self.daemon = subprocess.Popen(
            [str(BIN), "run", "-c", str(self.cfg), "--exit-after", "120", "-v"],
            stdout=subprocess.DEVNULL, stderr=open(self.daemon_log, "w"),
        )

    def grabbed(self, name):
        return name in self.restroke("status").stdout

    def stop_daemon(self):
        if self.daemon and self.daemon.poll() is None:
            self.daemon.send_signal(signal.SIGINT)
            self.daemon.wait(timeout=5)
        code = self.daemon.returncode if self.daemon else None
        self.daemon = None
        return code

    def finish(self):
        self.stop_daemon()
        print(f"\nlogs and config: {self.tmp}")
        failed = [n for n, ok in self.results if not ok]
        print(f"{len(self.results) - len(failed)}/{len(self.results)} passed")
        sys.exit(1 if failed else 0)
