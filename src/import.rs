//! `restroke import-easystroke`: turns an easystroke gesture database (as
//! JSON from `tools/easystroke-export`) into restroke config.
//!
//! easystroke's model maps onto restroke's directly:
//!
//! | easystroke                          | restroke                                  |
//! |-------------------------------------|-------------------------------------------|
//! | "Default" list                      | global gestures                           |
//! | group                               | `[[group]]` (nested via `parent`)         |
//! | application (WM_CLASS)              | `[[app]]` with `match = { class = ... }`  |
//! | gesture changed in a group/app      | `override` with the new action            |
//! | gesture deleted in a group/app      | `override = "off"`                        |
//! | exception: disabled / other button  | `gestures = false` / `gesture_button`     |
//!
//! Actions are converted as they are: commands stay commands (also ones
//! using X11 tools such as xdotool, which may not work on Wayland), keys
//! become key combinations, text becomes a `wtype` command. Actions without
//! an equivalent are imported as disabled gestures with a comment.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, Value, value};
use xkbcommon::xkb;

use crate::config::{self, Config};

// ------------------------------------------------------------ export format

#[derive(Debug, Deserialize)]
struct Export {
    format: String,
    root: Node,
    #[serde(default)]
    exceptions: BTreeMap<String, Option<ButtonInfo>>,
}

#[derive(Debug, Deserialize)]
struct Node {
    name: String,
    app: bool,
    #[serde(default)]
    deleted: Vec<u64>,
    gestures: Vec<EsGesture>,
    children: Vec<Node>,
}

#[derive(Debug, Deserialize)]
struct EsGesture {
    id: u64,
    name: String,
    action: Option<EsAction>,
    strokes: Vec<EsStroke>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum EsAction {
    Command { command: String },
    Key { keysym: u32, mods: u32 },
    Text { text: String },
    Button { button: u32, mods: u32 },
    Scroll {},
    Ignore {},
    Misc { misc: String },
    Unknown {},
}

#[derive(Debug, Deserialize)]
struct EsStroke {
    points: Vec<f64>,
}

#[derive(Debug, Deserialize)]
struct ButtonInfo {
    button: u32,
}

// ------------------------------------------------------------ result

#[derive(Clone, Debug, PartialEq)]
enum OutAction {
    Command(String),
    Key(String),
    Button(String),
}

impl OutAction {
    fn key_value(&self) -> (&'static str, Value) {
        match self {
            OutAction::Command(c) => ("command", c.as_str().into()),
            OutAction::Key(k) => ("key", k.as_str().into()),
            OutAction::Button(b) => ("button", b.as_str().into()),
        }
    }
}

#[derive(Debug)]
struct OutGroup {
    name: String,
    parent: Option<String>,
}

#[derive(Debug)]
struct OutApp {
    name: String,
    group: Option<String>,
    class: String,
    gestures: Option<bool>,
    button: Option<String>,
}

#[derive(Debug)]
struct OutGesture {
    name: String,
    scope: Option<String>,
    action: Option<OutAction>,
    overrides: Vec<(String, Option<OutAction>)>,
    strokes: Vec<Vec<(f64, f64)>>,
    notes: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Summary {
    pub groups: usize,
    pub apps: usize,
    pub gestures: usize,
    pub overrides: usize,
    pub disabled: usize,
    pub notes: Vec<String>,
}

struct Importer {
    keymap: Option<xkb::Keymap>,
    taken: HashSet<String>,
    groups: Vec<OutGroup>,
    apps: Vec<OutApp>,
    gestures: Vec<OutGesture>,
    /// easystroke gesture id -> index in `gestures`.
    defs: HashMap<u64, usize>,
    /// restroke group/app name -> enclosing group.
    parents: HashMap<String, Option<String>>,
    unnamed: usize,
    summary: Summary,
}

impl Importer {
    fn new(existing: &Config) -> Importer {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(&ctx, "", "", "us", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS);
        Importer {
            keymap,
            taken: existing
                .scopes
                .iter()
                .map(|(_, s)| s.name.to_lowercase())
                .collect(),
            groups: Vec::new(),
            apps: Vec::new(),
            gestures: Vec::new(),
            defs: HashMap::new(),
            parents: HashMap::new(),
            unnamed: 0,
            summary: Summary::default(),
        }
    }

