# Architecture

An overview for people who want to read or change the code.

```
                 ┌──────────────────────────── restroke run (daemon) ─────────────────────────────┐
 /dev/input ───▶ │ devices.rs ──spawns──▶ mouse.rs ──────▶ tracker.rs          (per mouse)         │
 (evdev grab)    │ (inotify:              touchpad/device ▶ touchpad/tracker.rs (per touchpad)    │
                 │  hotplug)                 │   │                                                │
                 │                    mirror │   │ strokes, live points                           │
 virtual mirror ◀┼───────────────────────────┘   ├────────────────▶ trail/ (own thread, Wayland   │
 devices (uinput)│                               ▼                   overlay, tiny-skia)          │
                 │                          daemon.rs ◀── window.rs (Hyprland events: focused     │
                 │      config.rs + scopes.rs ─▶ │          window → app settings, scope chain)   │
                 │                               ├──▶ actions.rs (commands; keys/buttons via an   │
                 │                               │               extra virtual device)            │
                 │                               ◀──▶ ipc.rs (unix socket)                        │
                 └───────────────────────────────┼────────────────────────────────────────────────┘
                                                 │
                         restroke CLI (main.rs) ─┤  record, test, status, reload, …
                         restroke-gui ───────────┘  (and config_edit.rs to change the config file)
```

## Input path (latency-critical)

- **`devices.rs`** finds mice and touchpads (`/dev/input/event*`, plus inotify
  for hotplug), decides what to take over (`classify`) and spawns one task per
  device. It never takes over virtual devices unless allowed, so restroke
  can't grab its own mirrors.
- **`mouse.rs` / `touchpad/device.rs`** create a virtual *mirror* with the
  same capabilities and ids, grab the real device, and feed every frame (all
  events up to `SYN_REPORT`) to a tracker. Whatever the tracker returns is
  written to the mirror. The grab is released on exit (and by the kernel if
  the process dies).
- **`tracker.rs`** (mouse) and **`touchpad/tracker.rs`** are pure state
  machines without I/O: frames in, frames for the mirror and strokes out. All
  gesture behaviour lives here, and it is unit-tested heavily:
  - mouse: hold back the gesture button → replay it as a click, a
    press-and-hold, or swallow the motion as a stroke;
  - touchpad: recognise "N-finger tap, then draw" while passing everything
    else through, and keep the mirror's multitouch state in sync after
    swallowed sequences (the kernel only reports changes).
- The trackers only ever *send* to the rest of the daemon (unbounded
  channels). Nothing on this path waits for matching, actions, the trail or
  the socket.

## Matching and actions

- **`stroke.rs`**: easystroke's matcher (ported; `tests/stroke_reference.rs`
  compares it with the original C on 441 stroke pairs).
- **`config.rs`**: parses and validates `config.toml` into `Config`; `rank`
  scores the gestures that apply to a window, `pick` chooses one.
- **`scopes.rs`**: groups and apps. A window (class, title) resolves to a
  *chain* of scopes (app → its group → … → global); gestures apply when
  their scope is in the chain, and per-scope overrides change their action.
- **`window.rs`** follows Hyprland's event socket so the focused window, and
  therefore app settings (gestures off, other gesture button), are known
  *before* a button is pressed. **`hyprland.rs`** wraps the control socket.
- **`daemon.rs`** ties it together: receives strokes, matches, runs
  **`actions.rs`**, tells the trail how it ended, answers socket requests,
  reloads the config.

## Trail

`trail/` runs on its own thread with its own Wayland connection (smithay
client toolkit + calloop). It creates a click-through layer-shell surface on
the cursor's monitor per gesture, draws with tiny-skia into one shared-memory
buffer and only damages new segments. If it fails, gestures still work.

## Control socket

`ipc.rs`: one JSON request per line over `$XDG_RUNTIME_DIR/restroke.sock`
(`RESTROKE_SOCKET` overrides it, for tests). `record` waits for the next
stroke; `watch` streams a report per stroke (`restroke test`, the GUI's Test
tab).

## Config editing and the GUI

- **`config_edit.rs`** changes the config file with `toml_edit` (keeping
  comments and formatting): rename/move/delete groups and apps with every
  reference updated, overrides, actions, shapes, settings. `Editor::save`
  writes only if the result parses as a valid `Config`.
- **`src/bin/restroke-gui/`** (feature `gui`, GTK4 without libadwaita) is a
  client: `model.rs` holds the file, the parsed config and the undo history;
  every change goes through `config_edit` and is followed by a daemon reload.
  See [gui-plan.md](gui-plan.md) for the design.

## Other modules

- **`import.rs`** converts easystroke's database (exported to JSON by
  `tools/easystroke-export`, which reads it with boost itself) into groups,
  apps, gestures and overrides.
- **`doctor.rs`**: `restroke doctor`.

## Rules of thumb

- Never block or slow the input path; everything else is optional.
- Never write an invalid config; never lose gestures (backups on import,
  undo in the GUI).
- Keep behaviour in pure, testable code (trackers, scopes, config,
  config_edit, import) and keep I/O thin.

## Tests

- `cargo test`: unit tests in every module plus the matcher comparison.
- `tests/live/`: end-to-end tests with fake uinput devices against a real
  daemon and Hyprland (mouse, touchpad, trail, targeting, test mode, GUI via
  AT-SPI). They need the udev rules and a Hyprland session; see the README.
