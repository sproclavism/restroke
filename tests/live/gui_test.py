#!/usr/bin/env python3
"""End-to-end test of restroke-gui, driven through AT-SPI (no real pointer
use) with a test daemon and a fake mouse for recording.

    cargo build --features gui
    uv run --python /usr/bin/python3 --with evdev python tests/live/gui_test.py
"""
import json
import os
import subprocess
import time
import tomllib

import evdev
from evdev import ecodes as e

import atspi
from common import ROOT, Session, hypr, wait_for

GUI = ROOT / "target" / "debug" / "restroke-gui"
FAKE_NAME = "fake-test-mouse"

CONFIG = f"""# test config
[devices]
include = ["{FAKE_NAME}"]
allow_virtual = ["{FAKE_NAME}"]

[trail]
enabled = false

[[group]]
name = "Browsers"

[[app]]
name = "Zen"
group = "Browsers"
match = {{ class = "zen" }}

[[gesture]]
name = "Swipe right"
command = "touch {{tmp}}/right"
strokes = [[0, 0.5, 1, 0.5]]
override = {{ Zen = {{ key = "ctrl+tab" }} }}

[[gesture]]
name = "Almost right"
command = "true"
strokes = [[0, 0.55, 1, 0.5]]

[[gesture]]
name = "Reload"
in = "Browsers"
key = "f5"
strokes = [[0.5, 0, 0.5, 1]]
"""


def draw_right(ui):
    ui.write(e.EV_KEY, e.BTN_RIGHT, 1); ui.syn(); time.sleep(0.01)
    for _ in range(25):
        ui.write(e.EV_REL, e.REL_X, 15); ui.syn(); time.sleep(0.006)
    ui.write(e.EV_KEY, e.BTN_RIGHT, 0); ui.syn()