    /// A group/app name not used yet (names share one namespace).
    fn unique(&mut self, base: &str, kind: &str) -> String {
        let base = if base.trim().is_empty() {
            kind.to_string()
        } else {
            base.to_string()
        };
        let mut candidates = vec![
            base.clone(),
            format!("{base} ({kind})"),
            format!("{base} (easystroke)"),
        ];
        candidates.extend((2..).take(50).map(|n| format!("{base} ({kind} {n})")));
        let name = candidates
            .into_iter()
            .find(|c| !self.taken.contains(&c.to_lowercase()))
            .expect("50 numbered candidates");
        self.taken.insert(name.to_lowercase());
        name
    }

    /// X keysym + GDK modifier mask -> `ctrl+shift+t` style combination.
    fn key_combo(&self, keysym: u32, mods: u32) -> Option<String> {
        let keymap = self.keymap.as_ref()?;
        let mut found = None;
        'search: for level in 0..2 {
            for kc in keymap.min_keycode().raw()..=keymap.max_keycode().raw() {
                let syms = keymap.key_get_syms_by_level(xkb::Keycode::new(kc), 0, level);
                if syms.iter().any(|s| s.raw() == keysym) {
                    found = Some((kc - 8, level == 1));
                    break 'search;
                }
            }
        }
        let (code, shifted) = found?;
        let key = format!("{:?}", evdev::KeyCode::new(code as u16));
        let key = key.strip_prefix("KEY_")?.to_lowercase();
        let mut parts = Vec::new();
        if mods & (1 << 2) != 0 {
            parts.push("ctrl");
        }
        if mods & 1 != 0 || shifted {
            parts.push("shift");
        }
        if mods & ((1 << 3) | (1 << 28)) != 0 {
            parts.push("alt"); // Mod1, Meta
        }
        if mods & ((1 << 6) | (1 << 26) | (1 << 27)) != 0 {
            parts.push("super"); // Mod4, Super, Hyper
        }
        let mut combo = parts.join("+");
        if !combo.is_empty() {
            combo.push('+');
        }
        combo.push_str(&key);
        config::parse_key_combo(&combo).ok()?;
        Some(combo)
    }

    /// Converts an action; `Err` explains why there's no equivalent.
    fn action(&self, a: &Option<EsAction>) -> std::result::Result<OutAction, String> {
        match a {
            None => Err("easystroke gesture without an action".into()),
            Some(EsAction::Command { command }) => Ok(OutAction::Command(command.clone())),
            Some(EsAction::Key { keysym, mods }) => {
                self.key_combo(*keysym, *mods).map(OutAction::Key).ok_or_else(|| {
                    format!(
                        "easystroke key {} isn't available on a US keyboard",
                        xkb::keysym_get_name((*keysym).into())
                    )
                })
            }
            Some(EsAction::Text { text }) => Ok(OutAction::Command(format!(
                "wtype -- '{}'",
                text.replace('\'', r"'\''")
            ))),
            Some(EsAction::Button { button, mods }) => {
                let name = match button {
                    1 => "left",
                    2 => "middle",
                    3 => "right",
                    8 => "side",
                    9 => "extra",
                    _ => return Err(format!("easystroke button {button} has no restroke equivalent")),
                };
                if *mods != 0 {
                    return Err(format!("easystroke click of the {name} button with modifiers"));
                }
                Ok(OutAction::Button(name.into()))
            }
            Some(EsAction::Scroll {}) => Err("easystroke scroll action has no restroke equivalent".into()),
            Some(EsAction::Ignore {}) => Err("easystroke ignore action has no restroke equivalent".into()),
            Some(EsAction::Misc { misc }) => {
                Err(format!("easystroke \"{misc}\" action has no restroke equivalent"))
            }
            Some(EsAction::Unknown {}) => Err("unknown easystroke action".into()),
        }
    }

