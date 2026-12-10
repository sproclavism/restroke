# Roadmap

What's left before a beta and a 1.0. Tick items off as they're done.

## Beta: feature-complete, others can rely on it

- [ ] Daily use for a few weeks; fix what comes up.
- [ ] Suspend/resume: devices disappear and come back; check nothing gets
      stuck and the mice are grabbed again.
- [ ] Starting before Hyprland is ready (autostart races): window tracking
      reconnects; check the trail and app settings come up too.
- [ ] Hardware variety: other mice, high-DPI gaming mice (the trail's size
      depends on mouse DPI), other touchpads, multi-monitor with different
      scales.
- [ ] Other compositors for the core: Sway, KDE (trail), GNOME (no trail).
- [ ] Config format promise: a `version` in the config and automatic migration
      for future changes, so updates never break anyone's gestures.
- [ ] Clear error messages for every common setup problem (started with
      `restroke doctor`; extend as people report problems).
- [ ] Packages: AUR (`restroke` / `restroke-git`).
- [ ] Optional systemd user service (as an alternative to compositor
      autostart; must pass `HYPRLAND_INSTANCE_SIGNATURE`).
- [ ] GUI polish from real use (wording, layout, keyboard navigation).

## 1.0

- [ ] Stable config format and semantic versioning.
- [ ] Decide the scope: officially "Hyprland-first", or window targeting on
      other compositors too (`wlr-foreign-toplevel`: Sway, river, niri).
- [ ] Packages beyond Arch: Nix, Fedora, Debian/Ubuntu.
- [ ] Complete documentation, including a man page.
- [ ] Robustness: randomised (fuzz/property) tests of the trackers (no stuck
      buttons, no crashes), a long-running soak test, no known bugs that can
      lose gestures or block the mouse.
- [ ] Review of the security-sensitive parts: udev rules, control socket.

## Ideas

- Scale the trail by mouse DPI (from udev's `MOUSE_DPI`) instead of a fixed
  factor.
- GUI: drag and drop to move groups/apps; Pick window offering the title too.
- Key actions that follow the keyboard layout (they're physical keys now, so
  letters follow US QWERTY positions).
- More easystroke features: timeouts, button/scroll gestures, "instant"
  gestures.

## Known issues

- Unplugging a grabbed mouse prints a harmless `Failed to ungrab device` line
  (from the evdev library).
- Hyprland applies per-device settings by name; restroke's virtual devices are
  called `restroke <name>`, so such settings need a second entry.
- The cursor doesn't move while drawing (by design; the trail shows the
  shape).
