//! The Settings tab: gesture recognition, trail, touchpad and device
//! settings, and the easystroke import.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{Align, Orientation, gdk, gio};
use restroke::config::Config;
use restroke::trail::Rgba;
use toml_edit::Value;

use crate::autosave::{self, Pending};
use crate::gestures::{GesturesTab, reload_daemon};
use crate::model::Model;

const BUTTONS: [&str; 7] = ["left", "middle", "right", "side", "extra", "forward", "back"];

pub struct SettingsTab {
    pub root: gtk::ScrolledWindow,
    model: Rc<RefCell<Model>>,
    gestures: Rc<GesturesTab>,
    content: gtk::Box,
    feedback: gtk::Label,
    /// Unsaved typing and spin button clicks.
    pending: Pending,
}

fn label(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l
}

fn dim(text: &str) -> gtk::Label {
    let l = label(text);
    l.add_css_class("dim-label");
    l.set_wrap(true);
    l
}

fn spin(min: f64, max: f64, step: f64, digits: u32, value: f64) -> gtk::SpinButton {
    let s = gtk::SpinButton::with_range(min, max, step);
    s.set_digits(digits);
    s.set_value(value);
    s.set_halign(Align::Start);
    s
}

fn color_button(c: Rgba) -> gtk::ColorDialogButton {
    let b = gtk::ColorDialogButton::new(Some(gtk::ColorDialog::new()));
    b.set_rgba(&gdk::RGBA::new(
        c.0 as f32 / 255.0,
        c.1 as f32 / 255.0,
        c.2 as f32 / 255.0,
        c.3 as f32 / 255.0,
    ));
    b.set_halign(Align::Start);
    b
}