    fn strokes(&mut self, es: &[EsStroke], notes: &mut Vec<String>) -> Vec<Vec<(f64, f64)>> {
        let mut out = Vec::new();
        for s in es {
            let pts: Vec<(f64, f64)> = s.points.as_chunks::<2>().0.iter().map(|&[x, y]| (x, y)).collect();
            match config::normalise_points(&pts) {
                Some(p) => out.push(p),
                None => {
                    notes.push("one easystroke variant isn't a drawn shape (e.g. a click); skipped".into())
                }
            }
        }
        out
    }

    /// `scope`: restroke name of this node's group/app (None at the root);
    /// `group`: nearest enclosing restroke group.
    fn walk(&mut self, node: &Node, scope: Option<String>, group: Option<String>) {
        for g in &node.gestures {
            match (self.defs.get(&g.id).copied(), &scope) {
                (Some(def), Some(here)) => self.override_gesture(def, g, here),
                _ => self.define(g, scope.clone()),
            }
        }
        if let Some(here) = &scope {
            for id in &node.deleted {
                if let Some(&def) = self.defs.get(id) {
                    self.gestures[def].overrides.push((here.clone(), None));
                    self.summary.overrides += 1;
                }
            }
        }
        for child in &node.children {
            if child.app {
                let name = self.unique(&child.name, "app");
                if child
                    .children
                    .iter()
                    .any(|c| !c.gestures.is_empty() || !c.children.is_empty())
                {
                    self.summary.notes.push(format!(
                        "app \"{}\" had sub-entries in easystroke; they were placed in its group",
                        child.name
                    ));
                }
                self.apps.push(OutApp {
                    name: name.clone(),
                    group: group.clone(),
                    class: child.name.clone(),
                    gestures: None,
                    button: None,
                });
                self.parents.insert(name.clone(), group.clone());
                self.walk(child, Some(name), group.clone());
            } else {
                let name = self.unique(&child.name, "group");
                self.groups.push(OutGroup {
                    name: name.clone(),
                    parent: group.clone(),
                });
                self.parents.insert(name.clone(), group.clone());
                self.walk(child, Some(name.clone()), Some(name));
            }
        }
    }

    fn name_for(&mut self, name: &str) -> String {
        if name.trim().is_empty() {
            self.unnamed += 1;
            format!("Unnamed {}", self.unnamed)
        } else {
            name.to_string()
        }
    }

    fn define(&mut self, g: &EsGesture, scope: Option<String>) {
        let mut notes = Vec::new();
        let action = match self.action(&g.action) {
            Ok(a) => Some(a),
            Err(why) => {
                notes.push(format!("{why}; imported disabled"));
                None
            }
        };
        let strokes = self.strokes(&g.strokes, &mut notes);
        if strokes.is_empty() {
            notes.push("no drawn shape in easystroke; record one with `restroke record`".into());
        }
        let name = self.name_for(&g.name);
        self.defs.insert(g.id, self.gestures.len());
        self.gestures.push(OutGesture {
            name,
            scope,
            action,
            overrides: Vec::new(),
            strokes,
            notes,
        });
    }

    /// The action gesture `def` has in `here`'s enclosing groups (what
    /// `here` inherits), `None` if it's off there.
    fn inherited_action(&self, def: usize, here: &str) -> Option<OutAction> {
        let g = &self.gestures[def];
        let mut scope = self.parents.get(here).cloned().flatten();
        while let Some(s) = scope {
            if let Some((_, a)) = g.overrides.iter().find(|(o, _)| *o == s) {
                return a.clone();
            }
            scope = self.parents.get(&s).cloned().flatten();
        }
        g.action.clone()
    }

