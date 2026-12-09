//! Configuration: `~/.config/restroke/config.toml`.
//!
//! The file is meant to be hand-editable; `restroke record` appends to it with
//! `toml_edit`, which keeps comments and formatting intact.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use evdev::KeyCode;
use serde::Deserialize;

use crate::stroke::{self, Stroke};
use crate::touchpad::TouchpadSettings;
use crate::touchpad::tracker::TpConfig;
use crate::trail::{TrailSettings, TrailStyle};
use crate::tracker::TrackerConfig;

/// Number of points strokes are resampled to before storing/matching.
pub const STROKE_POINTS: usize = 48;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    settings: RawSettings,
    #[serde(default)]
    devices: DeviceFilter,
    #[serde(default)]
    touchpad: TouchpadSettings,
    #[serde(default)]
    trail: TrailSettings,
    #[serde(default, rename = "gesture")]
    gestures: Vec<RawGesture>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct RawSettings {
    gesture_button: String,
    start_distance: f64,
    hold_timeout_ms: u64,
    min_score: f64,
}

impl Default for RawSettings {
    fn default() -> Self {
        RawSettings {
            gesture_button: "right".into(),
            start_distance: 24.0,
            hold_timeout_ms: 250,
            min_score: 0.7,
        }
    }
}

/// Which mice to take over. Names are matched as case-insensitive substrings.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct DeviceFilter {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    /// Virtual (uinput) mice are skipped unless their name contains one of
    /// these. restroke's own devices are always skipped.
    pub allow_virtual: Vec<String>,
}

impl DeviceFilter {
    pub fn allows(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        let hit = |list: &[String]| list.iter().any(|s| name.contains(&s.to_lowercase()));
        (self.include.is_empty() || hit(&self.include)) && !hit(&self.exclude)
    }