def main():
    s = Session("restroke-gui-", CONFIG)
    check = s.check
    ui = evdev.UInput({e.EV_KEY: [e.BTN_LEFT, e.BTN_RIGHT], e.EV_REL: [e.REL_X, e.REL_Y]},
                      name=FAKE_NAME, vendor=1, product=2)
    gui = None

    def cfg():
        return tomllib.loads(s.cfg.read_text())

    def gestures():
        return {g["name"]: g for g in cfg().get("gesture", [])}

    def screenshot(name):
        for c in json.loads(hypr("clients", "-j")):
            if c["class"] == "restroke-gui" and c["pid"] == gui.pid:
                x, y = c["at"]; w, h = c["size"]
                subprocess.run(["grim", "-g", f"{x},{y} {w}x{h}", str(s.tmp / f"{name}.png")])

    try:
        s.start_daemon()
        check("daemon grabs the fake mouse", wait_for(lambda: s.grabbed(FAKE_NAME)))
        gui = subprocess.Popen([str(GUI), "--config", str(s.cfg)], env=dict(os.environ),
                               stdout=open(s.tmp / "gui.log", "w"), stderr=subprocess.STDOUT)
        app = atspi.app(pid=gui.pid)
        time.sleep(1.0)

        def the_lists():
            ls = atspi.lists(app)
            ls.sort(key=lambda n: Atspi.Component.get_extents(n, Atspi.CoordType.WINDOW).x)
            return ls[0], ls[1]

        from atspi import Atspi
        tree, glist = the_lists()
        labels = atspi.texts(app)
        check("tree shows global, group and app", all(t in labels for t in ("Global", "Browsers", "Zen")), str(labels[:20]))
        check("daemon status shown", any("restroke is running" in t for t in labels), str(labels[:5]))

        # Select the app: its panel and the gestures that apply there.
        atspi.select_row(tree, "Zen")
        tree, glist = the_lists()
        texts = [atspi.text_of(n) for n in atspi.entries(app)]
        check("app panel shows its name and window rule", "Zen" in texts and "zen" in texts, str(texts))
        labels = atspi.texts(app)
        check("inherited gestures listed with their source", "from global" in labels and "from Browsers" in labels, str(labels))
        check("the override is visible", any("ctrl+tab" in t and "changed here" in t for t in labels), str(labels))
        screenshot("app-selected")

        # Turn "Swipe right" off in Zen.
        atspi.select_row(glist, "Swipe right")
        check("editor offers inherited/own/off", atspi.find(app, "toggle button", name_is="off") is not None)
        screenshot("gesture-selected")
        atspi.click(atspi.find(app, "toggle button", name_is="off"))
        check("override set to off, without an Apply", gestures()["Swipe right"].get("override", {}).get("Zen") == "off",
              str(gestures()["Swipe right"]))
        check("comments survive", s.cfg.read_text().startswith("# test config"))
        check("the daemon's reload is reported",
              wait_for(lambda: any("restroke reloaded" in t for t in atspi.texts(app)), 5), str(atspi.texts(app)[-5:]))

        # Undo restores the file.
        atspi.click(atspi.find(app, "button", name_is="Undo"))
        check("undo restores the previous config", s.cfg.read_text() == CONFIG.replace("{tmp}", str(s.tmp)))

        # New global gesture, named, with a recorded shape.
        tree, glist = the_lists()
        atspi.select_row(tree, "Global")
        atspi.click(atspi.find(app, "button", name_is="+ Gesture"))
        check("new gesture created", "New gesture" in gestures())
        check("listed as having no action yet", "no action yet" in atspi.texts(app))
        name_entry = next(n for n in atspi.entries(app) if atspi.text_of(n) == "New gesture")
        atspi.set_text(name_entry, "Test gesture")
        check("renamed as you type", wait_for(lambda: "Test gesture" in gestures(), 3), str(list(gestures())))
        # Giving it an action (a command is offered) enables it.
        check("a command is offered", any(atspi.name(n) == "Command" for n in atspi.find_all(app, "combo box")))
        value_entry = next(n for n in atspi.entries(app) if atspi.text_of(n) == "")
        atspi.set_text(value_entry, "true")
        check("the action is saved and enables the gesture",
              wait_for(lambda: gestures()["Test gesture"].get("command") == "true"
                       and gestures()["Test gesture"].get("enabled", True), 3),
              str(gestures().get("Test gesture")))
        atspi.click(atspi.find(app, "button", name_is="+ Record shape"))
        time.sleep(0.5)
        draw_right(ui)
        check("recorded shape is saved", wait_for(lambda: len(gestures()["Test gesture"].get("strokes", [])) == 1, 5),
              str(gestures().get("Test gesture")))
        screenshot("recorded")

        # Rename the group: references follow.
        tree, glist = the_lists()
        atspi.select_row(tree, "Browsers")
        group_entry = next(n for n in atspi.entries(app) if atspi.text_of(n) == "Browsers")
        atspi.set_text(group_entry, "Web")
        check("group renamed as you type", wait_for(lambda: cfg()["group"][0]["name"] == "Web", 3))
        time.sleep(0.5)
        c = cfg()
        check("group renamed with its references",
              c["group"][0]["name"] == "Web" and c["app"][0]["group"] == "Web" and gestures()["Reload"]["in"] == "Web",
              json.dumps(c.get("group")) + json.dumps(c.get("app")))

        # Delete the app through the confirmation dialog.
        tree, glist = the_lists()
        atspi.select_row(tree, "Zen")
        atspi.click(atspi.find(app, "button", name_is="Delete…"))
        atspi.click(atspi.find(app, "button", name_is="Delete", timeout=5))
        c = cfg()
        check("app deleted, its override removed",
              not c.get("app") and "override" not in gestures()["Swipe right"], json.dumps(gestures()["Swipe right"]))

        # Test tab: strokes are reported and actions held back while it's open.
        tabs = atspi.find(app, "page tab list")
        Atspi.Selection.select_child(tabs, 1)
        time.sleep(0.8)
        draw_right(ui)
        check("test tab reports the stroke", wait_for(lambda: "not run (test mode)" in atspi.texts(app), 5),
              str(atspi.texts(app)[:40]))
        labels = atspi.texts(app)
        check("test tab shows the match", "✔" in labels and "Swipe right" in labels, str(labels[:40]))
        check("no action while testing", not (s.tmp / "right").exists())
        atspi.click(atspi.find(app, "button", name_is="Find similar gestures"))
        labels = atspi.texts(app)
        check("similar gestures are found", any("Almost right" in t for t in labels) and "vs" in labels, str(labels[-20:]))
        screenshot("test-tab")
        Atspi.Selection.select_child(tabs, 0)
        time.sleep(0.8)
        draw_right(ui)
        check("actions run again after leaving the tab", wait_for(lambda: (s.tmp / "right").exists(), 5))

        # Settings tab: change the minimum score.
        Atspi.Selection.select_child(tabs, 2)
        time.sleep(0.8)
        spins = atspi.find_all(app, "spin button")
        score = next(n for n in spins if abs(Atspi.Value.get_current_value(n) - 0.7) < 1e-6)
        Atspi.Value.set_current_value(score, 0.8)
        check("settings are saved, without an Apply",
              wait_for(lambda: abs(cfg().get("settings", {}).get("min_score", 0) - 0.8) < 1e-9, 3),
              str(cfg().get("settings")))
        check("only the changed setting is written", "start_distance" not in cfg().get("settings", {}), str(cfg().get("settings")))
        screenshot("settings-tab")
        Atspi.Selection.select_child(tabs, 0)
        time.sleep(0.5)

        # Edits from outside the GUI are picked up.
        with open(s.cfg, "a") as f:
            f.write('\n[[group]]\nname = "Readers"\n')
        check("external edits appear", wait_for(lambda: "Readers" in atspi.texts(app), 6))

        # The daemon uses the result.
        check("daemon reloaded the GUI's changes", "reloaded" in s.daemon_log.read_text())
    except Exception:
        import traceback
        check("no unexpected errors", False, traceback.format_exc())
    finally:
        if gui:
            gui.terminate()
            gui.wait(timeout=5)
        ui.close()
        s.finish()


if __name__ == "__main__":
    main()