fn hex(rgba: &gdk::RGBA) -> String {
    let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let (r, g, b, a) = (c(rgba.red()), c(rgba.green()), c(rgba.blue()), c(rgba.alpha()));
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

/// A section: a heading and a grid of label/widget rows.
struct Section {
    frame: gtk::Box,
    grid: gtk::Grid,
    rows: i32,
}

impl Section {
    fn new(title: &str, note: Option<&str>) -> Section {
        let frame = gtk::Box::new(Orientation::Vertical, 6);
        let h = label(title);
        h.add_css_class("heading");
        frame.append(&h);
        if let Some(n) = note {
            frame.append(&dim(n));
        }
        let grid = gtk::Grid::new();
        grid.set_row_spacing(6);
        grid.set_column_spacing(12);
        grid.set_margin_start(12);
        frame.append(&grid);
        Section { frame, grid, rows: 0 }
    }

    fn row(&mut self, name: &str, widget: &impl IsA<gtk::Widget>, help: &str) {
        self.grid.attach(&label(name), 0, self.rows, 1, 1);
        self.grid.attach(widget, 1, self.rows, 1, 1);
        if !help.is_empty() {
            self.grid.attach(&dim(help), 2, self.rows, 1, 1);
        }
        self.rows += 1;
    }
}

fn number(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 1e12 {
        Value::from(v as i64)
    } else {
        Value::from((v * 1000.0).round() / 1000.0)
    }
}

fn list_value(text: &str) -> Value {
    Value::Array(text.split(',').map(str::trim).filter(|s| !s.is_empty()).collect())
}

impl SettingsTab {
    pub fn new(model: Rc<RefCell<Model>>, gestures: Rc<GesturesTab>) -> Rc<SettingsTab> {
        let content = gtk::Box::new(Orientation::Vertical, 18);
        content.set_margin_start(16);
        content.set_margin_end(16);
        content.set_margin_top(12);
        content.set_margin_bottom(16);
        let root = gtk::ScrolledWindow::builder().child(&content).build();
        let tab = Rc::new(SettingsTab {
            root,
            model,
            gestures,
            content,
            feedback: label(""),
            pending: Pending::default(),
        });
        tab.rebuild();
        tab
    }

    /// Rebuilds the form from the current config.
    pub fn rebuild(self: &Rc<Self>) {
        self.pending.reset();
        while let Some(c) = self.content.first_child() {
            self.content.remove(&c);
        }
        let m = self.model.borrow();
        let Some(c) = &m.config else {
            let l = dim("The config file has an error; fix it to change settings here.");
            l.add_css_class("error");
            self.content.append(&l);
            return;
        };
        let c: &Config = c;

        // Gesture recognition.
        let mut s = Section::new("Gestures", None);
        let button = gtk::DropDown::from_strings(&BUTTONS);
        let cur = format!("{:?}", c.tracker.button)
            .trim_start_matches("BTN_")
            .to_lowercase();
        button.set_selected(BUTTONS.iter().position(|b| *b == cur).unwrap_or(2) as u32);
        button.set_halign(Align::Start);
        s.row("Gesture button", &button, "hold it and draw");
        let start = spin(1.0, 1000.0, 1.0, 0, c.tracker.start_distance);
        s.row(
            "Start distance",
            &start,
            "how far (mouse units) to move before it's a gesture",
        );
        let hold = spin(50.0, 3000.0, 10.0, 0, c.tracker.hold_timeout.as_millis() as f64);
        s.row(
            "Hold timeout (ms)",
            &hold,
            "holding still this long = a normal press or drag",
        );
        let score = spin(0.3, 0.99, 0.01, 2, c.min_score);
        s.row(
            "Minimum score",
            &score,
            "how closely a shape must match (easystroke used 0.70)",
        );
        self.content.append(&s.frame);

        // Trail.
        let t = &c.trail;
        let mut s = Section::new("Trail", Some("The shape drawn on screen while you draw."));
        let trail_on = gtk::CheckButton::with_label("Show the trail");
        trail_on.set_active(t.enabled);
        s.row("", &trail_on, "");
        let color = color_button(t.color);
        s.row("Colour while drawing", &color, "");
        let matched = color_button(t.matched);
        s.row("Colour on a match", &matched, "");
        let unmatched = color_button(t.unmatched);
        s.row("Colour without a match", &unmatched, "");
        let width = spin(0.5, 50.0, 0.5, 1, t.width);
        s.row("Line width", &width, "logical pixels");
        let scale = spin(0.1, 10.0, 0.1, 2, t.scale);
        s.row(
            "Size",
            &scale,
            "how large the trail is drawn relative to your movement",
        );
        let fade = spin(0.0, 5000.0, 50.0, 0, t.fade.as_millis() as f64);
        s.row("Fade out (ms)", &fade, "");
        let show_name = gtk::CheckButton::with_label("Show the gesture's name on a match");
        show_name.set_active(t.show_name);
        s.row("", &show_name, "");
        let font = gtk::Entry::new();
        font.set_text(&t.font);
        font.set_placeholder_text(Some("system bold sans-serif"));
        s.row(
            "Font",
            &font,
            "a font file or fontconfig pattern, e.g. \"Noto Sans:bold\"",
        );
        let font_size = spin(6.0, 72.0, 1.0, 0, t.font_size);
        s.row("Font size", &font_size, "");
        self.content.append(&s.frame);

        // Touchpad.
        let tp = &c.touchpad;
        let mut s = Section::new(
            "Touchpad",
            Some(
                "Tap with fingers, then touch again and draw. Turning it on or off takes effect after restarting restroke.",
            ),
        );
        let tp_on = gtk::CheckButton::with_label("Touchpad gestures");
        tp_on.set_active(tp.enabled);
        s.row("", &tp_on, "needs contrib/71-restroke-touchpad.rules");
        let fingers = spin(1.0, 5.0, 1.0, 0, tp.tap_fingers as f64);
        s.row("Tap fingers", &fingers, "2 = the right-click tap");
        let wait = spin(50.0, 1000.0, 10.0, 0, tp.tap_wait_ms as f64);
        s.row(
            "Tap wait (ms)",
            &wait,
            "the drawing touch must start this soon after the tap",
        );
        let tp_start = spin(0.5, 50.0, 0.5, 1, tp.start_distance_mm);
        s.row("Start distance (mm)", &tp_start, "");
        let tp_hold = spin(50.0, 3000.0, 10.0, 0, tp.hold_timeout_ms as f64);
        s.row(
            "Hold timeout (ms)",
            &tp_hold,
            "tap + holding still this long = tap-and-drag",
        );
        self.content.append(&s.frame);

        // Devices.
        let d = &c.devices;
        let mut s = Section::new(
            "Devices",
            Some("Changes here take effect after restarting restroke."),
        );
        let include = gtk::Entry::new();
        include.set_text(&d.include.join(", "));
        include.set_placeholder_text(Some("all mice"));
        include.set_hexpand(true);
        s.row(
            "Only these",
            &include,
            "names containing any of these (comma separated)",
        );
        let exclude = gtk::Entry::new();
        exclude.set_text(&d.exclude.join(", "));
        s.row("Never these", &exclude, "");
        let allow_virtual = gtk::Entry::new();
        allow_virtual.set_text(&d.allow_virtual.join(", "));
        s.row(
            "Virtual devices",
            &allow_virtual,
            "virtual mice to take over anyway",
        );
        let devices = gtk::Box::new(Orientation::Vertical, 2);
        devices.set_margin_start(12);
        for (node, name, verdict) in scan_devices(c) {
            let row = gtk::Box::new(Orientation::Horizontal, 12);
            let n = label(&name);
            n.set_width_chars(36);
            n.set_xalign(0.0);
            row.append(&n);
            row.append(&dim(&verdict));
            row.append(&dim(&node));
            devices.append(&row);
        }
        s.frame.append(&devices);
        self.content.append(&s.frame);

        // Import.
        let row = gtk::Box::new(Orientation::Horizontal, 8);
        let import = gtk::Button::with_label("Import from easystroke…");
        row.append(&import);
        row.append(&dim("Settings are saved as you change them."));
        self.content.append(&row);
        self.feedback.set_wrap(true);
        self.content.append(&self.feedback);
        drop(m);

        // The form's values; saving writes those that changed since the
        // last save (or since the form was built).
        let read = {
            let (button, start, hold, score) = (button.clone(), start.clone(), hold.clone(), score.clone());
            let (trail_on, color, matched, unmatched) = (
                trail_on.clone(),
                color.clone(),
                matched.clone(),
                unmatched.clone(),
            );
            let (width, scale, fade, show_name, font, font_size) = (
                width.clone(),
                scale.clone(),
                fade.clone(),
                show_name.clone(),
                font.clone(),
                font_size.clone(),
            );
            let (tp_on, fingers, wait, tp_start, tp_hold) = (
                tp_on.clone(),
                fingers.clone(),
                wait.clone(),
                tp_start.clone(),
                tp_hold.clone(),
            );
            let (include, exclude, allow_virtual) = (include.clone(), exclude.clone(), allow_virtual.clone());
            move || Snapshot {
                button: BUTTONS[button.selected() as usize].to_string(),
                start: start.value(),
                hold: hold.value(),
                score: score.value(),
                trail_on: trail_on.is_active(),
                color: hex(&color.rgba()),
                matched: hex(&matched.rgba()),
                unmatched: hex(&unmatched.rgba()),
                width: width.value(),
                scale: scale.value(),
                fade: fade.value(),
                show_name: show_name.is_active(),
                font: font.text().trim().to_string(),
                font_size: font_size.value(),
                tp_on: tp_on.is_active(),
                fingers: fingers.value(),
                wait: wait.value(),
                tp_start: tp_start.value(),
                tp_hold: tp_hold.value(),
                include: include.text().to_string(),
                exclude: exclude.text().to_string(),
                allow_virtual: allow_virtual.text().to_string(),
            }
        };
        let saved = Rc::new(RefCell::new(read()));
        let save: Rc<dyn Fn()> = {
            let tab = self.clone();
            Rc::new(move || {
                let new = read();
                let old = saved.borrow().clone();
                if tab.save(&old, &new) {
                    *saved.borrow_mut() = new;
                }
            })
        };
        let soon = autosave::debounced(&self.pending, {
            let s = save.clone();
            move || s()
        });
        let s = save.clone();
        button.connect_selected_notify(move |_| s());
        for spin in [
            &start, &hold, &score, &width, &scale, &fade, &font_size, &fingers, &wait, &tp_start, &tp_hold,
        ] {
            let soon = soon.clone();
            spin.connect_value_changed(move |_| soon());
        }
        for check in [&trail_on, &show_name, &tp_on] {
            let s = save.clone();
            check.connect_toggled(move |_| s());
        }
        for c in [&color, &matched, &unmatched] {
            let s = save.clone();
            c.connect_rgba_notify(move |_| s());
        }
        for e in [&font, &include, &exclude, &allow_virtual] {
            let s = save.clone();
            autosave::entry(e, &self.pending, move || s());
        }
        let tab = self.clone();
        import.connect_clicked(move |_| tab.import());
    }

    /// Saves typing (and spin button clicks) not saved yet.
    pub fn flush(&self) {
        self.pending.flush();
    }

    fn say(&self, text: &str, error: bool) {
        if error {
            self.feedback.add_css_class("error");
        } else {
            self.feedback.remove_css_class("error");
        }
        self.feedback.set_text(text);
    }

    /// Writes the settings that differ between `old` and `new`; returns
    /// whether `new` is saved now.
    fn save(self: &Rc<Self>, old: &Snapshot, new: &Snapshot) -> bool {
        let changes = old.changes(new);
        if changes.is_empty() {
            return true;
        }
        let keys: Vec<&str> = changes.iter().map(|(_, k, _)| *k).collect();
        let keys = keys.join(", ");
        let res = self
            .model
            .borrow_mut()
            .apply_merging(Some(&format!("settings:{keys}")), |e| {
                for (section, key, v) in changes {
                    e.set_setting(section, key, v)?;
                }
                Ok(())
            });
        match res {
            Ok(()) => {
                let restart = old.tp_on != new.tp_on
                    || old.include != new.include
                    || old.exclude != new.exclude
                    || old.allow_virtual != new.allow_virtual;
                // The form already shows the new values: no rebuild.
                if let Some(cb) = self.gestures.on_change.borrow().as_ref() {
                    cb();
                }
                let what = format!(
                    "Saved {keys}.{}",
                    if restart {
                        " Takes effect after restarting restroke."
                    } else {
                        ""
                    }
                );
                self.saved(&what);
                true
            }
            Err(e) => {
                self.say(&format!("{e:#}"), true);
                false
            }
        }
    }

    /// Shows `what` and, once the daemon has reloaded, whether it did.
    fn saved(&self, what: &str) {
        self.say(what, false);
        let (fb, what) = (self.feedback.clone(), what.to_string());
        reload_daemon(move |note, failed| {
            if fb.text() == what {
                fb.set_text(&format!("{what}{note}"));
                if failed {
                    fb.add_css_class("error");
                }
            }
        });
    }

    fn after_change(self: &Rc<Self>) {
        self.gestures.refresh();
        if let Some(cb) = self.gestures.on_change.borrow().as_ref() {
            cb();
        }
        self.rebuild();
    }

    fn import(self: &Rc<Self>) {
        let Some(window) = self.root.root().and_downcast::<gtk::Window>() else {
            return;
        };
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("easystroke export (JSON)"));
        filter.add_pattern("*.json");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title("Import from easystroke: choose the easystroke-export JSON")
            .filters(&filters)
            .modal(true)
            .build();
        let (tab, win) = (self.clone(), window.clone());
        dialog.open(Some(&window), gio::Cancellable::NONE, move |res| {
            let Ok(file) = res else { return };
            let Some(path) = file.path() else { return };
            tab.confirm_import(&win, path);
        });
        self.say(
            "Choose the JSON written by tools/easystroke-export (see the README, \"Importing from easystroke\").",
            false,
        );
    }

    fn confirm_import(self: &Rc<Self>, window: &gtk::Window, path: PathBuf) {
        let json = match std::fs::read_to_string(&path) {
            Ok(j) => j,
            Err(e) => return self.say(&format!("Can't read {}: {e}", path.display()), true),
        };
        let current = self.model.borrow().text.clone();
        let summary = match restroke::import::preview(&json, &current) {
            Ok((_, s)) => s,
            Err(e) => return self.say(&format!("{e:#}"), true),
        };
        let mut detail = format!(
            "{} group(s), {} app(s), {} gesture(s) and {} override(s) will be added to your config \
             (after a backup); {} gesture(s) will be imported disabled.",
            summary.groups, summary.apps, summary.gestures, summary.overrides, summary.disabled
        );
        for n in &summary.notes {
            detail.push_str(&format!("\n\n{n}"));
        }
        let dialog = gtk::AlertDialog::builder()
            .modal(true)
            .message("Import from easystroke?")
            .detail(detail)
            .buttons(["Cancel", "Import"])
            .cancel_button(0)
            .default_button(1)
            .build();
        let tab = self.clone();
        dialog.choose(Some(window), gio::Cancellable::NONE, move |res| {
            if res != Ok(1) {
                return;
            }
            let res = tab.model.borrow_mut().import_easystroke(&json);
            match res {
                Ok(backup) => {
                    tab.after_change();
                    tab.saved(&format!(
                        "Imported. Backup of the previous config: {}",
                        backup.display()
                    ));
                }
                Err(e) => tab.say(&format!("{e:#}"), true),
            }
        });
    }
}