    pub fn allows_virtual(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.allow_virtual.iter().any(|s| name.contains(&s.to_lowercase()))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGesture {
    name: String,
    app: Option<String>,
    command: Option<String>,
    key: Option<String>,
    button: Option<String>,
    #[serde(default)]
    strokes: Vec<Vec<f64>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Run with `sh -c`.
    Command(String),
    /// Press these keys together (modifiers first), then release.
    Key(Vec<KeyCode>),
    /// Click this mouse button.
    Button(KeyCode),
}

#[derive(Debug)]
pub struct Gesture {
    pub name: String,
    /// Hyprland window class this gesture is limited to (`None` = everywhere).
    pub app: Option<String>,
    pub action: Action,
    pub strokes: Vec<Stroke>,
}

#[derive(Debug)]
pub struct Config {
    pub tracker: TrackerConfig,
    pub min_score: f64,
    pub devices: DeviceFilter,
    pub touchpad: TouchpadSettings,
    /// Validated touchpad tracker settings (also when disabled).
    pub touchpad_tracker: TpConfig,
    pub trail: TrailStyle,
    pub gestures: Vec<Gesture>,
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    base.join("restroke").join("config.toml")
}

impl Config {
    /// Loads the config, creating the default one if the file doesn't exist.
    pub fn load_or_init(path: &Path) -> Result<Config> {
        if !path.exists() {
            write_default(path)?;
            eprintln!("restroke: wrote default config to {}", path.display());
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        Config::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Config> {
        let raw: RawConfig = toml::from_str(text)?;
        let s = raw.settings;
        if !(0.0..=1.0).contains(&s.min_score) {
            bail!("settings.min_score must be between 0 and 1");
        }
        let tracker = TrackerConfig {
            button: parse_button(&s.gesture_button).context("settings.gesture_button")?,
            start_distance: s.start_distance,
            hold_timeout: Duration::from_millis(s.hold_timeout_ms),
        };

        let mut gestures = Vec::new();
        for g in raw.gestures {
            let ctx = || format!("gesture \"{}\"", g.name);
            let action = match (&g.command, &g.key, &g.button) {
                (Some(c), None, None) => Action::Command(c.clone()),
                (None, Some(k), None) => Action::Key(parse_key_combo(k).with_context(ctx)?),
                (None, None, Some(b)) => Action::Button(parse_button(b).with_context(ctx)?),
                _ => bail!("{}: needs exactly one of `command`, `key` or `button`", ctx()),
            };
            let mut strokes = Vec::new();
            for (i, flat) in g.strokes.iter().enumerate() {
                if flat.len() < 4 || flat.len() % 2 != 0 {
                    bail!("{}: stroke {} needs an even number (>= 4) of coordinates", ctx(), i + 1);
                }
                let pts: Vec<(f64, f64)> = flat.chunks(2).map(|c| (c[0], c[1])).collect();
                strokes.push(
                    Stroke::new(&pts)
                        .ok_or_else(|| anyhow!("{}: stroke {} has no length", ctx(), i + 1))?,
                );
            }
            gestures.push(Gesture { name: g.name, app: g.app, action, strokes });
        }
        let touchpad_tracker = raw.touchpad.tp_config().context("[touchpad]")?;
        let trail = raw.trail.style().context("[trail]")?;
        Ok(Config {
            tracker,
            min_score: s.min_score,
            devices: raw.devices,
            touchpad: raw.touchpad,
            touchpad_tracker,
            trail,
            gestures,
        })
    }
}

/// Parses mouse button names such as `right`, `middle`, `side` or `BTN_EXTRA`.
pub fn parse_button(s: &str) -> Result<KeyCode> {
    let lower = s.trim().to_lowercase();
    let name = match lower.as_str() {
        "left" | "1" => "BTN_LEFT",
        "middle" | "2" => "BTN_MIDDLE",
        "right" | "3" => "BTN_RIGHT",
        "side" | "8" => "BTN_SIDE",
        "extra" | "9" => "BTN_EXTRA",
        "forward" => "BTN_FORWARD",
        "back" => "BTN_BACK",
        "task" => "BTN_TASK",
        _ => "",
    };
    let name = if name.is_empty() { s.trim().to_uppercase() } else { name.to_string() };
    match KeyCode::from_str(&name) {
        Ok(k) if name.starts_with("BTN_") => Ok(k),
        _ => bail!(
            "unknown mouse button \"{s}\" (try left, right, middle, side, extra, forward, back)"
        ),
    }
}

/// Parses key combinations such as `alt+left`, `ctrl+shift+t` or `super+KEY_F5`.
///
/// Keys are physical keys (Linux key codes); Hyprland applies your keyboard
/// layout to them, so letters follow the US QWERTY positions.
pub fn parse_key_combo(s: &str) -> Result<Vec<KeyCode>> {
    let mut keys = Vec::new();
    for part in s.split('+').map(str::trim) {
        if part.is_empty() {
            bail!("empty key in \"{s}\"");
        }
        let alias = match part.to_lowercase().as_str() {
            "ctrl" | "control" => "KEY_LEFTCTRL",
            "shift" => "KEY_LEFTSHIFT",
            "alt" => "KEY_LEFTALT",
            "altgr" => "KEY_RIGHTALT",
            "super" | "meta" | "win" | "mod" => "KEY_LEFTMETA",
            "escape" => "KEY_ESC",
            "return" => "KEY_ENTER",
            "del" => "KEY_DELETE",
            "pgup" => "KEY_PAGEUP",
            "pgdn" => "KEY_PAGEDOWN",
            "printscreen" | "print" => "KEY_SYSRQ",
            _ => "",
        };
        let upper = part.to_uppercase();
        let name = if !alias.is_empty() {
            alias.to_string()
        } else if upper.starts_with("KEY_") {
            upper
        } else {
            format!("KEY_{upper}")
        };
        match KeyCode::from_str(&name) {
            Ok(k) if name.starts_with("KEY_") => keys.push(k),
            _ => bail!("unknown key \"{part}\" in \"{s}\""),
        }
    }
    Ok(keys)
}

/// Turns a captured stroke (raw device units) into the compact normalised
/// point list that is stored in the config and used for matching.
pub fn normalise_points(raw: &[(f64, f64)]) -> Option<Vec<(f64, f64)>> {
    let resampled = stroke::resample(raw, STROKE_POINTS);
    let s = Stroke::new(&resampled)?;
    Some(
        s.points()
            .map(|(x, y)| ((x * 1000.0).round() / 1000.0, (y * 1000.0).round() / 1000.0))
            .collect(),
    )
}

#[derive(Debug)]
pub struct Ranked<'a> {
    pub gesture: &'a Gesture,
    pub score: f64,
}

/// Scores every applicable gesture against a stroke, best first.
pub fn rank<'a>(gestures: &'a [Gesture], stroke: &Stroke, app: Option<&str>) -> Vec<Ranked<'a>> {
    let mut ranked: Vec<Ranked> = gestures
        .iter()
        .filter(|g| match (&g.app, app) {
            (None, _) => true,
            (Some(want), Some(have)) => want.eq_ignore_ascii_case(have),
            (Some(_), None) => false,
        })
        .filter_map(|g| {
            let score = g
                .strokes
                .iter()
                .map(|s| Stroke::score(stroke, s))
                .fold(None, |best: Option<f64>, s| Some(best.map_or(s, |b| b.max(s))))?;
            Some(Ranked { gesture: g, score })
        })
        .collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
    ranked
}

/// Picks the gesture to run: app-specific gestures that clear the threshold
/// win over global ones, so an app can override a global shape.
pub fn pick<'a>(ranked: &'a [Ranked<'a>], min_score: f64) -> Option<&'a Ranked<'a>> {
    let ok = |r: &&Ranked| r.score > min_score;
    ranked
        .iter()
        .filter(ok)
        .find(|r| r.gesture.app.is_some())
        .or_else(|| ranked.iter().find(ok))
}

pub const DEFAULT_CONFIG: &str = r##"# restroke configuration — easystroke-style mouse gestures.
#
# Hold the gesture button, draw a shape, release. A short click (or holding
# still for hold_timeout_ms) behaves like a normal click/drag instead.
#
# Add gestures by drawing them:   restroke record "Name" --command "..."
# (the daemon must be running). You can also edit this file by hand; the
# daemon reloads it after `restroke reload`, `restroke record` or SIGHUP.

[settings]
# left | middle | right | side | extra | forward | back (or a BTN_* name)
gesture_button = "right"
# How far (raw mouse units) you must move while holding before it's a gesture.
start_distance = 24
# Holding the button this long without moving = normal press/drag.
hold_timeout_ms = 250
# 0..1; how closely a drawn shape must match (easystroke's default is 0.7).
min_score = 0.7

[devices]
# Only take over mice whose name contains one of these (empty = all mice).
include = []
# Never take over mice whose name contains one of these.
exclude = []
# Virtual mice (e.g. from other remappers) are skipped unless listed here.
allow_virtual = []

[trail]
# Draw the gesture on screen while you draw it; on release it briefly turns
# green (matched) or red (no match) and fades out.
enabled = true
color = "#3daee9"
matched_color = "#4caf50"
unmatched_color = "#e5534b"
width = 4.0        # logical pixels
scale = 1.0        # how large the trail is drawn relative to your movement
fade_ms = 350

[touchpad]
# Touchpad gestures: tap with `tap_fingers` fingers (2 = the right-click tap),
# then touch again within `tap_wait_ms` and draw. A tap on its own still
# clicks, and tap + holding still still drags. Needs
# contrib/71-restroke-touchpad.rules. [devices] include/exclude apply too.
enabled = false
tap_fingers = 2
tap_wait_ms = 200
# How far (mm) the finger must move before it's a gesture.
start_distance_mm = 3.0
# Holding the finger still this long after the tap = normal tap-and-drag.
hold_timeout_ms = 250

# Each gesture has a name, exactly one action, optionally an `app` (Hyprland
# window class, case-insensitive) and one or more strokes. A stroke is a flat
# list x1, y1, x2, y2, ... (y points down); its size and position don't matter.
#
# Actions:
#   command = "shell command"         run with sh -c
#   key     = "ctrl+shift+t"          press a key combination
#   button  = "middle"                click a mouse button

[[gesture]]
name = "Swipe left"
command = "notify-send restroke 'swipe left'"
strokes = [[1, 0.5, 0, 0.5]]

[[gesture]]
name = "Swipe right"
command = "notify-send restroke 'swipe right'"
strokes = [[0, 0.5, 1, 0.5]]

[[gesture]]
name = "Swipe up"
command = "notify-send restroke 'swipe up'"
strokes = [[0.5, 1, 0.5, 0]]

[[gesture]]
name = "Swipe down"
command = "notify-send restroke 'swipe down'"
strokes = [[0.5, 0, 0.5, 1]]
"##;

pub fn write_default(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(path, DEFAULT_CONFIG).with_context(|| format!("writing {}", path.display()))
}

/// Adds a recorded stroke to the config file, creating the gesture if needed.
/// Returns `true` if a new gesture was created.
pub fn add_stroke(
    path: &Path,
    name: &str,
    action: Option<(&str, &str)>,
    app: Option<&str>,
    points: &[(f64, f64)],
) -> Result<bool> {
    use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, value};

    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut doc: DocumentMut = text.parse().context("parsing config for editing")?;

