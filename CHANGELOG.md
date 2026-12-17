# Changelog

All notable changes to restroke. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/) (before 1.0, minor versions may
contain breaking changes; the config format is versioned separately once
it's declared stable).

## [Unreleased]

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

[Unreleased]: https://github.com/sproclavism/restroke/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/sproclavism/restroke/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/sproclavism/restroke/releases/tag/v0.1.0