    /// easystroke stores only what a group/app changes: an empty shape list
    /// or a missing action means "as inherited".
    fn override_gesture(&mut self, def: usize, g: &EsGesture, here: &str) {
        let mut notes = Vec::new();
        let strokes = self.strokes(&g.strokes, &mut notes);
        let new_shape = !strokes.is_empty() && strokes != self.gestures[def].strokes;
        let action = g.action.as_ref().map(|_| self.action(&g.action));
        if new_shape {
            // A different shape here: a gesture of its own in this group/app,
            // and the inherited one is off here.
            let name = if g.name.is_empty() {
                self.gestures[def].name.clone()
            } else {
                g.name.clone()
            };
            let action = match action {
                Some(Ok(a)) => Some(a),
                Some(Err(why)) => {
                    notes.push(format!("{why}; imported disabled"));
                    None
                }
                None => {
                    let inherited = self.inherited_action(def, here);
                    if inherited.is_none() {
                        notes.push(
                            "the inherited action has no restroke equivalent; imported disabled".into(),
                        );
                    }
                    inherited
                }
            };
            self.gestures.push(OutGesture {
                name,
                scope: Some(here.to_string()),
                action,
                overrides: Vec::new(),
                strokes,
                notes,
            });
            self.gestures[def].overrides.push((here.to_string(), None));
            self.summary.overrides += 1;
            return;
        }
        let action = match action {
            None => return, // nothing that matters changed (e.g. only the name)
            Some(Ok(a)) => Some(a),
            Some(Err(why)) => {
                self.gestures[def]
                    .notes
                    .push(format!("in {here}: {why}; turned off there"));
                None
            }
        };
        self.gestures[def].overrides.push((here.to_string(), action));
        self.summary.overrides += 1;
    }