    let mut flat = Array::new();
    for &(x, y) in points {
        flat.push(x);
        flat.push(y);
    }

    if !doc.contains_key("gesture") {
        doc.insert("gesture", Item::ArrayOfTables(ArrayOfTables::new()));
    }
    let gestures = doc["gesture"]
        .as_array_of_tables_mut()
        .ok_or_else(|| anyhow!("`gesture` must be an array of tables ([[gesture]])"))?;

    let same = |t: &Table| {
        t.get("name").and_then(|v| v.as_str()) == Some(name)
            && t.get("app").and_then(|v| v.as_str()) == app
    };
    let existing = gestures.iter().position(same);
    if let Some(idx) = existing {
        if action.is_some() {
            bail!("gesture \"{name}\" already exists; leave out the action to add another stroke to it");
        }
        let table = gestures.get_mut(idx).expect("index from position()");
        let strokes = table
            .entry("strokes")
            .or_insert(value(Array::new()))
            .as_array_mut()
            .ok_or_else(|| anyhow!("gesture \"{name}\": `strokes` must be an array"))?;
        strokes.push(flat);
        format_strokes(strokes);
        std::fs::write(path, doc.to_string())
            .with_context(|| format!("writing {}", path.display()))?;
        return Ok(false);
    }

    let Some((kind, what)) = action else {
        bail!("no gesture named \"{name}\" yet; give an action (--command, --key or --button)");
    };
    let mut table = Table::new();
    table.insert("name", value(name));
    if let Some(app) = app {
        table.insert("app", value(app));
    }
    table.insert(kind, value(what));
    let mut strokes = Array::new();
    strokes.push(flat);
    format_strokes(&mut strokes);
    table.insert("strokes", value(strokes));
    gestures.push(table);

