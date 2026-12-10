#!/usr/bin/env python3
"""Tiny native-Wayland GTK3 window that logs pointer events it receives."""
import os
import sys
import gi

gi.require_version("Gtk", "3.0")
from gi.repository import Gtk, Gdk, GLib  # noqa: E402

GLib.set_prgname(os.environ.get("LISTENER_CLASS", "restroke-live-test"))


def log(*a):
    print(*a, flush=True)


class W(Gtk.Window):
    def __init__(self):
        super().__init__(title=os.environ.get("LISTENER_TITLE", "restroke-live-test"))
        self.set_default_size(500, 400)
        area = Gtk.EventBox()
        text = os.environ.get("LISTENER_TEXT", "restroke live test - please don't touch the mouse")
        area.add(Gtk.Label(label=text))
        area.add_events(
            Gdk.EventMask.BUTTON_PRESS_MASK
            | Gdk.EventMask.BUTTON_RELEASE_MASK
            | Gdk.EventMask.SCROLL_MASK
            | Gdk.EventMask.SMOOTH_SCROLL_MASK
            | Gdk.EventMask.ENTER_NOTIFY_MASK
        )
        area.connect("button-press-event", lambda w, e: log(f"PRESS button={e.button} dev={e.get_source_device().get_name()}"))
        area.connect("button-release-event", lambda w, e: log(f"RELEASE button={e.button}"))
        area.connect("enter-notify-event", lambda w, e: log("ENTER"))
        area.connect("scroll-event", self.on_scroll)
        self.add(area)
        self.connect("destroy", Gtk.main_quit)
        self.show_all()
        log("READY")

    def on_scroll(self, w, e):
        ok, dx, dy = e.get_scroll_deltas()
        log(f"SCROLL dir={e.direction.value_nick} dx={dx:.2f} dy={dy:.2f}")


if __name__ == "__main__":
    W()
    Gtk.main()
