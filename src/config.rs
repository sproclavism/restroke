//! Configuration: `~/.config/restroke/config.toml`.
//!
//! The file is meant to be hand-editable; `restroke record` appends to it with
//! `toml_edit`, which keeps comments and formatting intact.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use evdev::KeyCode;
use serde::Deserialize;

use crate::scopes::{Policy, Scope, ScopeId, ScopeKind, Scopes, Window, WindowMatch};
use crate::stroke::{self, Stroke};
use crate::touchpad::TouchpadSettings;
use crate::touchpad::tracker::TpConfig;
use crate::tracker::TrackerConfig;
use crate::trail::{TrailSettings, TrailStyle};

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
    #[serde(default, rename = "group")]
    groups: Vec<RawGroup>,
    #[serde(default, rename = "app")]
    apps: Vec<RawApp>,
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
        self.allow_virtual
            .iter()
            .any(|s| name.contains(&s.to_lowercase()))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGroup {
    name: String,
    /// Enclosing group, if any.
    parent: Option<String>,
    gestures: Option<bool>,
    gesture_button: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawApp {
    name: String,
    /// The group this app belongs to, if any.
    group: Option<String>,
    #[serde(rename = "match")]
    matches: OneOrMany<RawMatch>,
    gestures: Option<bool>,
    gesture_button: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum OneOrMany<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> OneOrMany<T> {
    fn into_vec(self) -> Vec<T> {
        match self {
            OneOrMany::One(t) => vec![t],
            OneOrMany::Many(v) => v,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMatch {
    class: Option<String>,
    title: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAction {
    command: Option<String>,
    key: Option<String>,
    keys: Option<Vec<String>>,
    button: Option<String>,
}

impl RawAction {
    fn parse(&self) -> Result<Option<Action>> {
        Ok(match (&self.command, &self.key, &self.keys, &self.button) {
            (None, None, None, None) => None,
            (Some(c), None, None, None) => Some(Action::Command(c.clone())),
            (None, Some(k), None, None) => Some(Action::Key(parse_key_combo(k)?)),
            (None, None, Some(ks), None) => {
                if ks.is_empty() {
                    bail!("`keys` needs at least one key combination");
                }
                Some(Action::Keys(
                    ks.iter().map(|k| parse_key_combo(k)).collect::<Result<_>>()?,
                ))
            }
            (None, None, None, Some(b)) => Some(Action::Button(parse_button(b)?)),
            _ => bail!("only one of `command`, `key`, `keys` or `button` is allowed"),
        })
    }
}

/// An override is either a different action or `"off"`.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum RawOverride {
    Word(String),
    Action(RawAction),
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawGesture {
    name: String,
    /// Group or app this gesture belongs to (none: everywhere).
    #[serde(rename = "in")]
    scope: Option<String>,
    #[serde(default = "yes")]
    enabled: bool,
    command: Option<String>,
    key: Option<String>,
    keys: Option<Vec<String>>,
    button: Option<String>,
    #[serde(default, rename = "override")]
    overrides: BTreeMap<String, RawOverride>,
    #[serde(default)]
    strokes: Vec<Vec<f64>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Run with `sh -c`.
    Command(String),
    /// Press these keys together (modifiers first), then release.
    Key(Vec<KeyCode>),
    /// Several key combinations, one after the other.
    Keys(Vec<Vec<KeyCode>>),
    /// Click this mouse button.
    Button(KeyCode),
}

impl Action {
    /// Short description for listings and `restroke test`.
    pub fn describe(&self) -> String {
        let combo = |k: &[KeyCode]| {
            k.iter()
                .map(|k| match *k {
                    KeyCode::KEY_LEFTCTRL => "ctrl".to_string(),
                    KeyCode::KEY_LEFTSHIFT => "shift".to_string(),
                    KeyCode::KEY_LEFTALT => "alt".to_string(),
                    KeyCode::KEY_LEFTMETA => "super".to_string(),
                    KeyCode::KEY_RIGHTALT => "altgr".to_string(),
                    k => format!("{k:?}").trim_start_matches("KEY_").to_lowercase(),
                })
                .collect::<Vec<_>>()
                .join("+")
        };
        match self {
            Action::Command(c) => format!("command: {c}"),
            Action::Key(k) => format!("key: {}", combo(k)),
            Action::Keys(ks) => format!(
                "keys: {}",
                ks.iter().map(|k| combo(k)).collect::<Vec<_>>().join(", ")
            ),
            Action::Button(b) => format!(
                "button: {}",
                format!("{b:?}").trim_start_matches("BTN_").to_lowercase()
            ),
        }
    }
}

#[derive(Debug)]
pub struct Gesture {
    pub name: String,
    /// Group/app the gesture belongs to (`None` = everywhere).
    pub scope: Option<ScopeId>,
    pub enabled: bool,
    /// `None` only for disabled gestures.
    pub action: Option<Action>,
    /// Per group/app: a different action, or `None` = off there.
    pub overrides: Vec<(ScopeId, Option<Action>)>,
    pub strokes: Vec<Stroke>,
}

impl Gesture {
    /// The action this gesture has for a window with this scope chain, or
    /// `None` if the gesture doesn't apply there.
    pub fn action_in(&self, chain: &[ScopeId]) -> Option<&Action> {
        if !self.enabled {
            return None;
        }
        let own = match self.scope {
            None => chain.len(),
            Some(s) => chain.iter().position(|&c| c == s)?,
        };
        // The most specific override below the gesture's own scope wins.
        for sid in &chain[..own] {
            if let Some((_, ov)) = self.overrides.iter().find(|(o, _)| o == sid) {
                return ov.as_ref();
            }
        }
        self.action.as_ref()
    }

    /// How specific the gesture is for this chain (global = 0).
    fn specificity(&self, chain: &[ScopeId]) -> usize {
        match self.scope {
            None => 0,
            Some(s) => chain.len() - chain.iter().position(|&c| c == s).unwrap_or(chain.len()),
        }
    }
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
    pub scopes: Scopes,
    pub gestures: Vec<Gesture>,
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    base.join("restroke").join("config.toml")
}

fn strokes_from(flat: &[Vec<f64>], ctx: &dyn Fn() -> String) -> Result<Vec<Stroke>> {
    let mut strokes = Vec::new();
    for (i, flat) in flat.iter().enumerate() {
        if flat.len() < 4 || flat.len() % 2 != 0 {
            bail!(
                "{}: stroke {} needs an even number (>= 4) of coordinates",
                ctx(),
                i + 1
            );
        }
        let pts: Vec<(f64, f64)> = flat.chunks(2).map(|c| (c[0], c[1])).collect();
        strokes.push(Stroke::new(&pts).ok_or_else(|| anyhow!("{}: stroke {} has no length", ctx(), i + 1))?);
    }
    Ok(strokes)
}

impl Config {
    /// Loads the config, creating the default one if the file doesn't exist.
    pub fn load_or_init(path: &Path) -> Result<Config> {
        if !path.exists() {
            write_default(path)?;
            eprintln!("restroke: wrote default config to {}", path.display());
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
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
            enabled: true,
        };

        // Groups and apps share one namespace; parents are linked afterwards
        // so they can appear in any order.
        let mut scopes = Scopes::default();
        let mut links = Vec::new();
        let button = |b: &Option<String>, what: &str| -> Result<Option<KeyCode>> {
            b.as_deref()
                .map(parse_button)
                .transpose()
                .with_context(|| format!("{what}: gesture_button"))
        };
        for g in &raw.groups {
            let what = format!("group \"{}\"", g.name);
            let id = scopes.add(Scope {
                name: g.name.clone(),
                parent: None,
                kind: ScopeKind::Group,
                gestures: g.gestures,
                gesture_button: button(&g.gesture_button, &what)?,
            })?;
            if let Some(p) = &g.parent {
                links.push((id, p.clone(), what));
            }
        }
        for a in raw.apps {
            let what = format!("app \"{}\"", a.name);
            let matches = a
                .matches
                .into_vec()
                .into_iter()
                .map(|m| WindowMatch::new(m.class.as_deref(), m.title.as_deref()))
                .collect::<Result<Vec<_>>>()
                .with_context(|| format!("{what}: match"))?;
            if matches.is_empty() {
                bail!("{what}: `match` needs at least one entry");
            }
            let id = scopes.add(Scope {
                name: a.name.clone(),
                parent: None,
                kind: ScopeKind::App(matches),
                gestures: a.gestures,
                gesture_button: button(&a.gesture_button, &what)?,
            })?;
            if let Some(p) = a.group {
                links.push((id, p, what));
            }
        }
        for (id, parent, what) in links {
            let pid = scopes
                .find(&parent)
                .ok_or_else(|| anyhow!("{what}: no group called \"{parent}\""))?;
            if matches!(scopes.get(pid).kind, ScopeKind::App(_)) {
                bail!("{what}: \"{parent}\" is an app; only groups can contain other groups and apps");
            }
            scopes.set_parent(id, pid).with_context(|| what.clone())?;
        }

        let mut gestures = Vec::new();
        for g in raw.gestures {
            let ctx = || format!("gesture \"{}\"", g.name);
            let scope = match &g.scope {
                None => None,
                Some(name) => Some(
                    scopes
                        .find(name)
                        .ok_or_else(|| anyhow!("{}: no group or app called \"{name}\"", ctx()))?,
                ),
            };
            let raw_action = RawAction {
                command: g.command,
                key: g.key,
                keys: g.keys,
                button: g.button,
            };
            let action = raw_action.parse().with_context(ctx)?;
            if action.is_none() && g.enabled {
                bail!(
                    "{}: needs an action (`command`, `key`, `keys` or `button`)",
                    ctx()
                );
            }
            let mut overrides = Vec::new();
            for (name, ov) in &g.overrides {
                let what = || format!("{}: override for \"{name}\"", ctx());
                let sid = scopes
                    .find(name)
                    .ok_or_else(|| anyhow!("{}: no group or app with that name", what()))?;
                if let Some(own) = scope
                    && (sid == own || !scopes.is_within(sid, own))
                {
                    bail!("{}: must be a group/app inside \"{}\"", what(), scopes.name(own));
                }
                let action = match ov {
                    RawOverride::Word(w) if w == "off" => None,
                    RawOverride::Word(w) => bail!("{}: expected \"off\" or an action, got \"{w}\"", what()),
                    RawOverride::Action(a) => Some(
                        a.parse()
                            .with_context(what)?
                            .ok_or_else(|| anyhow!("{}: needs an action", what()))?,
                    ),
                };
                overrides.push((sid, action));
            }
            let strokes = strokes_from(&g.strokes, &ctx)?;
            gestures.push(Gesture {
                name: g.name,
                scope,
                enabled: g.enabled,
                action,
                overrides,
                strokes,
            });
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
            scopes,
            gestures,
        })
    }

    /// App settings (gestures on/off, gesture button) for a window.
    pub fn policy(&self, window: &Window) -> Policy {
        self.scopes.policy(&self.scopes.chain(window))
    }

    /// Mouse tracker settings with a window's app settings applied.
    pub fn tracker_for(&self, policy: Policy) -> TrackerConfig {
        TrackerConfig {
            button: policy.button.unwrap_or(self.tracker.button),
            enabled: policy.enabled,
            ..self.tracker.clone()
        }
    }

    /// Touchpad tracker settings with a window's app settings applied.
    pub fn touchpad_for(&self, policy: Policy) -> TpConfig {
        TpConfig {
            enabled: policy.enabled,
            ..self.touchpad_tracker.clone()
        }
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
    let name = if name.is_empty() {
        s.trim().to_uppercase()
    } else {
        name.to_string()
    };
    match KeyCode::from_str(&name) {
        Ok(k) if name.starts_with("BTN_") => Ok(k),
        _ => bail!("unknown mouse button \"{s}\" (try left, right, middle, side, extra, forward, back)"),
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
    pub action: &'a Action,
    pub score: f64,
    specificity: usize,
}

/// Scores every gesture that applies to a window (given its scope chain)
/// against a stroke: best score first; on equal scores the more specific
/// gesture (app before group before global) comes first.
pub fn rank<'a>(gestures: &'a [Gesture], stroke: &Stroke, chain: &[ScopeId]) -> Vec<Ranked<'a>> {
    let mut ranked: Vec<Ranked> = gestures
        .iter()
        .filter_map(|g| {
            let action = g.action_in(chain)?;
            let score = g
                .strokes
                .iter()
                .map(|s| Stroke::score(stroke, s))
                .fold(None, |best: Option<f64>, s| Some(best.map_or(s, |b| b.max(s))))?;
            Some(Ranked {
                gesture: g,
                action,
                score,
                specificity: g.specificity(chain),
            })
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(b.specificity.cmp(&a.specificity))
    });
    ranked
}

/// The gesture to run: the best match above the threshold.
pub fn pick<'a>(ranked: &'a [Ranked<'a>], min_score: f64) -> Option<&'a Ranked<'a>> {
    ranked.first().filter(|r| r.score > min_score)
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
show_name = true   # the matched gesture's name next to the trail
font = ""          # font file or fontconfig pattern; "" = bold sans-serif
font_size = 15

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

# ---------------------------------------------------------------------------
# Window targeting (Hyprland): gestures can be global, or belong to a group
# or an app, and change their action per group/app. Examples:
#
# [[group]]
# name = "Browsers"
#
# [[app]]
# name = "Zen"
# group = "Browsers"
# match = { class = "zen" }               # window class (whole class, regex)
#
# [[app]]
# name = "YouTube"
# group = "Browsers"
# match = { class = "zen", title = "YouTube" }   # title: anywhere in the title
#
# [[app]]
# name = "Blender"
# match = [{ class = "blender" }, { class = "Blender" }]   # alternatives
# gestures = false                        # restroke stays out of the way here
#                                         # (or: gesture_button = "middle")
#
# Gestures: one action, optionally `in = "<group or app>"` (default: global)
# and per group/app overrides:
#
# [[gesture]]
# name = "Next"
# key = "ctrl+tab"
# strokes = [[0, 0.5, 1, 0.5]]
# override = { YouTube = { key = "shift+n" }, Blender = "off" }
#
# Actions:
#   command = "shell command"             run with sh -c
#   key     = "ctrl+shift+t"              press a key combination
#   keys    = ["ctrl+l", "f6", "enter"]   several, one after the other
#   button  = "middle"                    click a mouse button
# `enabled = false` keeps a gesture without using it.
# ---------------------------------------------------------------------------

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

/// What `add_stroke` did.
#[derive(Debug, PartialEq)]
pub struct Added {
    /// A new gesture was created (otherwise a stroke was added to one).
    pub new_gesture: bool,
    /// An `[[app]]` was created for the given scope name.
    pub new_app: bool,
}

/// Adds a recorded stroke to the config file, creating the gesture if needed.
/// `scope` is a group or app name; if no such group/app exists, an app
/// matching that window class is created.
pub fn add_stroke(
    path: &Path,
    name: &str,
    action: Option<(&str, toml_edit::Value)>,
    scope: Option<&str>,
    points: &[(f64, f64)],
) -> Result<Added> {
    use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, value};

    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let config = Config::parse(&text)?;
    let mut doc: DocumentMut = text.parse().context("parsing config for editing")?;

    let mut flat = Array::new();
    for &(x, y) in points {
        flat.push(x);
        flat.push(y);
    }

    // Unknown group/app: create an app for that window class.
    let mut new_app = false;
    let scope = match scope {
        Some(s) => match config.scopes.find(s) {
            Some(id) => Some(config.scopes.name(id).to_string()),
            None => {
                if !doc.contains_key("app") {
                    doc.insert("app", Item::ArrayOfTables(ArrayOfTables::new()));
                }
                let mut app = Table::new();
                app.insert("name", value(s));
                let mut m = InlineTable::new();
                m.insert("class", regex::escape(s).into());
                app.insert("match", value(m));
                doc["app"]
                    .as_array_of_tables_mut()
                    .expect("just inserted")
                    .push(app);
                new_app = true;
                Some(s.to_string())
            }
        },
        None => None,
    };

    if !doc.contains_key("gesture") {
        doc.insert("gesture", Item::ArrayOfTables(ArrayOfTables::new()));
    }
    let gestures = doc["gesture"]
        .as_array_of_tables_mut()
        .ok_or_else(|| anyhow!("`gesture` must be an array of tables ([[gesture]])"))?;

    let same = |t: &Table| {
        t.get("name").and_then(|v| v.as_str()) == Some(name)
            && t.get("in").and_then(|v| v.as_str()).map(str::to_lowercase)
                == scope.as_deref().map(str::to_lowercase)
    };
    let existing = gestures.iter().position(same);
    let new_gesture = match existing {
        Some(idx) => {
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
            false
        }
        None => {
            let Some((kind, what)) = action else {
                bail!(
                    "no gesture named \"{name}\" yet; give an action (--command, --key, --keys or --button)"
                );
            };
            let mut table = Table::new();
            table.insert("name", value(name));
            if let Some(scope) = &scope {
                table.insert("in", value(scope.as_str()));
            }
            table.insert(kind, value(what));
            let mut strokes = Array::new();
            strokes.push(flat);
            format_strokes(&mut strokes);
            table.insert("strokes", value(strokes));
            gestures.push(table);
            true
        }
    };

    let out = doc.to_string();
    Config::parse(&out).context("the updated config would be invalid; nothing was written")?;
    std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))?;
    Ok(Added { new_gesture, new_app })
}

/// One stroke per line (wrapped every 8 points), so recorded gestures stay
/// readable.
pub fn format_strokes(strokes: &mut toml_edit::Array) {
    if strokes.is_empty() {
        strokes.set_trailing("");
        strokes.set_trailing_comma(false);
        return;
    }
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

    fn win(class: &str, title: &str) -> Window {
        Window {
            class: class.into(),
            title: title.into(),
        }
    }

    #[test]
    fn default_config_parses() {
        let c = Config::parse(DEFAULT_CONFIG).unwrap();
        assert_eq!(c.tracker.button, KeyCode::BTN_RIGHT);
        assert_eq!(c.gestures.len(), 4);
        assert!(c.gestures.iter().all(|g| g.strokes.len() == 1));
    }

    #[test]
    fn commented_examples_in_default_config_parse() {
        // The window targeting examples are commented out; uncommented they
        // must be valid too.
        let text: String = DEFAULT_CONFIG
            .lines()
            .map(|l| {
                let t = l.trim_start_matches("# ");
                let is_example = t.starts_with('[')
                    || t.starts_with("name = ")
                    || t.starts_with("group = ")
                    || t.starts_with("match = ")
                    || t.starts_with("gestures = ")
                    || t.starts_with("key = ")
                    || t.starts_with("strokes = ")
                    || t.starts_with("override = ");
                if l.starts_with("# ") && is_example {
                    t.to_string()
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let c = Config::parse(&text).unwrap();
        assert_eq!(c.scopes.iter().count(), 4);
        assert_eq!(c.gestures.len(), 5);
    }

    #[test]
    fn empty_config_uses_defaults() {
        let c = Config::parse("").unwrap();
        assert_eq!(c.tracker.hold_timeout, Duration::from_millis(250));
        assert_eq!(c.min_score, 0.7);
        assert!(c.tracker.enabled);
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
        assert_eq!(
            parse_key_combo("super+KEY_F5").unwrap(),
            vec![KeyCode::KEY_LEFTMETA, KeyCode::KEY_F5]
        );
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
    fn gesture_actions() {
        let two = "[[gesture]]\nname='x'\ncommand='a'\nkey='b'\nstrokes=[[0,0,1,1]]";
        assert!(Config::parse(two).is_err());
        let none = "[[gesture]]\nname='x'\nstrokes=[[0,0,1,1]]";
        assert!(Config::parse(none).is_err());
        let disabled = "[[gesture]]\nname='x'\nenabled=false\nstrokes=[[0,0,1,1]]";
        assert!(Config::parse(disabled).is_ok());
        let odd = "[[gesture]]\nname='x'\ncommand='a'\nstrokes=[[0,0,1]]";
        assert!(Config::parse(odd).is_err());
        let seq = "[[gesture]]\nname='x'\nkeys=['ctrl+l', 'f6']\nstrokes=[[0,0,1,1]]";
        let c = Config::parse(seq).unwrap();
        assert_eq!(
            c.gestures[0].action,
            Some(Action::Keys(vec![
                vec![KeyCode::KEY_LEFTCTRL, KeyCode::KEY_L],
                vec![KeyCode::KEY_F6]
            ]))
        );
        assert_eq!(
            c.gestures[0].action.as_ref().unwrap().describe(),
            "keys: ctrl+l, f6"
        );
    }

    #[test]
    fn device_filter() {
        let f = DeviceFilter {
            exclude: vec!["keychron".into()],
            ..Default::default()
        };
        assert!(f.allows("Logitech USB Laser Mouse"));
        assert!(!f.allows("Keychron Keychron V4 Mouse"));
        let f = DeviceFilter {
            include: vec!["logitech".into()],
            ..Default::default()
        };
        assert!(!f.allows("Some Other Mouse"));
    }

    /// A wobbly hand-drawn horizontal line, in raw device units.
    fn wobbly_right() -> Vec<(f64, f64)> {
        (0..120)
            .map(|i| (i as f64 * 4.0, (i as f64 / 7.0).sin() * 6.0 + (i % 3) as f64))
            .collect()
    }

    fn right_stroke() -> Stroke {
        Stroke::new(&normalise_points(&wobbly_right()).unwrap()).unwrap()
    }

    #[test]
    fn default_swipes_recognise_a_wobbly_line() {
        let c = Config::parse(DEFAULT_CONFIG).unwrap();
        let ranked = rank(&c.gestures, &right_stroke(), &[]);
        let best = pick(&ranked, c.min_score).expect("should match");
        assert_eq!(best.gesture.name, "Swipe right");
        assert!(ranked.iter().filter(|r| r.score > c.min_score).count() == 1);
    }

    const TREE: &str = r#"
[[group]]
name = "Browsers"

[[group]]
name = "Video sites"
parent = "Browsers"

[[app]]
name = "Zen"
group = "Browsers"
match = { class = "zen" }

[[app]]
name = "YouTube"
group = "Video sites"
match = { class = "zen", title = "YouTube" }

[[app]]
name = "Blender"
match = [{ class = "blender" }]
gestures = false

[[app]]
name = "Okular"
match = { class = "org.kde.okular" }
gesture_button = "middle"

[[gesture]]
name = "Next"
key = "ctrl+tab"
strokes = [[0, 0.5, 1, 0.5]]
override = { Browsers = { key = "ctrl+pagedown" }, YouTube = { keys = ["shift+n"] }, Okular = "off" }

[[gesture]]
name = "Reload"
in = "Browsers"
key = "f5"
strokes = [[0.5, 0, 0.5, 1]]
override = { "Video sites" = "off" }

[[gesture]]
name = "Old"
enabled = false
strokes = [[1, 0, 0, 1]]
"#;

    fn action_of(c: &Config, gesture: &str, w: &Window) -> Option<String> {
        let chain = c.scopes.chain(w);
        let g = c.gestures.iter().find(|g| g.name == gesture).unwrap();
        g.action_in(&chain).map(|a| a.describe())
    }

    #[test]
    fn overrides_follow_the_tree() {
        let c = Config::parse(TREE).unwrap();
        let kitty = win("kitty", "~");
        let zen = win("zen", "News");
        let yt = win("zen", "Cats - YouTube");
        let okular = win("org.kde.okular", "x.pdf");
        assert_eq!(action_of(&c, "Next", &kitty).as_deref(), Some("key: ctrl+tab"));
        assert_eq!(action_of(&c, "Next", &zen).as_deref(), Some("key: ctrl+pagedown"));
        assert_eq!(action_of(&c, "Next", &yt).as_deref(), Some("keys: shift+n"));
        assert_eq!(action_of(&c, "Next", &okular), None);
        // Gestures that belong to a group only exist there, minus overrides.
        assert_eq!(action_of(&c, "Reload", &kitty), None);
        assert_eq!(action_of(&c, "Reload", &zen).as_deref(), Some("key: f5"));
        assert_eq!(action_of(&c, "Reload", &yt), None);
        assert_eq!(action_of(&c, "Old", &kitty), None);
    }

    #[test]
    fn app_settings() {
        let c = Config::parse(TREE).unwrap();
        let p = c.policy(&win("blender", ""));
        assert!(!c.tracker_for(p).enabled);
        assert!(!c.touchpad_for(p).enabled);
        let p = c.policy(&win("org.kde.okular", ""));
        assert_eq!(c.tracker_for(p).button, KeyCode::BTN_MIDDLE);
        let p = c.policy(&win("kitty", ""));
        assert_eq!(c.tracker_for(p), c.tracker);
    }

    #[test]
    fn invalid_trees_are_rejected() {
        let bad_parent = "[[group]]\nname='a'\nparent='nope'";
        assert!(Config::parse(bad_parent).is_err());
        let app_as_parent =
            "[[app]]\nname='a'\nmatch={class='a'}\n[[app]]\nname='b'\ngroup='a'\nmatch={class='b'}";
        assert!(Config::parse(app_as_parent).is_err());
        let dup = "[[group]]\nname='a'\n[[app]]\nname='A'\nmatch={class='a'}";
        assert!(Config::parse(dup).is_err());
        let bad_in = "[[gesture]]\nname='x'\nin='nope'\nkey='a'\nstrokes=[[0,0,1,1]]";
        assert!(Config::parse(bad_in).is_err());
        // An override must be inside the gesture's own group/app.
        let outside = format!(
            "{TREE}\n[[gesture]]\nname='y'\nin='Zen'\nkey='a'\nstrokes=[[0,0,1,1]]\noverride={{ Browsers='off' }}"
        );
        assert!(Config::parse(&outside).is_err());
        let bad_word = "[[gesture]]\nname='x'\nkey='a'\nstrokes=[[0,0,1,1]]\noverride={ a='of' }";
        assert!(Config::parse(&format!("[[group]]\nname='a'\n{bad_word}")).is_err());
        let bad_regex = "[[app]]\nname='a'\nmatch={class='('}";
        assert!(Config::parse(bad_regex).is_err());
    }

    #[test]
    fn more_specific_gesture_wins_ties_and_overrides_apply_when_ranking() {
        let text =
            format!("{TREE}\n[[gesture]]\nname='Zen right'\nin='Zen'\nkey='a'\nstrokes=[[0, 0.5, 1, 0.5]]\n");
        let c = Config::parse(&text).unwrap();
        let chain = c.scopes.chain(&win("zen", "News"));
        let ranked = rank(&c.gestures, &right_stroke(), &chain);
        let best = pick(&ranked, c.min_score).unwrap();
        assert_eq!(best.gesture.name, "Zen right");
        assert_eq!(ranked[1].gesture.name, "Next");
        assert_eq!(ranked[1].action.describe(), "key: ctrl+pagedown");
        // Off in Okular: not a candidate at all.
        let chain = c.scopes.chain(&win("org.kde.okular", ""));
        assert!(
            rank(&c.gestures, &right_stroke(), &chain)
                .iter()
                .all(|r| r.gesture.name != "Next")
        );
    }

    #[test]
    fn add_stroke_round_trip() {
        let dir = std::env::temp_dir().join(format!("restroke-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        write_default(&path).unwrap();
        let pts = normalise_points(&wobbly_right()).unwrap();
        let key = |k: &str| Some(("key", toml_edit::Value::from(k)));

        assert_eq!(
            add_stroke(&path, "Back", key("alt+left"), None, &pts).unwrap(),
            Added {
                new_gesture: true,
                new_app: false
            }
        );
        assert!(!add_stroke(&path, "Back", None, None, &pts).unwrap().new_gesture);
        assert!(add_stroke(&path, "Back", key("alt+left"), None, &pts).is_err());
        assert!(add_stroke(&path, "Nope", None, None, &pts).is_err());
        // Unknown scope: an app for that class is created.
        assert_eq!(
            add_stroke(&path, "Back", key("alt+left"), Some("zen"), &pts).unwrap(),
            Added {
                new_gesture: true,
                new_app: true
            }
        );
        assert!(
            !add_stroke(&path, "Back", None, Some("Zen"), &pts)
                .unwrap()
                .new_app
        );
        // Invalid actions never reach the file.
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(add_stroke(&path, "Bad", key("nope"), None, &pts).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# restroke configuration"), "comments kept");
        if std::env::var_os("SHOW_CONFIG").is_some() {
            println!("{text}");
        }
        let c = Config::parse(&text).unwrap();
        let back = c
            .gestures
            .iter()
            .find(|g| g.name == "Back" && g.scope.is_none())
            .unwrap();
        assert_eq!(back.strokes.len(), 2);
        assert_eq!(
            back.action,
            Some(Action::Key(vec![KeyCode::KEY_LEFTALT, KeyCode::KEY_LEFT]))
        );
        let zen_back = c
            .gestures
            .iter()
            .find(|g| g.name == "Back" && g.scope.is_some())
            .unwrap();
        assert_eq!(zen_back.strokes.len(), 2);
        assert_eq!(
            c.scopes.describe(&c.scopes.chain(&win("zen", ""))),
            "zen › global"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