    std::fs::write(path, doc.to_string()).with_context(|| format!("writing {}", path.display()))?;
    Ok(true)
}

/// One stroke per line (wrapped every 8 points), so recorded gestures stay
/// readable.
fn format_strokes(strokes: &mut toml_edit::Array) {
    for v in strokes.iter_mut() {
        if let Some(inner) = v.as_array_mut() {
            for (i, x) in inner.iter_mut().enumerate() {
                let prefix = match i {
                    0 => "",
                    i if i % 16 == 0 => "\n        ",
                    _ => " ",
                };
                x.decor_mut().set_prefix(prefix);
                x.decor_mut().set_suffix("");
            }
            inner.set_trailing("");
            inner.set_trailing_comma(false);
        }
        v.decor_mut().set_prefix("\n    ");
        v.decor_mut().set_suffix("");
    }
    strokes.set_trailing("\n");
    strokes.set_trailing_comma(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_parses() {
        let c = Config::parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(c.tracker.button, KeyCode::BTN_RIGHT);
        assert_eq!(c.gestures.len(), 4);
        assert!(c.gestures.iter().all(|g| g.strokes.len() == 1));
    }

    #[test]
    fn empty_config_uses_defaults() {
        let c = Config::parse("").unwrap();
        assert_eq!(c.tracker.hold_timeout, Duration::from_millis(250));
        assert_eq!(c.min_score, 0.7);
    }

    #[test]
    fn key_combos() {
        assert_eq!(
            parse_key_combo("alt+left").unwrap(),
            vec![KeyCode::KEY_LEFTALT, KeyCode::KEY_LEFT]
        );
        assert_eq!(
            parse_key_combo("Ctrl + Shift + T").unwrap(),
            vec![KeyCode::KEY_LEFTCTRL, KeyCode::KEY_LEFTSHIFT, KeyCode::KEY_T]
        );
        assert_eq!(parse_key_combo("super+KEY_F5").unwrap(), vec![KeyCode::KEY_LEFTMETA, KeyCode::KEY_F5]);
        assert!(parse_key_combo("ctrl+nope").is_err());
        assert!(parse_key_combo("ctrl+").is_err());
        assert!(parse_key_combo("btn_left").is_err());
    }

    #[test]
    fn buttons() {
        assert_eq!(parse_button("Side").unwrap(), KeyCode::BTN_SIDE);
        assert_eq!(parse_button("BTN_EXTRA").unwrap(), KeyCode::BTN_EXTRA);
        assert!(parse_button("KEY_A").is_err());
        assert!(parse_button("wheel").is_err());
    }

    #[test]
    fn gesture_needs_exactly_one_action() {
        let two = "[[gesture]]\nname='x'\ncommand='a'\nkey='b'\nstrokes=[[0,0,1,1]]";
        assert!(Config::parse(two).is_err());
        let none = "[[gesture]]\nname='x'\nstrokes=[[0,0,1,1]]";
        assert!(Config::parse(none).is_err());
        let odd = "[[gesture]]\nname='x'\ncommand='a'\nstrokes=[[0,0,1]]";
        assert!(Config::parse(odd).is_err());
    }

    #[test]
    fn device_filter() {
        let f = DeviceFilter { exclude: vec!["keychron".into()], ..Default::default() };
        assert!(f.allows("Logitech USB Laser Mouse"));
        assert!(!f.allows("Keychron Keychron V4 Mouse"));
        let f = DeviceFilter { include: vec!["logitech".into()], ..Default::default() };
        assert!(!f.allows("Some Other Mouse"));
    }

    /// A wobbly hand-drawn horizontal line, in raw device units.
    fn wobbly_right() -> Vec<(f64, f64)> {
        (0..120).map(|i| (i as f64 * 4.0, (i as f64 / 7.0).sin() * 6.0 + (i % 3) as f64)).collect()
    }

    #[test]
    fn default_swipes_recognise_a_wobbly_line() {
        let c = Config::parse(DEFAULT_CONFIG).unwrap();
        let pts = normalise_points(&wobbly_right()).unwrap();
        let s = Stroke::new(&pts).unwrap();
        let ranked = rank(&c.gestures, &s, None);
        let best = pick(&ranked, c.min_score).expect("should match");
        assert_eq!(best.gesture.name, "Swipe right");
        assert!(ranked.iter().filter(|r| r.score > c.min_score).count() == 1);
    }

    #[test]
    fn app_specific_gesture_wins() {
        let text = format!(
            "{DEFAULT_CONFIG}\n[[gesture]]\nname='Firefox back'\napp='firefox'\nkey='alt+left'\nstrokes=[[0,0.5,1,0.5]]\n"
        );
        let c = Config::parse(&text).unwrap();
        let s = Stroke::new(&normalise_points(&wobbly_right()).unwrap()).unwrap();
        let ranked = rank(&c.gestures, &s, Some("Firefox"));
        assert_eq!(pick(&ranked, 0.7).unwrap().gesture.name, "Firefox back");
        let ranked = rank(&c.gestures, &s, Some("kitty"));
        assert_eq!(pick(&ranked, 0.7).unwrap().gesture.name, "Swipe right");
    }

    #[test]
    fn add_stroke_round_trip() {
        let dir = std::env::temp_dir().join(format!("restroke-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        write_default(&path).unwrap();
        let pts = normalise_points(&wobbly_right()).unwrap();

        assert!(add_stroke(&path, "Back", Some(("key", "alt+left")), None, &pts).unwrap());
        assert!(!add_stroke(&path, "Back", None, None, &pts).unwrap());
        assert!(add_stroke(&path, "Back", Some(("key", "alt+left")), None, &pts).is_err());
        assert!(add_stroke(&path, "Nope", None, None, &pts).is_err());

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# restroke configuration"), "comments kept");
        if std::env::var_os("SHOW_CONFIG").is_some() {
            println!("{text}");
        }
        let c = Config::parse(&text).unwrap();
        let back = c.gestures.iter().find(|g| g.name == "Back").unwrap();
        assert_eq!(back.strokes.len(), 2);
        assert_eq!(back.action, Action::Key(vec![KeyCode::KEY_LEFTALT, KeyCode::KEY_LEFT]));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
