# Settings GUI — plan

Status: implemented (all four steps). Differences from the plan:

- Moving groups/apps is done with an "in group" choice in their panel rather
  than drag and drop.
- Pick window fills in the window class; a title rule can be added by hand
  (the picked title is shown as a hint).
- The gesture editor offers a command field for a gesture without an action;
  "None" in the action types removes the action.

## Goals

- Manage everything in the config without editing TOML by hand: gestures,
  their shapes and actions, groups and apps (window targeting), overrides,
  and settings.
- Make the tree of global gestures / groups / apps and its overrides
  *visible*, the way easystroke did.
- Fast and native: no web technology.
- Never lose or corrupt gestures.

## Toolkit and look

- **GTK4 via gtk4-rs**, the most mature Rust GUI bindings; plain `cargo build`.
- **No libadwaita.** Plain GTK4 widgets, styled by the user's GTK theme
  (e.g. Breeze), so it looks like any other GTK/KDE app rather than GNOME.
- A separate binary, `restroke-gui`, built with the Cargo feature `gui`. The
  daemon never links GTK.

## Layout

```
┌ restroke ───────────────────────────────────────────────────────────────┐
│ [Gestures] [Test] [Settings]                    ● running  [Reload]     │
├──────────────────────┬──────────────────────────────────────────────────┤
│ Global               │  Browsers ▸ Zen          (class: zen)            │
│ ▾ Browsers           │  ┌──────┬───────────────┬─────────────────────┐  │
│     Zen          ◀── │  │ ⟶    │ Next          │ ctrl+pagedown  ⓘ    │  │
│     YouTube          │  │ ⟵    │ Previous      │ ctrl+pageup         │  │
│ ▸ File Managers      │  │ ⤵    │ Reload  (Browsers) │ f5             │  │
│ ▸ Readers            │  │ ⊘    │ Close   (global)   │ off here       │  │
│   Blender  ⊘         │  └──────┴───────────────┴─────────────────────┘  │
│                      │  ── Next ─────────────────────────────────────── │
│ [+ Group] [+ App]    │  Name [Next        ]   Defined in: global        │
│                      │  Here: ○ inherited  ● own action  ○ off          │
│                      │  Action [Key ▾] [ press keys… ctrl+pagedown ]    │
│                      │  Shapes  ⟶  ⟶  [+ Record]  [🗑]                   │
└──────────────────────┴──────────────────────────────────────────────────┘
```

### Header

- Tabs: **Gestures**, **Test**, **Settings**.
- Daemon status (running / not running) and **Reload**.
- **Undo** of the last change(s) (see [Saving](#saving)).

### Gestures tab

**Left: the tree.** "Global", then groups (nested) and apps, in config order.

- Add group / add app (into the selected group), rename, delete, and drag
  apps and groups into other groups.
- Apps with gestures turned off, or with their own gesture button, are
  marked.
- Selecting a group or app shows its properties above the gesture list:
  - **Apps:** the `match` rules (class and/or title patterns, alternatives)
    with **Pick window**. You get a few seconds to move the pointer over the
    window you mean; its class and title are then filled in (from the
    daemon's window tracking).
  - **Apps and groups:** gestures on/off and gesture button for these
    windows.

**Right: the gestures that apply to the selection**: its own gestures plus
everything inherited from enclosing groups and global, each row showing:

- a thumbnail of its shape (the first variant),
- its name, and where it's defined if not here,
- the action it has *here*, which makes overrides visible ("off here",
  "inherited", or the overriding action).

**Gesture editor** (below the list, for the selected gesture):

- name, enabled, and where the gesture is defined;
- when viewing a group/app other than the gesture's own: **inherited /
  own action / off here**, which creates, changes or removes the override;
- action type: command, key, keys (sequence), button, or none (disabled).
  Key fields capture key combinations by pressing them;
- shape variants as thumbnails: **+ Record** (draw with the gesture button
  anywhere, mouse or touchpad, exactly like `restroke record`; warns about
  similar existing gestures), and delete a variant;
- delete the gesture; new gesture.

### Test tab

The live view of `restroke test`: each stroke drawn as a small shape, the
window and the groups/apps that applied, and the best matches with scores.
Actions don't run while this tab is visible (toggleable). Also lists pairs of
gestures whose shapes are similar enough to be confused.

### Settings tab

Gesture button, `start_distance`, `hold_timeout_ms`, `min_score`; trail
(colours, width, size, name label, fade) with a preview; touchpad settings;
devices (what `restroke devices` shows) and include/exclude filters.
Settings that need a restart are marked as such.

### Import

Easystroke import from a dialog: pick the export JSON, preview the summary,
import (appended after a backup, as on the command line).

## Architecture

- **The config file stays the single source of truth.** The GUI reads it,
  and every change is applied to the file with `toml_edit`, so comments and
  hand-made formatting survive. A change is written only if the result parses
  as a valid config; then the daemon is asked to reload.
- **Editing operations live in the library** (`config_edit` module), not in
  GUI code, and are unit-tested thoroughly. They're where mistakes would cost
  gestures. Examples:
  - rename a group/app and update every reference (`in`, `override` keys,
    `group`, `parent`);
  - delete an app or group: its own gestures and the overrides for it go
    with it, after a confirmation that lists them. For a group: either
    delete its contents or move them to the enclosing group;
  - move an app/group into another group (refused if it would break a
    gesture's override, e.g. an override that would then be outside the
    gesture's scope);
  - set/clear an override; set an action; add/remove a shape variant;
    rename/enable/delete a gesture; set app match rules and settings; set
    settings values.
- **The GUI is a daemon client**, like `restroke record`/`test`, over the
  control socket: recording, the test stream, the current window (for Pick
  window), status and reload. If the daemon isn't running, editing still
  works; recording and testing are disabled with an explanation.
- **Hand edits while the GUI is open** are picked up (the file is watched
  and reloaded). If the file is invalid, the GUI shows the error and doesn't
  write until it's fixed.

### Saving

Changes are saved immediately (there's no separate Save or Apply step),
each as a validated write followed by a daemon reload, whose result is
shown ("restroke reloaded", not running, or the error). Choices (drop-downs,
check boxes, toggles) are saved when changed; text fields on Enter, when
focus leaves them, or after a short pause in typing, so a panel is never
rebuilt under the cursor. An invalid value (an empty name, a bad key name)
is reported and not written. The GUI keeps the previous file contents of
each change in memory, so **Undo** can step back through the session's
changes; edits of one field in a row form one step.

A gesture without an action has to be disabled. Giving it an action enables
it, so a new gesture works as soon as it has a name, an action and a shape.

Edits of the file from outside the GUI are passed on to the daemon too.

## Order of work

1. **Library:** `config_edit` operations with unit tests, plus the daemon
   requests the GUI needs (current window).
2. **GUI basics:** window and tabs, the tree, the gesture list with shape
   thumbnails, editing name / action / enabled, new and delete gesture,
   recording shape variants, daemon status and reload.
3. **Window targeting in the GUI:** add, rename, delete and move groups and
   apps; match rules with Pick window; per-app settings; overrides
   (inherited / own action / off here).
4. **Test tab, Settings tab, import dialog, Undo.**

Each step is committed separately and can be tried on its own.

## Testing

- Unit tests for every `config_edit` operation, including the reference
  updates and the "never write an invalid config" guarantee.
- The GUI is checked by running it against test configs with fake devices
  (as in `tests/live/`), including screenshots of its states.
- The final word on how it looks and feels is the user's.