    fn exceptions(&mut self, exceptions: &BTreeMap<String, Option<ButtonInfo>>) {
        for (class, info) in exceptions {
            let idx = match self.apps.iter().position(|a| &a.class == class) {
                Some(i) => i,
                None => {
                    let name = self.unique(class, "app");
                    self.apps.push(OutApp {
                        name,
                        group: None,
                        class: class.clone(),
                        gestures: None,
                        button: None,
                    });
                    self.apps.len() - 1
                }
            };
            match info {
                None => self.apps[idx].gestures = Some(false),
                Some(b) => {
                    let name = match b.button {
                        1 => "left",
                        2 => "middle",
                        3 => "right",
                        8 => "side",
                        9 => "extra",
                        other => {
                            self.summary.notes.push(format!(
                                "exception for {class}: button {other} has no restroke name; skipped"
                            ));
                            continue;
                        }
                    };
                    self.apps[idx].button = Some(name.into());
                }
            }
        }
    }
}

// ------------------------------------------------------------ rendering

fn table_of_action(a: &OutAction) -> InlineTable {
    let mut t = InlineTable::new();
    let (k, v) = a.key_value();
    t.insert(k, v);
    t
}

/// Appends the imported groups, apps and gestures to `doc`.
fn append(doc: &mut DocumentMut, imp: &Importer, header: &str) {
    for key in ["group", "app", "gesture"] {
        if !doc.contains_key(key) {
            doc.insert(key, Item::ArrayOfTables(ArrayOfTables::new()));
        }
    }
    // Place everything after the existing content, as one block, in this
    // order (toml_edit otherwise groups tables by key).
    let mut position = doc
        .iter()
        .filter_map(|(_, item)| match item {
            Item::Table(t) => t.position(),
            Item::ArrayOfTables(a) => a.iter().filter_map(Table::position).max(),
            _ => None,
        })
        .max()
        .unwrap_or(0)
        + 1;
    let mut first = true;
    let mut header_once = |t: &mut Table, extra: &str| {
        let mut prefix = String::new();
        if first {
            prefix.push_str(header);
            first = false;
        }
        prefix.push_str(extra);
        t.decor_mut().set_prefix(prefix);
        t.set_position(Some(position));
        position += 2; // room for a gesture's override sub-table
    };

    for g in &imp.groups {
        let mut t = Table::new();
        header_once(&mut t, "\n");
        t.insert("name", value(&g.name));
        if let Some(p) = &g.parent {
            t.insert("parent", value(p));
        }
        doc["group"].as_array_of_tables_mut().expect("inserted").push(t);
    }
    for a in &imp.apps {
        let mut t = Table::new();
        header_once(&mut t, "\n");
        t.insert("name", value(&a.name));
        if let Some(g) = &a.group {
            t.insert("group", value(g));
        }
        let mut m = InlineTable::new();
        // `-` needs no escaping outside brackets; keep names readable.
        m.insert("class", regex::escape(&a.class).replace("\\-", "-").into());
        t.insert("match", value(m));
        if let Some(on) = a.gestures {
            t.insert("gestures", value(on));
        }
        if let Some(b) = &a.button {
            t.insert("gesture_button", value(b));
        }
        doc["app"].as_array_of_tables_mut().expect("inserted").push(t);
    }
    for g in &imp.gestures {
        let mut t = Table::new();
        let notes: String = g.notes.iter().map(|n| format!("# {n}\n")).collect();
        header_once(&mut t, &format!("\n{notes}"));
        t.insert("name", value(&g.name));
        if let Some(s) = &g.scope {
            t.insert("in", value(s));
        }
        match &g.action {
            Some(a) => {
                let (k, v) = a.key_value();
                t.insert(k, value(v));
            }
            None => {
                t.insert("enabled", value(false));
            }
        }
        let mut strokes = Array::new();
        for s in &g.strokes {
            let mut flat = Array::new();
            for &(x, y) in s {
                flat.push(x);
                flat.push(y);
            }
            strokes.push(flat);
        }
        config::format_strokes(&mut strokes);
        t.insert("strokes", value(strokes));
        if !g.overrides.is_empty() {
            let mut ov = Table::new();
            ov.set_position(t.position().map(|p| p + 1));
            for (scope, action) in &g.overrides {
                let v: Value = match action {
                    Some(a) => table_of_action(a).into(),
                    None => "off".into(),
                };
                ov.insert(scope, value(v));
            }
            t.insert("override", Item::Table(ov));
        }
        doc["gesture"].as_array_of_tables_mut().expect("inserted").push(t);
    }
}

/// Builds the import from an export file. `existing` is the current config
/// text (names already used there are avoided).
fn build(export_json: &str, existing: &str) -> Result<(Importer, Summary)> {
    let export: Export = serde_json::from_str(export_json).context("not an easystroke-export JSON file")?;
    if !export.format.starts_with("easystroke-export/") {
        bail!("unknown export format \"{}\"", export.format);
    }
    let current = Config::parse(existing).context("the current config is invalid; fix it first")?;
    let mut imp = Importer::new(&current);
    if imp.keymap.is_none() {
        bail!("couldn't load a US keymap via xkbcommon (needed to convert easystroke keys)");
    }
    imp.walk(&export.root, None, None);
    imp.exceptions(&export.exceptions);

    let mut summary = std::mem::take(&mut imp.summary);
    summary.groups = imp.groups.len();
    summary.apps = imp.apps.len();
    summary.gestures = imp.gestures.len();
    summary.disabled = imp.gestures.iter().filter(|g| g.action.is_none()).count();
    let x11 = imp
        .gestures
        .iter()
        .flat_map(|g| g.action.iter().chain(g.overrides.iter().filter_map(|(_, a)| a.as_ref())))
        .filter(|a| matches!(a, OutAction::Command(c) if ["xdotool", "wmctrl", "xte ", "xprop"].iter().any(|t| c.contains(t))))
        .count();
    if x11 > 0 {
        summary.notes.push(format!(
            "{x11} command(s) use X11 tools (xdotool, wmctrl, ...); they were imported as they are \
             but only work for X11 (XWayland) windows"
        ));
    }
    Ok((imp, summary))
}

/// The imported part on its own, as TOML (for `--dry-run`).
pub fn preview(export_json: &str, existing: &str) -> Result<(String, Summary)> {
    let (imp, summary) = build(export_json, existing)?;
    let mut doc = DocumentMut::new();
    append(&mut doc, &imp, "# Imported from easystroke\n");
    Ok((doc.to_string(), summary))
}

/// Appends the import to the config file, after making a backup. Nothing is
/// written if the result wouldn't be a valid config.
pub fn import_into(
    export_json: &str,
    config_path: &Path,
    stamp: &str,
) -> Result<(std::path::PathBuf, Summary)> {
    let existing =
        std::fs::read_to_string(config_path).with_context(|| format!("reading {}", config_path.display()))?;
    let (imp, summary) = build(export_json, &existing)?;
    let mut doc: DocumentMut = existing.parse().context("parsing config for editing")?;
    append(
        &mut doc,
        &imp,
        &format!("\n# ---- Imported from easystroke on {stamp} ----------------------------------\n"),
    );
    let out = doc.to_string();
    Config::parse(&out).context("the imported config would be invalid; nothing was changed")?;

    let backup = config_path.with_file_name(format!(
        "{}.before-import-{}",
        config_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config.toml"),
        stamp.replace([':', ' '], "-")
    ));
    std::fs::copy(config_path, &backup).with_context(|| format!("writing backup {}", backup.display()))?;
    std::fs::write(config_path, out).with_context(|| format!("writing {}", config_path.display()))?;
    Ok((backup, summary))
}

/// Local time as `YYYY-MM-DD HH:MM:SS` (via `date`, falling back to UTC).
pub fn timestamp() -> String {
    std::process::Command::new("date")
        .arg("+%Y-%m-%d %H:%M:%S")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            format!("unix-{secs}")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPORT: &str = r#"{"format":"easystroke-export/1",
"root":{"name":"Default","app":false,"deleted":[],"order":[0,1,2],
 "gestures":[
  {"id":0,"name":"Next","action":{"type":"key","keysym":65289,"mods":4},"strokes":[{"button":0,"trigger":0,"modifiers":0,"timeout":false,"points":[0,0.5,0.5,0.5,1,0.5]}]},
  {"id":1,"name":"Print","action":{"type":"key","keysym":65377,"mods":0},"strokes":[{"button":0,"trigger":0,"modifiers":0,"timeout":false,"points":[0,0,0,1]}]},
  {"id":2,"name":"Show","action":{"type":"misc","misc":"show_hide"},"strokes":[{"button":0,"trigger":0,"modifiers":0,"timeout":false,"points":[0,0,1,1]}]},
  {"id":3,"name":"","action":{"type":"text","text":"it's me"},"strokes":[]}],
 "children":[
  {"name":"Mail","app":false,"deleted":[1],"order":[],"gestures":[
    {"id":0,"name":"","action":{"type":"command","command":"xdotool key j"},"strokes":[]}],
   "children":[
    {"name":"Mail","app":true,"deleted":[],"order":[],"gestures":[
      {"id":0,"name":"","action":{"type":"key","keysym":269025044,"mods":0},"strokes":[]},
      {"id":4,"name":"Only here","action":{"type":"key","keysym":65,"mods":0},"strokes":[{"button":0,"trigger":0,"modifiers":0,"timeout":false,"points":[1,0,0,1]}]}],
     "children":[]}]}]},
"button":{"button":2,"state":0},
"exceptions":{"Blender":null,"Mail":{"button":3,"state":0}}}"#;

