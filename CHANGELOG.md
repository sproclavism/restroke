# Changelog

All notable changes to restroke. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/) (before 1.0, minor versions may
contain breaking changes; the config format is versioned separately once
it's declared stable).

## [Unreleased]

## [0.2.0]

### Changed

- The settings window saves as you edit: there are no Apply buttons any
  more. Choices are saved at once, text fields on Enter, when you leave them
  or after a short pause in typing. Typing in one field is one Undo step.
- Giving a gesture without an action (e.g. a new one) an action enables it;
  the Enabled box is unavailable while it has none. Such gestures are listed
  as "no action yet", and the editor offers a command field for them.
- The settings window says whether restroke reloaded each change (or isn't
  running, or couldn't reload), and passes edits made to the config file
  outside the window on to restroke as well.

## [0.1.1]

### Added

- An app icon (`restroke-gui`), used by the desktop entry and
  the settings window.
- An Arch Linux package in the AUR (`restroke`), updated automatically with
  each release.

### Changed

- The settings window's app id / window class is now `restroke-gui` (was
  `io.github.restroke.Settings`), matching its desktop entry and icon. Update
  any compositor window rules that use the old id.

## [0.1.0]

First public release (alpha).

### Added

- Mouse gestures on any Wayland compositor (and X11): hold the gesture
  button, draw, release. Clicks, press-and-hold and drags keep working.
- easystroke's stroke matcher, ported to Rust and verified against the
  original.
- Actions: shell commands, key combinations, key sequences, mouse buttons.
- On-screen trail while drawing (layer-shell compositors), turning green or
  red on release, with the matched gesture's name.
- Optional touchpad gestures: a two-finger tap, then touch again and draw.
- Window targeting like easystroke (Hyprland): global gestures, groups and
  apps (window class/title), per-group/app overrides, gestures off or a
  different gesture button per app.
- `restroke-gui` settings window (GTK4): gestures and their shapes, groups
  and apps, overrides, recording, a live test view and settings.
- `restroke record`, `test`, `list`, `status`, `devices`, `doctor`, `reload`.
- Import from easystroke (`tools/easystroke-export` + `restroke
  import-easystroke`).
- udev rules granting access to mice (and optionally touchpads) without the
  `input` group.

[Unreleased]: https://github.com/sproclavism/restroke/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/sproclavism/restroke/compare/v0.1.1...v0.2.0
[0.1.1]: https://github.com/sproclavism/restroke/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/sproclavism/restroke/releases/tag/v0.1.0
