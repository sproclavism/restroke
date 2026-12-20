# restroke

Easystroke-style mouse gestures for Wayland: hold a mouse button, draw a
shape, release, and a command, key combination or click runs.

![Drawing gestures: the trail turns green and shows the gesture's name](docs/images/trail.gif)

restroke is a successor to [easystroke](https://github.com/thjaeger/easystroke),
which stopped working on Wayland because it relied on X11 grabs. It reuses
easystroke's stroke matcher (ported to Rust and checked against the original)
and works below the compositor, so gestures work everywhere. Some extras
need compositor support, and it's developed on **Hyprland**, where everything
works; see [Compositor support](#compositor-support).

- Gestures with the mouse (and optionally the touchpad); normal clicks,
  press-and-hold and drags keep working.
- Global gestures, or per group of apps and per app (window class and/or
  title), with per-app overrides, like easystroke.
- A trail while you draw, a settings window, a live test view, and an import
  of your easystroke gestures.

**Status: alpha.** Linux only. It works and is covered by unit tests and
end-to-end tests, but expect rough edges; see [ROADMAP.md](ROADMAP.md).

## Quick start

1. Install: download the archive from the
   [latest release](../../releases/latest) and run its `./install.sh`, or
   build from source (see [Install](#install)).
2. Allow restroke to read mice and create virtual input devices (once):
   ```sh
   sudo cp contrib/70-restroke.rules /etc/udev/rules.d/   # udev/ in a release archive
   sudo udevadm control --reload && sudo udevadm trigger
   ```
3. Check the setup, then start it:
   ```sh
   restroke doctor
   restroke run
   ```
4. Hold the **right** mouse button and swipe left, right, up or down: the
   default config has four example gestures that show a notification. Then
   open `restroke-gui` to record your own.

## How it works

restroke takes exclusive control of your mice (an evdev grab) and passes
their events on, unchanged, through a virtual "mirror" mouse per device. Only
the gesture button is special:

- **Click** (release before moving): the click is replayed exactly, so
  normal clicks and context menus keep working.
- **Hold still** for `hold_timeout_ms` (250 ms), or press another button or
  scroll: the press is replayed and everything passes through, so
  press-and-hold and dragging with the gesture button still work.
- **Draw** (move more than `start_distance` while holding): it's a gesture.
  The cursor stays put while you draw and a trail shows the shape instead;
  on release the shape is matched against your gestures, the trail briefly
  turns green (match) or red (no match), and the best match above
  `min_score` runs.
- Pressing another button mid-gesture cancels it.

Touchpads, keyboards and virtual devices are never taken over. If restroke
exits or crashes, the kernel releases the grab and your mouse works normally
again right away.

## Install

### From a release

Each [release](../../releases) has an archive with `restroke`, `restroke-gui`,
the udev rules and an `install.sh` (built on Ubuntu 24.04; needs glibc 2.39+
and, for the settings window, GTK 4.14+):

```sh
tar xzf restroke-*-x86_64-linux.tar.gz && cd restroke-*-linux
./install.sh                # to ~/.local/bin; PREFIX=/usr/local ./install.sh for elsewhere
```

### From source

Requires a Rust toolchain (1.88+, 1.92+ for the settings window; e.g.
`sudo pacman -S rustup && rustup default stable`), libxkbcommon, and GTK 4
for the settings window.

```sh
cargo install --path . --features gui   # installs ~/.cargo/bin/restroke and restroke-gui
cargo install --path .                  # without the settings window
```

`~/.cargo/bin` must be on your `PATH` (rustup from a distro package doesn't
add it), e.g. `export PATH="$HOME/.cargo/bin:$PATH"` in your shell config.
Alternatively install somewhere already on it:
`cargo install --path . --root ~/.local` (→ `~/.local/bin/restroke`).

### Permissions (one-time)

restroke needs to read your mice and create virtual input devices. The
included udev rule grants exactly that to the user logged in at the
seat, without joining the `input` group (which would also expose every
keyboard):

```sh
sudo cp contrib/70-restroke.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
```

Check what restroke would take over:

```sh
restroke devices
```

Mice marked `GRAB` will be taken over. Use `[devices] exclude` in the config
to leave specific ones alone (e.g. a laptop TrackPoint).

## First run

The first run writes a default config, `~/.config/restroke/config.toml`. Its
example gestures are four straight swipes (left/right/up/down) that just
show a notification. Run in the foreground, with a safety timer:

```sh
restroke run --verbose --exit-after 120
```

Hold the **right** mouse button and swipe; with `--verbose` every stroke is
logged with its best matches and scores. Normal right-clicks keep working.
If anything ever goes wrong, `Ctrl-C` (or `pkill restroke` from another
terminal) gives you your mouse back immediately.

## Settings window

![The settings window: an app with its own gesture button and an overridden gesture](docs/images/gui-gestures.png)

`restroke-gui` edits everything without touching the TOML: the tree of
global gestures, groups and apps; each gesture's shapes (with thumbnails),
action and per-group/app overrides; app window rules (with "Pick window");
a Test tab showing what you draw with its matches; settings; and the
easystroke import. It's plain GTK4 (no libadwaita), so it follows your GTK
theme.

```sh
cargo install --path . --features gui      # installs restroke and restroke-gui
cp contrib/restroke-gui.desktop ~/.local/share/applications/   # optional: app launcher entry
install -Dm644 contrib/restroke-gui.svg -t ~/.local/share/icons/hicolor/scalable/apps/   # and its icon
restroke-gui
```

The config file stays the source of truth: every change is written to it
right away, as you edit (there's no Apply button; comments and formatting
are kept), but only if the result is a valid config, and the daemon is told
to reload. **Undo** steps back through the session's changes, and edits made
to the file by hand while the window is open are picked up (and passed on to
the daemon). A new gesture is enabled as soon as it has an action. The
window works without the daemon; recording shapes and the Test tab need
`restroke run`.

## Recording gestures

While the daemon is running:

```sh
restroke record "Back" --key alt+left
restroke record "Terminal" --command ghostty
restroke record "Paste" --button middle
restroke record "Search" --keys "ctrl+l, ctrl+a"        # one after the other
restroke record "Close tab" --key ctrl+w --in Browsers   # only in this group/app
restroke record "Back"                                  # add another variant
```

After you start `record`, draw the gesture once. It's saved to the config and
the daemon reloads. If the new stroke looks like an existing gesture, you get
a warning. Draw a gesture the way you'll draw it later, and record extra
variants of shapes you draw inconsistently.

`--in` takes the name of a group or app (see [Window targeting](#window-targeting)).
If there's no group or app with that name yet, an app is created that matches
windows of that class (`hyprctl activewindow` shows the class).

To see how your drawing is recognised, run `restroke test`: every stroke is
shown with the window it was drawn over, the groups/apps that apply there,
and the best-matching gestures with their scores. While it runs, actions are
not executed (`--run-actions` runs them anyway), so you can try anything:

```text
zen "Cats - YouTube"  →  YouTube › Video sites › Browsers › global
  ✔ 0.91  Next  [global]  key: shift+n
    0.43  Reload  [Browsers]  key: f5
  (not run: test mode)
```

The settings window has the same view in its Test tab:

![The Test tab: what you drew, where, and the best matches](docs/images/gui-test.png)

Other commands: `restroke list` (gestures per group/app), `restroke status`
(also shows the window under the pointer and which groups/apps apply to it),
`restroke reload` (after editing the config by hand; `SIGHUP` works too).

## Configuration

```toml
[settings]
gesture_button = "right"   # left | middle | right | side | extra | forward | back | BTN_*
start_distance = 24        # raw mouse units to move before it counts as a gesture
hold_timeout_ms = 250      # holding still this long = normal press/drag
min_score = 0.7            # 0..1 match threshold (easystroke's default)

[devices]
include = []               # only mice whose name contains one of these (empty = all)
exclude = []               # never these
allow_virtual = []         # virtual mice are skipped unless listed here

[touchpad]                 # optional, see "Touchpad" below
enabled = false

[trail]                    # see "Trail" below
enabled = true

[[gesture]]
name = "Back"
key = "alt+left"           # the action, see below
strokes = [[0, 0.5, 1, 0.5]]   # one or more strokes: flat x, y, x, y, ... (y down)
```

Strokes are normalised for position and size, so you can also write simple
shapes by hand: `[0, 0, 0, 1, 1, 1]` is an "L".

The settings window's Settings tab edits the `[settings]`, `[trail]` and
`[touchpad]` sections:

![The Settings tab: gesture button, thresholds, trail and touchpad](docs/images/gui-settings.png)

Actions (exactly one per gesture):

```toml
command = "notify-send hi"         # run with sh -c
key = "ctrl+shift+t"               # press a key combination
keys = ["ctrl+l", "f6", "enter"]   # several, one after the other
button = "middle"                  # click a mouse button
```

`enabled = false` keeps a gesture in the file without using it (it then
doesn't need an action).

Key combinations use Linux key names (`ctrl`, `shift`, `alt`, `super`,
`left`, `f5`, `a`, `volumeup`, `KEY_*`, ...). They are physical keys, so letters
follow US QWERTY positions; your compositor applies your layout. To type text
or use layout-dependent shortcuts, use a command such as `wtype`.

## Window targeting

Like easystroke, gestures form a tree: **global** gestures apply everywhere,
**groups** collect apps (and can contain other groups), and **apps** are
identified by window class and/or title. A gesture belongs to one place in the
tree, and can have a different action, or be turned off, further down.

```toml
[[group]]
name = "Browsers"

[[group]]
name = "Video sites"
parent = "Browsers"                       # groups can nest

[[app]]
name = "Zen"
group = "Browsers"
match = { class = "zen" }

[[app]]
name = "YouTube"
group = "Video sites"
match = { class = "zen|firefox", title = "YouTube" }

[[app]]
name = "Blender"
match = [{ class = "blender" }, { title = "Blender" }]   # alternatives
gestures = false                          # restroke stays out of the way here

[[app]]
name = "Okular"
match = { class = "org.kde.okular" }
gesture_button = "middle"                 # a different gesture button here

[[gesture]]
name = "Next"
key = "ctrl+tab"                          # everywhere ...
strokes = [[0, 0.5, 1, 0.5]]
override = { Browsers = { key = "ctrl+pagedown" }, YouTube = { key = "shift+n" }, Okular = "off" }

[[gesture]]
name = "Reload"
in = "Browsers"                           # only in Browsers (and everything in it)
key = "f5"
strokes = [[0.5, 0, 0.5, 1]]
override = { "Video sites" = "off" }
```

How it's resolved:

- **Which app is a window?** `class` is a regular expression that must match
  the whole window class; `title` is a regular expression that may match
  anywhere in the title. Both are case-insensitive, and when both are given
  both must match. `match` can be a list of alternatives. If several apps
  match, the more specific one wins (class *and* title beats class only), then
  the first one in the file. A window that matches no app only gets global
  gestures.
- **Which gestures apply?** The window's app, its group, that group's parent
  and so on, plus the global gestures. A gesture with `in = "X"` applies only
  if X is among those.
- **Which action?** `override` keys are names of groups or apps *inside* the
  gesture's own place in the tree. For a window, the most specific override
  along its chain wins (app before group before parent group); `"off"` removes
  the gesture there. Without an override the gesture's own action is used.
- **Which gesture?** The best-matching shape among the gestures that apply.
  On equal scores the more specific one wins.
- **`gestures` / `gesture_button`** can be set on apps and groups; the most
  specific setting wins. With `gestures = false` the gesture button behaves
  completely normally in those windows.

![A group in the settings window: its own gestures and inherited ones](docs/images/gui-group.png)

Names of groups and apps must be unique (they share one namespace).
Window targeting uses Hyprland to know which window is under the pointer
(with `follow_mouse = 1`, the focused window); see
[Compositor support](#compositor-support).

## Trail

While you draw, the shape is drawn on screen, starting at the cursor. On
release it turns green (a gesture matched, with the gesture's name next to
it) or red (nothing matched) and fades out. It's on by default:

```toml
[trail]
enabled = true
color = "#3daee9"          # while drawing (#rrggbb or #rrggbbaa)
matched_color = "#4caf50"
unmatched_color = "#e5534b"
width = 4.0                # logical pixels
scale = 1.0                # how large the trail is drawn relative to your movement
fade_ms = 350
show_name = true           # the matched gesture's name next to the trail
font = ""                  # font file or fontconfig pattern; "" = bold sans-serif
font_size = 15
```

The trail is a transparent overlay that only exists while you draw and lets
all clicks through. It needs a compositor with the layer-shell protocol
(Hyprland, Sway, KDE, ...); without it restroke works as before, just without a
trail. On Hyprland it appears at the cursor on the right monitor; elsewhere
it's centred on the first monitor. It runs separately from input handling, so
it can never slow down or block your mouse.

## Touchpad (optional)

On a touchpad the trigger is a **two-finger tap (right-click tap), then touch
again and draw**, like easystroke with libinput's tap-and-drag. Off by default:

```toml
[touchpad]
enabled = true
tap_fingers = 2            # fingers of the triggering tap
tap_wait_ms = 200          # the drawing touch must start this soon after the tap
start_distance_mm = 3.0    # how far the finger must move before it's a gesture
hold_timeout_ms = 250      # tap + holding still this long = normal tap-and-drag
```

It also needs read access to touchpads (in addition to `70-restroke.rules`):

```sh
sudo cp contrib/71-restroke-touchpad.rules /etc/udev/rules.d/
sudo udevadm control --reload && sudo udevadm trigger
```

Then restart restroke; `restroke devices` should list the touchpad as
`GRAB (touchpad)`.

The touchpad is passed through as a virtual *touchpad*, so the compositor
keeps doing all normal touchpad handling (pointer, tapping, scrolling,
gestures, palm detection, disable-while-typing). restroke only holds back a
touch until it's clear it isn't the trigger tap; for ordinary pointer motion
that's until the finger has moved about a millimetre. Behaviour:

- Two-finger tap on its own: still a right-click, about 0.2 s later than
  without restroke (it waits to see whether you start drawing).
- Two-finger tap, then touch and hold still: libinput's right-button drag.
- Two-finger tap, then touch and draw: a gesture. The cursor doesn't move, and
  nothing reaches the application.
- Everything else is unchanged.

Gestures are shared between mouse and touchpad (strokes are normalised for
size), and `restroke record` works with either.

The virtual touchpad is called `restroke <name> Touchpad`. Compositor settings
for the touchpad that are tied to its name (e.g. Hyprland's per-device
`sensitivity`) need a second entry for that name, which `hyprctl devices`
shows, e.g. `restroke-syna30be:00-06cb:ce09-touchpad`. Otherwise the global
settings apply and the pointer may feel faster or slower.

## Importing from easystroke

Your easystroke gestures, groups, applications and exceptions can be imported
in two steps: a small C++ tool exports easystroke's database as JSON (see
[tools/easystroke-export](tools/easystroke-export/README.md) for building it),
then restroke adds it to your config:

```sh
tools/easystroke-export/easystroke-export \
    ~/.easystroke/actions-0.5.6 ~/.easystroke/preferences-0.5.5 > easystroke.json
restroke import-easystroke easystroke.json --dry-run   # see what would be added
restroke import-easystroke easystroke.json             # add it
```

The import is *added* at the end of your config, after a backup
(`config.toml.before-import-<date>`), and only if the result is a valid config.
Easystroke's tree maps directly onto [window targeting](#window-targeting):
groups become `[[group]]`, applications `[[app]]` (matched on their old window
class), per-group/app changes become `override`s, deleted gestures `"off"`,
and exceptions `gestures = false` or `gesture_button`. Actions are kept as they
are: commands stay commands, even ones using X11 tools such as `xdotool`
(which only work for X11 apps), keys become key combinations, and text
becomes a `wtype` command. Actions without an equivalent are imported as
disabled gestures with a comment.

Window classes from X11 often differ on Wayland (e.g. Firefox was
`Navigator`, now `firefox`); adjust the `match` of imported apps where needed.

## Autostart

With Hyprland, start it with the session (Lua config):

```lua
hl.on("hyprland.start", function()
    hl.exec_cmd("~/.cargo/bin/restroke run")
end)
```

or `exec-once = ~/.cargo/bin/restroke run` in `hyprland.conf`. Starting it from
the compositor makes sure it inherits `HYPRLAND_INSTANCE_SIGNATURE`, which
window targeting needs.

## Uninstall

```sh
pkill restroke
rm ~/.cargo/bin/restroke ~/.cargo/bin/restroke-gui     # or ~/.local/bin/... for a release install
rm ~/.local/share/applications/restroke-gui.desktop    # if you installed it
rm ~/.local/share/icons/hicolor/scalable/apps/restroke-gui.svg
sudo rm /etc/udev/rules.d/70-restroke.rules /etc/udev/rules.d/71-restroke-touchpad.rules
sudo udevadm control --reload && sudo udevadm trigger
```

Your gestures stay in `~/.config/restroke/` until you remove that too.

## Compositor support

| Feature | Works with |
|---|---|
| Gestures with mouse and touchpad, all actions, recording, config | Everything: restroke reads input below the compositor (Wayland, X11, even a TTY) |
| Trail overlay | Compositors with the layer-shell protocol: Hyprland, Sway, KDE Plasma, river, niri, ... Not GNOME |
| Trail starting at the cursor, on the right monitor | Hyprland. Elsewhere the trail is centred on the first monitor (Wayland has no general way to ask where the cursor is) |
| Window targeting (groups, apps, overrides, per-app settings) | Hyprland. Elsewhere only global gestures apply |

Window information could later also come from the `wlr-foreign-toplevel`
protocol, which Sway, river and niri support too.

## Known limitations

- The cursor doesn't move while you draw (the trail shows the shape instead).
- Changes to `[devices]` and turning the touchpad on/off need a restart.
- Hyprland applies per-device settings by device name; grabbed devices show up
  as `restroke <name>` (`hyprctl devices`). Per-device settings such as
  touchpad sensitivity need to use that name.
- Unplugging a grabbed mouse prints a harmless `Failed to ungrab device` line
  from the evdev library.
- Key actions are physical keys: letters follow US QWERTY positions (your
  layout is applied by the compositor). Use a command such as `wtype` for
  layout-dependent shortcuts or text.

More in [ROADMAP.md](ROADMAP.md). If something doesn't work, `restroke doctor`
checks the setup and explains what to fix.

## Development

```sh
cargo test                                         # unit tests + matcher vs. stroke.c
cargo build && uv run --with evdev python tests/live/mouse_test.py
```

The live tests in `tests/live/` drive the real daemon with fake virtual devices
(your real devices are not touched) and check what a small GTK window
receives. `mouse_test.py` covers clicks, scrolling, gestures, hold, cancel,
recording, hot-plugging and clean shutdown. `touchpad_test.py` first checks a
fake touchpad without restroke as a baseline, then with it: pointer speed,
taps, scrolling, tap-and-drag, the tap-then-draw gesture, and that the virtual
touchpad stays in sync after gestures. `trail_test.py` checks the trail with
screenshots: it appears at the cursor on the right monitor, grows, turns
green/red, shows the gesture's name, lets clicks through and disappears. `targeting_test.py` opens two
windows and checks overrides, group gestures, `gestures = false` and per-app
gesture buttons. `testmode_test.py` checks `restroke test`. They need the udev rules above and
a Hyprland session, and the mouse must not be moved while they run.

`gui_test.py` drives `restroke-gui` through the accessibility interface
(AT-SPI, so the real pointer isn't used): selecting groups/apps and
gestures, overrides, undo, new gestures with a recorded shape, renaming and
deleting groups/apps, the Test and Settings tabs, and picking up external
edits. Run it with the system Python (for AT-SPI):
`cargo build --features gui && uv run --python /usr/bin/python3 --with evdev python tests/live/gui_test.py`.

`tests/reference/` contains easystroke's original `stroke.c` and the scripts
that produce the fixtures `tests/stroke_reference.rs` compares against.

`tests/live/screenshots.py` regenerates the images in `docs/images/` from a
demo config.

See [docs/architecture.md](docs/architecture.md) for how the code is
organised.

### CI and releases

GitHub Actions checks formatting, clippy, the unit tests and a release build
on every push and pull request, and that the daemon still builds with the
minimum Rust version. To publish a release:

1. Set `version` in `Cargo.toml` and move the `[Unreleased]` entries in
   `CHANGELOG.md` under a new `[x.y.z]` heading.
2. Commit, then tag and push: `git tag vX.Y.Z && git push origin vX.Y.Z`.

The release workflow then builds the binaries, packs them with the udev rules
and `install.sh` (`scripts/package.sh`), and creates the GitHub release with
the changelog section as notes.

## License

restroke is free software: you can redistribute it and/or modify it under the
terms of the GNU General Public License as published by the Free Software
Foundation, either version 3 of the License, or (at your option) any later
version. See [LICENSE](LICENSE).

## Credits

The stroke matcher (`src/stroke.rs`) is a port of easystroke's `stroke.c`,
Copyright (c) 2009 Thomas Jaeger, ISC license (the notice is kept in
`src/stroke.rs`; the original is in `tests/reference/stroke.c`).