    const EXISTING: &str = "[[group]]\nname = \"Browsers\"\n\n[[gesture]]\nname = \"Mine\"\nkey = \"a\"\nstrokes = [[0,0,1,1]]\n";

    #[test]
    fn converts_the_tree() {
        let (imp, summary) = build(EXPORT, EXISTING).unwrap();
        assert_eq!(imp.groups.len(), 1);
        assert_eq!(imp.groups[0].name, "Mail");
        // Same name as the group: the app gets a distinct name.
        assert_eq!(imp.apps[0].name, "Mail (app)");
        assert_eq!(imp.apps[0].group.as_deref(), Some("Mail"));
        assert_eq!(imp.apps[0].button.as_deref(), Some("right"));
        assert_eq!(imp.apps[1].name, "Blender");
        assert_eq!(imp.apps[1].gestures, Some(false));

        let next = &imp.gestures[0];
        assert_eq!(next.action, Some(OutAction::Key("ctrl+tab".into())));
        assert_eq!(
            next.overrides,
            vec![
                (
                    "Mail".to_string(),
                    Some(OutAction::Command("xdotool key j".into()))
                ),
                ("Mail (app)".to_string(), Some(OutAction::Key("playpause".into()))),
            ]
        );
        assert_eq!(imp.gestures[1].action, Some(OutAction::Key("sysrq".into())));
        assert_eq!(
            imp.gestures[1].overrides,
            vec![("Mail".to_string(), None)],
            "deleted = off"
        );
        assert_eq!(imp.gestures[2].action, None, "misc has no equivalent");
        assert_eq!(imp.gestures[3].name, "Unnamed 1");
        assert_eq!(
            imp.gestures[3].action,
            Some(OutAction::Command(r"wtype -- 'it'\''s me'".into()))
        );
        assert!(imp.gestures[3].strokes.is_empty());
        let only = imp.gestures.iter().find(|g| g.name == "Only here").unwrap();
        assert_eq!(only.scope.as_deref(), Some("Mail (app)"));
        assert_eq!(only.action, Some(OutAction::Key("shift+a".into())));
        assert_eq!(summary.disabled, 1);
        assert!(summary.notes.iter().any(|n| n.contains("X11")));
    }