/// The settings shown in the form, to write only what changed.
#[derive(Clone, PartialEq)]
struct Snapshot {
    button: String,
    start: f64,
    hold: f64,
    score: f64,
    trail_on: bool,
    color: String,
    matched: String,
    unmatched: String,
    width: f64,
    scale: f64,
    fade: f64,
    show_name: bool,
    font: String,
    font_size: f64,
    tp_on: bool,
    fingers: f64,
    wait: f64,
    tp_start: f64,
    tp_hold: f64,
    include: String,
    exclude: String,
    allow_virtual: String,
}

impl Snapshot {
    fn changes(&self, new: &Snapshot) -> Vec<(&'static str, &'static str, Value)> {
        let mut out = Vec::new();
        let close = |a: f64, b: f64| (a - b).abs() < 1e-9;
        macro_rules! num {
            ($field:ident, $section:literal, $key:literal) => {
                if !close(self.$field, new.$field) {
                    out.push(($section, $key, number(new.$field)));
                }
            };
        }
        macro_rules! other {
            ($field:ident, $section:literal, $key:literal, $v:expr) => {
                if self.$field != new.$field {
                    out.push(($section, $key, $v));
                }
            };
        }
        other!(button, "settings", "gesture_button", new.button.as_str().into());
        num!(start, "settings", "start_distance");
        num!(hold, "settings", "hold_timeout_ms");
        num!(score, "settings", "min_score");
        other!(trail_on, "trail", "enabled", new.trail_on.into());
        other!(color, "trail", "color", new.color.as_str().into());
        other!(matched, "trail", "matched_color", new.matched.as_str().into());
        other!(
            unmatched,
            "trail",
            "unmatched_color",
            new.unmatched.as_str().into()
        );
        num!(width, "trail", "width");
        num!(scale, "trail", "scale");
        num!(fade, "trail", "fade_ms");
        other!(show_name, "trail", "show_name", new.show_name.into());
        other!(font, "trail", "font", new.font.as_str().into());
        num!(font_size, "trail", "font_size");
        other!(tp_on, "touchpad", "enabled", new.tp_on.into());
        num!(fingers, "touchpad", "tap_fingers");
        num!(wait, "touchpad", "tap_wait_ms");
        num!(tp_start, "touchpad", "start_distance_mm");
        num!(tp_hold, "touchpad", "hold_timeout_ms");
        other!(include, "devices", "include", list_value(&new.include));
        other!(exclude, "devices", "exclude", list_value(&new.exclude));
        other!(
            allow_virtual,
            "devices",
            "allow_virtual",
            list_value(&new.allow_virtual)
        );
        out
    }
}

/// Mice and touchpads restroke can see, as (node, name, what happens).
fn scan_devices(c: &Config) -> Vec<(String, String, String)> {
    use restroke::devices::{Verdict, classify, event_nodes};
    let mut out = Vec::new();
    let mut denied = 0;
    for node in event_nodes() {
        match evdev::Device::open(&node) {
            Ok(dev) => {
                let what = match classify(&node, &dev, &c.devices) {
                    Verdict::Grab => "used for gestures",
                    Verdict::Touchpad if c.touchpad.enabled => "used for gestures (touchpad)",
                    Verdict::Touchpad => "touchpad (touchpad gestures are off)",
                    Verdict::Filtered => "excluded",
                    Verdict::Virtual | Verdict::NotAMouse => continue,
                };
                out.push((
                    node.display().to_string(),
                    dev.name().unwrap_or("?").to_string(),
                    what.to_string(),
                ));
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => denied += 1,
            Err(_) => {}
        }
    }
    if out.is_empty() {
        out.push((
            String::new(),
            "No mice visible".into(),
            format!("{denied} device(s) not readable: install contrib/70-restroke.rules"),
        ));
    }
    out
}
