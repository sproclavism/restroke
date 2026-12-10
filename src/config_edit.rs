//! Editing the config file programmatically (for the GUI), keeping comments
//! and formatting intact.
//!
//! Every operation works on an in-memory [`Editor`]; [`Editor::save`] only
//! writes when the result is a valid config, so a mistake can never corrupt
//! the file. Gestures are identified by their index among the `[[gesture]]`
//! entries (the same order as [`Config::gestures`]); groups and apps by name
//! (case-insensitive, like everywhere else).

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use toml_edit::{Array, ArrayOfTables, DocumentMut, InlineTable, Item, Table, TableLike, Value, value};

use crate::config::{self, Config};

/// An action as written in the config.
#[derive(Clone, Debug, PartialEq)]
pub enum ActionSpec {
    Command(String),
    Key(String),
    Keys(Vec<String>),
    Button(String),
}

impl ActionSpec {
    const KEYS: [&'static str; 4] = ["command", "key", "keys", "button"];

    fn key_value(&self) -> (&'static str, Value) {
        match self {
            ActionSpec::Command(c) => ("command", c.as_str().into()),
            ActionSpec::Key(k) => ("key", k.as_str().into()),
            ActionSpec::Keys(ks) => ("keys", Value::Array(ks.iter().map(String::as_str).collect())),
            ActionSpec::Button(b) => ("button", b.as_str().into()),
        }
    }

    /// Reads the action fields of a gesture or override table.
    pub fn read(t: &dyn TableLike) -> Option<ActionSpec> {
        let s = |k: &str| t.get(k).and_then(|v| v.as_str()).map(str::to_string);
        if let Some(c) = s("command") {
            return Some(ActionSpec::Command(c));
        }
        if let Some(k) = s("key") {
            return Some(ActionSpec::Key(k));
        }
        if let Some(arr) = t.get("keys").and_then(|v| v.as_array()) {
            return Some(ActionSpec::Keys(
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(str::to_string)
                    .collect(),
            ));
        }
        s("button").map(ActionSpec::Button)
    }
}

/// What an override does in a group/app.
#[derive(Clone, Debug, PartialEq)]
pub enum OverrideSpec {
    Off,
    Action(ActionSpec),
}

/// What to do with a group's contents when deleting it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeleteMode {
    /// Delete the group/app, everything inside it and the gestures that
    /// belong to them.
    WithContents,
    /// (Groups) move the apps, groups and gestures inside to the enclosing
    /// group (or global).
    MoveContentsUp,
}

/// What deleting a group/app removes, for a confirmation dialog.
#[derive(Debug, Default, PartialEq)]
pub struct DeletePreview {
    /// The group/app and, with `WithContents`, everything inside it.
    pub scopes: Vec<String>,
    /// Gestures that would be deleted.
    pub gestures: Vec<String>,
    /// Overrides that would be removed, as "gesture (in scope)".
    pub overrides: Vec<String>,
}

#[derive(Clone)]
pub struct Editor {
    doc: DocumentMut,
}

fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl Editor {
    pub fn parse(text: &str) -> Result<Editor> {
        Ok(Editor {
            doc: text.parse().context("parsing config for editing")?,
        })
    }

    pub fn load(path: &Path) -> Result<Editor> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Editor::parse(&text)
    }

    pub fn text(&self) -> String {
        self.doc.to_string()
    }

    /// The config this editor describes, if it's valid.
    pub fn validate(&self) -> Result<Config> {
        Config::parse(&self.text())
    }

    /// Writes the file if (and only if) the result is a valid config.
    pub fn save(&self, path: &Path) -> Result<Config> {
        let text = self.text();
        let config =
            Config::parse(&text).context("this change would make the config invalid; nothing was saved")?;
        std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(config)
    }

    // ---------------------------------------------------------- helpers

    fn array(&mut self, key: &str) -> &mut ArrayOfTables {
        if !self.doc.contains_key(key) {
            self.doc.insert(key, Item::ArrayOfTables(ArrayOfTables::new()));
        }
        self.doc[key]
            .as_array_of_tables_mut()
            .expect("`{key}` must be an array of tables")
    }

    fn tables(&self, key: &str) -> Vec<&Table> {
        self.doc
            .get(key)
            .and_then(|i| i.as_array_of_tables())
            .map(|a| a.iter().collect())
            .unwrap_or_default()
    }

    fn gesture(&mut self, i: usize) -> Result<&mut Table> {
        self.array("gesture")
            .get_mut(i)
            .ok_or_else(|| anyhow!("no gesture #{i}"))
    }

    pub fn gesture_count(&self) -> usize {
        self.tables("gesture").len()
    }

    /// (array key, index) of the group/app with this name.
    fn find_scope(&self, name: &str) -> Option<(&'static str, usize)> {
        for key in ["group", "app"] {
            if let Some(i) = self.tables(key).iter().position(|t| {
                t.get("name")
                    .and_then(|v| v.as_str())
                    .is_some_and(|n| same(n, name))
            }) {
                return Some((key, i));
            }
        }
        None
    }

    fn scope_table(&mut self, name: &str) -> Result<&mut Table> {
        let (key, i) = self
            .find_scope(name)
            .ok_or_else(|| anyhow!("no group or app called \"{name}\""))?;
        Ok(self.array(key).get_mut(i).expect("index from find_scope"))
    }

    /// Name of the group containing `name` (from `parent`/`group`).
    fn container_of(&self, name: &str) -> Option<String> {
        let (key, i) = self.find_scope(name)?;
        let field = if key == "group" { "parent" } else { "group" };
        self.tables(key)[i]
            .get(field)
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }

    /// All groups/apps inside `name` (recursively), not including it.
    fn descendants(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut todo = vec![name.to_string()];
        while let Some(cur) = todo.pop() {
            for (key, field) in [("group", "parent"), ("app", "group")] {
                for t in self.tables(key) {
                    if t.get(field)
                        .and_then(|v| v.as_str())
                        .is_some_and(|p| same(p, &cur))
                        && let Some(n) = t.get("name").and_then(|v| v.as_str())
                    {
                        out.push(n.to_string());
                        todo.push(n.to_string());
                    }
                }
            }
        }
        out
    }

    fn name_taken(&self, name: &str) -> bool {
        self.find_scope(name).is_some()
    }

    // ---------------------------------------------------------- gestures

    pub fn add_gesture(
        &mut self,
        name: &str,
        scope: Option<&str>,
        action: Option<ActionSpec>,
        strokes: &[Vec<(f64, f64)>],
    ) -> Result<usize> {
        if name.trim().is_empty() {
            bail!("a gesture needs a name");
        }
        let mut t = Table::new();
        t.insert("name", value(name));
        if let Some(s) = scope {
            t.insert("in", value(s));
        }
        match action {
            Some(a) => {
                let (k, v) = a.key_value();
                t.insert(k, value(v));
            }
            None => {
                t.insert("enabled", value(false));
            }
        }
        let mut arr = Array::new();
        for s in strokes {
            arr.push(flat(s));
        }
        config::format_strokes(&mut arr);
        t.insert("strokes", value(arr));
        let gestures = self.array("gesture");
        gestures.push(t);
        Ok(gestures.len() - 1)
    }

    pub fn delete_gesture(&mut self, i: usize) -> Result<()> {
        let gestures = self.array("gesture");
        if i >= gestures.len() {
            bail!("no gesture #{i}");
        }
        gestures.remove(i);
        Ok(())
    }

    pub fn rename_gesture(&mut self, i: usize, name: &str) -> Result<()> {
        if name.trim().is_empty() {
            bail!("a gesture needs a name");
        }
        let t = self.gesture(i)?;
        t["name"] = value(name);
        Ok(())
    }

    pub fn set_gesture_enabled(&mut self, i: usize, enabled: bool) -> Result<()> {
        let t = self.gesture(i)?;
        if enabled {
            t.remove("enabled");
        } else {
            t["enabled"] = value(false);
        }
        Ok(())
    }

    /// Sets (or with `None` removes) a gesture's own action. A gesture
    /// without an action must be disabled, so `None` also disables it.
    pub fn set_gesture_action(&mut self, i: usize, action: Option<ActionSpec>) -> Result<()> {
        let t = self.gesture(i)?;
        for k in ActionSpec::KEYS {
            t.remove(k);
        }
        match action {
            Some(a) => {
                let (k, v) = a.key_value();
                t.insert(k, value(v));
            }
            None => {
                t["enabled"] = value(false);
            }
        }
        Ok(())
    }

    /// Moves a gesture to another group/app (`None` = global). Overrides
    /// that would no longer be inside its scope make `save` fail.
    pub fn set_gesture_scope(&mut self, i: usize, scope: Option<&str>) -> Result<()> {
        let t = self.gesture(i)?;
        match scope {
            Some(s) => t["in"] = value(s),
            None => {
                t.remove("in");
            }
        }
        Ok(())
    }

    pub fn add_stroke(&mut self, i: usize, points: &[(f64, f64)]) -> Result<()> {
        let t = self.gesture(i)?;
        let strokes = t
            .entry("strokes")
            .or_insert(value(Array::new()))
            .as_array_mut()
            .ok_or_else(|| anyhow!("`strokes` must be an array"))?;
        strokes.push(flat(points));
        config::format_strokes(strokes);
        Ok(())
    }

    pub fn remove_stroke(&mut self, i: usize, variant: usize) -> Result<()> {
        let t = self.gesture(i)?;
        let strokes = t
            .get_mut("strokes")
            .and_then(|s| s.as_array_mut())
            .ok_or_else(|| anyhow!("no strokes"))?;
        if variant >= strokes.len() {
            bail!("no shape #{variant}");
        }
        strokes.remove(variant);
        config::format_strokes(strokes);
        Ok(())
    }

    /// Sets (or with `None` removes) a gesture's override for a group/app.
    pub fn set_override(&mut self, i: usize, scope: &str, ov: Option<OverrideSpec>) -> Result<()> {
        let t = self.gesture(i)?;
        if !t.contains_key("override") {
            if ov.is_none() {
                return Ok(());
            }
            t.insert("override", value(InlineTable::new()));
        }
        let table = t["override"]
            .as_table_like_mut()
            .ok_or_else(|| anyhow!("`override` must be a table"))?;
        // Keys are names, compared case-insensitively.
        let existing: Vec<String> = table
            .iter()
            .map(|(k, _)| k.to_string())
            .filter(|k| same(k, scope))
            .collect();
        for k in &existing {
            table.remove(k);
        }
        if let Some(ov) = ov {
            let v: Value = match ov {
                OverrideSpec::Off => "off".into(),
                OverrideSpec::Action(a) => {
                    let mut it = InlineTable::new();
                    let (k, v) = a.key_value();
                    it.insert(k, v);
                    it.into()
                }
            };
            let key = existing.first().cloned().unwrap_or_else(|| scope.to_string());
            table.insert(&key, value(v));
        }
        if table.is_empty() {
            t.remove("override");
        }
        Ok(())
    }

    // ---------------------------------------------------------- groups/apps

    pub fn add_group(&mut self, name: &str, parent: Option<&str>) -> Result<()> {
        if name.trim().is_empty() {
            bail!("a group needs a name");
        }
        if self.name_taken(name) {
            bail!("there is already a group or app called \"{name}\"");
        }
        let mut t = Table::new();
        t.insert("name", value(name));
        if let Some(p) = parent {
            t.insert("parent", value(p));
        }
        self.array("group").push(t);
        Ok(())
    }

    /// Adds an app matching windows of `class` (if given).
    pub fn add_app(&mut self, name: &str, group: Option<&str>, class: Option<&str>) -> Result<()> {
        if name.trim().is_empty() {
            bail!("an app needs a name");
        }
        if self.name_taken(name) {
            bail!("there is already a group or app called \"{name}\"");
        }
        let mut t = Table::new();
        t.insert("name", value(name));
        if let Some(g) = group {
            t.insert("group", value(g));
        }
        let mut m = InlineTable::new();
        m.insert(
            "class",
            regex::escape(class.unwrap_or(name)).replace("\\-", "-").into(),
        );
        t.insert("match", value(m));
        self.array("app").push(t);
        Ok(())
    }

    /// Renames a group/app and every reference to it.
    pub fn rename_scope(&mut self, old: &str, new: &str) -> Result<()> {
        if new.trim().is_empty() {
            bail!("a name can't be empty");
        }
        let (key, idx) = self
            .find_scope(old)
            .ok_or_else(|| anyhow!("no group or app called \"{old}\""))?;
        if let Some(other) = self.find_scope(new)
            && other != (key, idx)
        {
            bail!("there is already a group or app called \"{new}\"");
        }
        self.array(key).get_mut(idx).expect("found")["name"] = value(new);
        let set_ref = |t: &mut Table, field: &str| {
            if t.get(field)
                .and_then(|v| v.as_str())
                .is_some_and(|v| same(v, old))
            {
                t[field] = value(new);
            }
        };
        for t in self.array("group").iter_mut() {
            set_ref(t, "parent");
        }
        for t in self.array("app").iter_mut() {
            set_ref(t, "group");
        }
        for t in self.array("gesture").iter_mut() {
            set_ref(t, "in");
            if let Some(ov) = t.get_mut("override").and_then(|o| o.as_table_like_mut()) {
                let keys: Vec<String> = ov
                    .iter()
                    .map(|(k, _)| k.to_string())
                    .filter(|k| same(k, old))
                    .collect();
                for k in keys {
                    if let Some(item) = ov.remove(&k) {
                        ov.insert(new, item);
                    }
                }
            }
        }
        Ok(())
    }

    /// Moves a group/app into another group (`None` = top level).
    pub fn move_scope(&mut self, name: &str, into: Option<&str>) -> Result<()> {
        let (key, idx) = self
            .find_scope(name)
            .ok_or_else(|| anyhow!("no group or app called \"{name}\""))?;
        if let Some(target) = into {
            match self.find_scope(target) {
                Some(("group", _)) => {}
                Some(_) => bail!("\"{target}\" is an app; only groups can contain other groups and apps"),
                None => bail!("no group called \"{target}\""),
            }
            if same(target, name) || self.descendants(name).iter().any(|d| same(d, target)) {
                bail!("can't move \"{name}\" into itself");
            }
        }
        let field = if key == "group" { "parent" } else { "group" };
        let t = self.array(key).get_mut(idx).expect("found");
        match into {
            Some(target) => t[field] = value(target),
            None => {
                t.remove(field);
            }
        }
        Ok(())
    }

    /// What `delete_scope` would remove.
    pub fn delete_preview(&self, name: &str, mode: DeleteMode) -> DeletePreview {
        let mut scopes = vec![name.to_string()];
        if mode == DeleteMode::WithContents {
            scopes.extend(self.descendants(name));
        }
        let is_gone = |s: &str| scopes.iter().any(|x| same(x, s));
        let mut preview = DeletePreview {
            scopes: scopes.clone(),
            ..Default::default()
        };
        for t in self.tables("gesture") {
            let gname = t.get("name").and_then(|v| v.as_str()).unwrap_or("?").to_string();
            let scope = t.get("in").and_then(|v| v.as_str());
            if mode == DeleteMode::WithContents && scope.is_some_and(is_gone) {
                preview.gestures.push(gname);
                continue;
            }
            if let Some(ov) = t.get("override").and_then(|o| o.as_table_like()) {
                for (k, _) in ov.iter() {
                    if is_gone(k) {
                        preview.overrides.push(format!("{gname} (in {k})"));
                    }
                }
            }
        }
        preview
    }

    /// Deletes a group/app. See [`DeleteMode`]; use [`Editor::delete_preview`]
    /// to show what goes.
    pub fn delete_scope(&mut self, name: &str, mode: DeleteMode) -> Result<DeletePreview> {
        let (key, _) = self
            .find_scope(name)
            .ok_or_else(|| anyhow!("no group or app called \"{name}\""))?;
        if mode == DeleteMode::MoveContentsUp && key == "app" {
            bail!("apps don't contain anything to move");
        }
        let preview = self.delete_preview(name, mode);
        let gone: Vec<String> = preview.scopes.clone();
        let is_gone = |s: &str| gone.iter().any(|x| same(x, s));
        let up = self.container_of(name);

        // Contents move up to the enclosing group.
        if mode == DeleteMode::MoveContentsUp {
            for (k, field) in [("group", "parent"), ("app", "group")] {
                for t in self.array(k).iter_mut() {
                    if t.get(field)
                        .and_then(|v| v.as_str())
                        .is_some_and(|p| same(p, name))
                    {
                        match &up {
                            Some(u) => t[field] = value(u.as_str()),
                            None => {
                                t.remove(field);
                            }
                        }
                    }
                }
            }
            for t in self.array("gesture").iter_mut() {
                if t.get("in")
                    .and_then(|v| v.as_str())
                    .is_some_and(|p| same(p, name))
                {
                    match &up {
                        Some(u) => t["in"] = value(u.as_str()),
                        None => {
                            t.remove("in");
                        }
                    }
                }
            }
        }

        // Remove the scopes themselves.
        for k in ["group", "app"] {
            let arr = self.array(k);
            let mut i = 0;
            while i < arr.len() {
                let n = arr
                    .get(i)
                    .and_then(|t| t.get("name"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if is_gone(n) {
                    arr.remove(i);
                } else {
                    i += 1;
                }
            }
        }
        // Their gestures and overrides.
        let arr = self.array("gesture");
        let mut i = 0;
        while i < arr.len() {
            let t = arr.get_mut(i).expect("in range");
            if t.get("in").and_then(|v| v.as_str()).is_some_and(is_gone) {
                arr.remove(i);
                continue;
            }
            if let Some(ov) = t.get_mut("override").and_then(|o| o.as_table_like_mut()) {
                let keys: Vec<String> = ov
                    .iter()
                    .map(|(k, _)| k.to_string())
                    .filter(|k| is_gone(k))
                    .collect();
                for k in keys {
                    ov.remove(&k);
                }
                if ov.is_empty() {
                    t.remove("override");
                }
            }
            i += 1;
        }
        Ok(preview)
    }

    /// Sets an app's `match` rules: (class, title) pairs, at least one of
    /// each pair given.
    pub fn set_app_matches(&mut self, name: &str, rules: &[(Option<String>, Option<String>)]) -> Result<()> {
        if rules.is_empty() {
            bail!("an app needs at least one match rule");
        }
        let (key, _) = self
            .find_scope(name)
            .ok_or_else(|| anyhow!("no app called \"{name}\""))?;
        if key != "app" {
            bail!("\"{name}\" is a group; only apps have match rules");
        }
        let mut tables = Vec::new();
        for (class, title) in rules {
            if class.is_none() && title.is_none() {
                bail!("a match rule needs a class and/or a title");
            }
            let mut it = InlineTable::new();
            if let Some(c) = class {
                it.insert("class", c.as_str().into());
            }
            if let Some(t) = title {
                it.insert("title", t.as_str().into());
            }
            tables.push(it);
        }
        let v: Value = if tables.len() == 1 {
            tables.pop().expect("one").into()
        } else {
            let mut arr = Array::new();
            for t in tables {
                arr.push(t);
            }
            arr.into()
        };
        self.scope_table(name)?["match"] = value(v);
        Ok(())
    }

    /// `gestures = false` (or remove the setting with `None`).
    pub fn set_scope_gestures(&mut self, name: &str, on: Option<bool>) -> Result<()> {
        let t = self.scope_table(name)?;
        match on {
            Some(on) => t["gestures"] = value(on),
            None => {
                t.remove("gestures");
            }
        }
        Ok(())
    }

    pub fn set_scope_button(&mut self, name: &str, button: Option<&str>) -> Result<()> {
        let t = self.scope_table(name)?;
        match button {
            Some(b) => t["gesture_button"] = value(b),
            None => {
                t.remove("gesture_button");
            }
        }
        Ok(())
    }

    // ---------------------------------------------------------- settings

    /// Sets `[section] key = value`, creating the section if needed.
    pub fn set_setting(&mut self, section: &str, key: &str, v: Value) -> Result<()> {
        if !self.doc.contains_key(section) {
            self.doc.insert(section, Item::Table(Table::new()));
        }
        let t = self.doc[section]
            .as_table_like_mut()
            .ok_or_else(|| anyhow!("[{section}] must be a table"))?;
        match t.get_mut(key) {
            // Keep a trailing comment on the line.
            Some(Item::Value(old)) => {
                let decor = old.decor().clone();
                *old = v;
                *old.decor_mut() = decor;
            }
            _ => {
                t.insert(key, value(v));
            }
        }
        Ok(())
    }
}

fn flat(points: &[(f64, f64)]) -> Array {
    let mut a = Array::new();
    for &(x, y) in points {
        a.push(x);
        a.push(y);
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scopes::Window;

    const CONFIG: &str = r#"# my config
[settings]
gesture_button = "right"   # keep this comment
min_score = 0.7

[[group]]
name = "Browsers"

[[group]]
name = "Video"
parent = "Browsers"

[[app]]
name = "Zen"
group = "Browsers"
match = { class = "zen" }

[[app]]
name = "YouTube"
group = "Video"
match = { class = "zen", title = "YouTube" }

# the main gesture
[[gesture]]
name = "Next"
key = "ctrl+tab"
strokes = [[0, 0.5, 1, 0.5]]
override = { Browsers = { key = "ctrl+pagedown" }, youtube = "off" }

[[gesture]]
name = "Reload"
in = "Browsers"
key = "f5"
strokes = [[0.5, 0, 0.5, 1]]

[[gesture]]
name = "Skip"
in = "Video"
key = "l"
strokes = [[0, 0, 1, 1]]
"#;

    fn ed() -> Editor {
        Editor::parse(CONFIG).unwrap()
    }

    fn win(class: &str, title: &str) -> Window {
        Window {
            class: class.into(),
            title: title.into(),
        }
    }

    fn action_in(c: &Config, gesture: &str, w: &Window) -> Option<String> {
        let chain = c.scopes.chain(w);
        c.gestures
            .iter()
            .find(|g| g.name == gesture)?
            .action_in(&chain)
            .map(|a| a.describe())
    }

    #[test]
    fn unchanged_round_trip() {
        assert_eq!(ed().text(), CONFIG);
    }

    #[test]
    fn gesture_basics() {
        let mut e = ed();
        let i = e
            .add_gesture(
                "Back",
                None,
                Some(ActionSpec::Key("alt+left".into())),
                &[vec![(1.0, 0.5), (0.0, 0.5)]],
            )
            .unwrap();
        assert_eq!(i, 3);
        e.rename_gesture(i, "Go back").unwrap();
        e.add_stroke(i, &[(1.0, 0.0), (0.0, 1.0)]).unwrap();
        let c = e.validate().unwrap();
        let g = &c.gestures[3];
        assert_eq!((g.name.as_str(), g.strokes.len()), ("Go back", 2));
        e.remove_stroke(i, 0).unwrap();
        e.set_gesture_action(i, Some(ActionSpec::Keys(vec!["ctrl+l".into(), "f6".into()])))
            .unwrap();
        let c = e.validate().unwrap();
        assert_eq!(c.gestures[3].strokes.len(), 1);
        assert_eq!(
            c.gestures[3].action.as_ref().unwrap().describe(),
            "keys: ctrl+l, f6"
        );
        e.set_gesture_action(i, None).unwrap();
        let c = e.validate().unwrap();
        assert!(!c.gestures[3].enabled && c.gestures[3].action.is_none());
        e.set_gesture_action(i, Some(ActionSpec::Button("middle".into())))
            .unwrap();
        e.set_gesture_enabled(i, true).unwrap();
        assert!(e.validate().unwrap().gestures[3].enabled);
        e.delete_gesture(i).unwrap();
        assert_eq!(e.gesture_count(), 3);
        assert!(e.text().starts_with("# my config"));
        assert!(e.add_gesture(" ", None, None, &[]).is_err());
        assert!(e.delete_gesture(10).is_err());
    }

    #[test]
    fn overrides() {
        let mut e = ed();
        let zen = win("zen", "News");
        let yt = win("zen", "Cats - YouTube");
        // Keys are matched case-insensitively and keep their spelling.
        e.set_override(
            0,
            "YouTube",
            Some(OverrideSpec::Action(ActionSpec::Key("shift+n".into()))),
        )
        .unwrap();
        assert!(
            e.text().contains("youtube = { key = \"shift+n\" }"),
            "{}",
            e.text()
        );
        e.set_override(0, "Zen", Some(OverrideSpec::Off)).unwrap();
        let c = e.validate().unwrap();
        assert_eq!(action_in(&c, "Next", &yt).as_deref(), Some("key: shift+n"));
        assert_eq!(action_in(&c, "Next", &zen), None);
        // Removing all overrides removes the table.
        e.set_override(0, "Zen", None).unwrap();
        e.set_override(0, "youtube", None).unwrap();
        e.set_override(0, "Browsers", None).unwrap();
        assert!(!e.text().contains("override"), "{}", e.text());
        // New override on a gesture without one.
        e.set_override(1, "Zen", Some(OverrideSpec::Off)).unwrap();
        let c = e.validate().unwrap();
        assert_eq!(action_in(&c, "Reload", &zen), None);
        // Outside the gesture's scope: rejected on validation.
        e.set_override(1, "YouTube", None).unwrap();
        let mut bad = e.clone();
        bad.set_override(2, "Zen", Some(OverrideSpec::Off)).unwrap();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn rename_updates_every_reference() {
        let mut e = ed();
        e.rename_scope("browsers", "Web").unwrap();
        e.rename_scope("YouTube", "Tube").unwrap();
        let text = e.text();
        assert!(!text.to_lowercase().contains("browsers"), "{text}");
        // References change; the window title pattern doesn't.
        assert!(
            !text.contains("name = \"YouTube\"") && !text.contains("youtube ="),
            "{text}"
        );
        assert!(text.contains("title = \"YouTube\""), "{text}");
        let c = e.validate().unwrap();
        assert_eq!(
            c.scopes.describe(&c.scopes.chain(&win("zen", "YouTube"))),
            "Tube › Video › Web › global"
        );
        assert_eq!(
            action_in(&c, "Next", &win("zen", "News")).as_deref(),
            Some("key: ctrl+pagedown")
        );
        assert_eq!(action_in(&c, "Next", &win("zen", "YouTube")), None);
        assert!(e.rename_scope("Web", "zen").is_err(), "name taken");
        assert!(
            e.rename_scope("Web", "web").is_ok(),
            "case change of itself is fine"
        );
        assert!(e.rename_scope("Nope", "x").is_err());
    }

    #[test]
    fn add_and_move() {
        let mut e = ed();
        e.add_group("Readers", None).unwrap();
        e.add_app("Okular", Some("Readers"), Some("org.kde.okular"))
            .unwrap();
        assert!(e.add_app("okular", None, None).is_err(), "name taken");
        let c = e.validate().unwrap();
        assert_eq!(
            c.scopes.describe(&c.scopes.chain(&win("org.kde.okular", ""))),
            "Okular › Readers › global"
        );
        e.move_scope("Okular", None).unwrap();
        e.move_scope("Video", None).unwrap();
        let c = e.validate().unwrap();
        assert_eq!(
            c.scopes.describe(&c.scopes.chain(&win("org.kde.okular", ""))),
            "Okular › global"
        );
        assert!(
            e.move_scope("Browsers", Some("Zen")).is_err(),
            "apps can't contain"
        );
        e.move_scope("Video", Some("Browsers")).unwrap();
        assert!(e.move_scope("Browsers", Some("Video")).is_err(), "cycle");
        assert!(e.move_scope("Browsers", Some("Browsers")).is_err());
        // Moving YouTube out of Browsers breaks Next? No: Next is global.
        // But moving Video out breaks nothing either; moving Zen into
        // Readers is fine too.
        e.move_scope("Zen", Some("Readers")).unwrap();
        e.validate().unwrap();
    }

    #[test]
    fn delete_with_contents() {
        let mut e = ed();
        let p = e.delete_preview("Browsers", DeleteMode::WithContents);
        let mut scopes = p.scopes.clone();
        scopes.sort();
        assert_eq!(scopes, vec!["Browsers", "Video", "YouTube", "Zen"]);
        assert_eq!(p.gestures, vec!["Reload", "Skip"]);
        assert_eq!(p.overrides, vec!["Next (in Browsers)", "Next (in youtube)"]);
        e.delete_scope("Browsers", DeleteMode::WithContents).unwrap();
        let c = e.validate().unwrap();
        assert_eq!(c.scopes.iter().count(), 0);
        assert_eq!(c.gestures.len(), 1);
        assert!(c.gestures[0].overrides.is_empty());
        assert!(!e.text().contains("override"));
    }

    #[test]
    fn delete_moving_contents_up() {
        let mut e = ed();
        let p = e.delete_preview("Video", DeleteMode::MoveContentsUp);
        assert_eq!(p.scopes, vec!["Video"]);
        assert!(p.gestures.is_empty());
        e.delete_scope("Video", DeleteMode::MoveContentsUp).unwrap();
        let c = e.validate().unwrap();
        // YouTube is now directly in Browsers, Skip belongs to Browsers.
        assert_eq!(
            c.scopes.describe(&c.scopes.chain(&win("zen", "YouTube"))),
            "YouTube › Browsers › global"
        );
        assert_eq!(
            action_in(&c, "Skip", &win("zen", "News")).as_deref(),
            Some("key: l")
        );
        // Top-level group: contents become top-level / global.
        e.delete_scope("Browsers", DeleteMode::MoveContentsUp).unwrap();
        let c = e.validate().unwrap();
        assert_eq!(
            c.scopes.describe(&c.scopes.chain(&win("zen", "News"))),
            "Zen › global"
        );
        assert_eq!(
            action_in(&c, "Reload", &win("kitty", "")).as_deref(),
            Some("key: f5")
        );
        assert!(
            e.delete_scope("Zen", DeleteMode::MoveContentsUp).is_err(),
            "apps have no contents"
        );
        e.delete_scope("Zen", DeleteMode::WithContents).unwrap();
        e.validate().unwrap();
    }

    #[test]
    fn app_rules_and_settings() {
        let mut e = ed();
        e.set_app_matches(
            "Zen",
            &[(Some("zen".into()), None), (None, Some("Zen Browser".into()))],
        )
        .unwrap();
        e.set_scope_gestures("YouTube", Some(false)).unwrap();
        e.set_scope_button("Browsers", Some("middle")).unwrap();
        let c = e.validate().unwrap();
        assert!(!c.policy(&win("zen", "YouTube")).enabled);
        assert_eq!(
            c.policy(&win("x", "Zen Browser")).button,
            Some(evdev::KeyCode::BTN_MIDDLE)
        );
        e.set_scope_gestures("YouTube", None).unwrap();
        e.set_scope_button("Browsers", None).unwrap();
        let c = e.validate().unwrap();
        assert!(c.policy(&win("zen", "YouTube")).enabled);
        assert!(
            e.set_app_matches("Browsers", &[(Some("a".into()), None)])
                .is_err()
        );
        assert!(e.set_app_matches("Zen", &[]).is_err());
        assert!(e.set_app_matches("Zen", &[(None, None)]).is_err());
    }

    #[test]
    fn settings_keep_comments() {
        let mut e = ed();
        e.set_setting("settings", "gesture_button", "middle".into())
            .unwrap();
        e.set_setting("trail", "width", 6.0.into()).unwrap();
        let text = e.text();
        assert!(
            text.contains("gesture_button = \"middle\"   # keep this comment"),
            "{text}"
        );
        let c = e.validate().unwrap();
        assert_eq!(c.tracker.button, evdev::KeyCode::BTN_MIDDLE);
        assert_eq!(c.trail.width, 6.0);
    }

    #[test]
    fn save_refuses_invalid_results() {
        let dir = std::env::temp_dir().join(format!("restroke-edit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, CONFIG).unwrap();
        let mut e = Editor::load(&path).unwrap();
        e.set_setting("settings", "gesture_button", "nope".into())
            .unwrap();
        assert!(e.save(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), CONFIG, "file untouched");
        let mut e = Editor::load(&path).unwrap();
        e.rename_gesture(0, "Forward").unwrap();
        e.save(&path).unwrap();
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("name = \"Forward\"")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
