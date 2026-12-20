"""Driving restroke-gui through the accessibility interface (AT-SPI).

Widgets are found by role and name and operated through AT-SPI actions,
selection and text interfaces, so the tests never move the real pointer.
Needs the system's GObject introspection (python-gobject + at-spi2-core).
"""
import sys
import time

sys.path.append(f"/usr/lib/python{sys.version_info.major}.{sys.version_info.minor}/site-packages")

import gi  # noqa: E402

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402

Atspi.init()


def app(name="restroke-gui", timeout=10.0, pid=None):
    """The app called `name`; with `pid`, only that process's (another
    instance, e.g. the user's own, may be running too)."""
    end = time.time() + timeout
    while time.time() < end:
        d = Atspi.get_desktop(0)
        for i in range(d.get_child_count()):
            a = d.get_child_at_index(i)
            if a is not None and a.get_name() == name and (pid is None or a.get_process_id() == pid):
                return a
        time.sleep(0.2)
    raise RuntimeError(f"{name} did not appear on the accessibility bus")


def walk(node, depth=0, max_depth=60):
    if node is None or depth > max_depth:
        return
    yield node
    try:
        n = node.get_child_count()
    except Exception:
        return
    for i in range(n):
        try:
            child = node.get_child_at_index(i)
        except Exception:
            continue
        yield from walk(child, depth + 1, max_depth)


def role(node):
    try:
        return node.get_role_name()
    except Exception:
        return ""


def name(node):
    try:
        return node.get_name() or ""
    except Exception:
        return ""


def showing(node):
    try:
        return node.get_state_set().contains(Atspi.StateType.SHOWING)
    except Exception:
        return False


def find_all(root, role_name=None, name_is=None, name_has=None):
    out = []
    for n in walk(root):
        if role_name and role(n) != role_name:
            continue
        nm = name(n)
        if name_is is not None and nm != name_is:
            continue
        if name_has is not None and name_has not in nm:
            continue
        if showing(n):
            out.append(n)
    return out


def find(root, role_name=None, name_is=None, name_has=None, timeout=5.0):
    end = time.time() + timeout
    while True:
        found = find_all(root, role_name, name_is, name_has)
        if found:
            return found[0]
        if time.time() > end:
            raise LookupError(f"no {role_name or 'widget'} named {name_is or name_has!r}")
        time.sleep(0.2)


def click(node):
    Atspi.Action.do_action(node, 0)
    time.sleep(0.4)


def texts(root):
    """All visible label texts, in tree order."""
    return [name(n) for n in walk(root) if role(n) == "label" and showing(n) and name(n)]


def set_text(node, text):
    Atspi.EditableText.set_text_contents(node, text)
    time.sleep(0.1)


def text_of(node):
    return Atspi.Text.get_text(node, 0, Atspi.Text.get_character_count(node))


def lists(root):
    return [n for n in find_all(root, "list")]


def select_row(list_node, label_text, timeout=5.0):
    """Selects the row of `list_node` containing a label `label_text`."""
    end = time.time() + timeout
    while True:
        for i in range(list_node.get_child_count()):
            row = list_node.get_child_at_index(i)
            if any(role(n) == "label" and name(n) == label_text for n in walk(row)):
                Atspi.Selection.select_child(list_node, i)
                time.sleep(0.5)
                return row
        if time.time() > end:
            raise LookupError(f"no row {label_text!r}")
        time.sleep(0.2)


def entries(root):
    return [n for n in walk(root) if role(n) == "text" and showing(n)]