    #[test]
    fn result_is_a_valid_config_and_keeps_existing_content() {
        let dir = std::env::temp_dir().join(format!("restroke-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, EXISTING).unwrap();
        let (backup, _) = import_into(EXPORT, &path, "2026-01-02 03:04:05").unwrap();
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            EXISTING,
            "backup is the old file"
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.starts_with(EXISTING.trim_end()),
            "existing content untouched:\n{text}"
        );
        let c = Config::parse(&text).unwrap();
        assert!(c.gestures.iter().any(|g| g.name == "Mine"));
        assert!(c.scopes.find("Browsers").is_some());
        assert!(c.scopes.find("Mail (app)").is_some());
        let w = crate::scopes::Window {
            class: "Mail".into(),
            title: String::new(),
        };
        let chain = c.scopes.chain(&w);
        assert_eq!(c.scopes.describe(&chain), "Mail (app) › Mail › global");
        let next = c.gestures.iter().find(|g| g.name == "Next").unwrap();
        assert_eq!(next.action_in(&chain).unwrap().describe(), "key: playpause");
        assert!(
            !c.policy(&crate::scopes::Window {
                class: "Blender".into(),
                title: String::new()
            })
            .enabled
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_action_or_shape_means_inherited() {
        let json = r#"{"format":"easystroke-export/1",
"root":{"name":"Default","app":false,"deleted":[],"gestures":[
  {"id":7,"name":"Up","action":{"type":"key","keysym":65362,"mods":0},"strokes":[{"points":[0.5,1,0.5,0]}]}],
 "children":[
  {"name":"G","app":false,"deleted":[],"gestures":[
    {"id":7,"name":"","action":null,"strokes":[{"points":[0,0,1,1]}]}],"children":[]},
  {"name":"H","app":false,"deleted":[],"gestures":[
    {"id":7,"name":"Renamed only","action":null,"strokes":[]}],"children":[]}]}}"#;
        let (imp, summary) = build(json, "").unwrap();
        let up = &imp.gestures[0];
        assert_eq!(
            up.overrides,
            vec![("G".to_string(), None)],
            "own shape in G, original off there; H unchanged"
        );
        let in_g = &imp.gestures[1];
        assert_eq!(in_g.scope.as_deref(), Some("G"));
        assert_eq!(in_g.action, Some(OutAction::Key("up".into())), "inherited action");
        assert_eq!(in_g.strokes.len(), 1);
        assert_eq!(summary.overrides, 1);
    }

    #[test]
    fn invalid_existing_config_is_refused() {
        assert!(build(EXPORT, "[[gesture]]\nname='x'").is_err());
        assert!(build("{}", EXISTING).is_err());
    }
}
