//! The GUI's view of the config: the file, the parsed config, the editor
//! for changes, and the undo history.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use restroke::config::Config;
use restroke::config_edit::Editor;
use restroke::scopes::ScopeId;

/// Edits of the same field within this time form one undo step.
const MERGE_WINDOW: Duration = Duration::from_secs(10);

/// What's selected in the tree.
#[derive(Clone, Debug, PartialEq)]
pub enum Sel {
    Global,
    Scope(String),
}

pub struct Model {
    pub path: PathBuf,
    /// File contents as last read or written by us.
    pub text: String,
    pub editor: Editor,
    /// `None` if the file is currently invalid (see `error`).
    pub config: Option<Config>,
    pub error: Option<String>,
    /// File contents before each change of this session.
    pub undo: Vec<String>,
    /// The key and time of the last change, so that a series of edits of
    /// one field (saved while typing) is a single undo step.
    last_change: Option<(String, Instant)>,
    pub sel: Sel,
    pub gesture: Option<usize>,
    pub collapsed: std::collections::HashSet<String>,
}

impl Model {
    pub fn load(path: PathBuf) -> Model {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let mut m = Model {
            path,
            text: String::new(),
            editor: Editor::parse("").expect("empty document"),
            config: None,
            error: None,
            undo: Vec::new(),
            last_change: None,
            sel: Sel::Global,
            gesture: None,
            collapsed: Default::default(),
        };
        m.set_text(text);
        m
    }

    fn set_text(&mut self, text: String) {
        match Editor::parse(&text).and_then(|e| e.validate().map(|c| (e, c))) {
            Ok((editor, config)) => {
                self.editor = editor;
                self.config = Some(config);
                self.error = None;
            }
            Err(e) => {
                self.config = None;
                self.error = Some(format!("{e:#}"));
            }
        }
        self.text = text;
        // Keep the selection only if it still exists.
        if let (Sel::Scope(name), Some(c)) = (&self.sel, &self.config)
            && c.scopes.find(name).is_none()
        {
            self.sel = Sel::Global;
        }
        if let (Some(i), Some(c)) = (self.gesture, &self.config)
            && i >= c.gestures.len()
        {
            self.gesture = None;
        }
    }

    /// Re-reads the file if someone else changed it; returns whether it did.
    pub fn reload_if_changed(&mut self) -> bool {
        let Ok(text) = std::fs::read_to_string(&self.path) else {
            return false;
        };
        if text == self.text {
            return false;
        }
        self.set_text(text);
        self.last_change = None;
        true
    }

    /// Applies a change: on a copy of the editor, written only if valid. A
    /// change with the same `merge` key as the previous one, shortly after
    /// it, joins its undo step.
    pub fn apply_merging(
        &mut self,
        merge: Option<&str>,
        change: impl FnOnce(&mut Editor) -> Result<()>,
    ) -> Result<()> {
        if self.config.is_none() {
            anyhow::bail!("the config file has an error; fix it first");
        }
        let mut editor = self.editor.clone();
        change(&mut editor)?;
        let config = editor.save(&self.path)?;
        let prev = std::mem::replace(&mut self.text, editor.text());
        let joins = matches!(
            (&self.last_change, merge),
            (Some((k, t)), Some(m)) if k == m && t.elapsed() < MERGE_WINDOW && !self.undo.is_empty()
        );
        if !joins {
            self.undo.push(prev);
        }
        self.last_change = merge.map(|m| (m.to_string(), Instant::now()));
        self.editor = editor;
        self.config = Some(config);
        Ok(())
    }

    /// Adds an easystroke export to the config (after a backup file), as
    /// one undoable change. Returns the backup's path.
    pub fn import_easystroke(&mut self, json: &str) -> Result<PathBuf> {
        if self.config.is_none() {
            anyhow::bail!("the config file has an error; fix it first");
        }
        let prev = self.text.clone();
        let stamp = restroke::import::timestamp();
        let (backup, _) = restroke::import::import_into(json, &self.path, &stamp)?;
        let text = std::fs::read_to_string(&self.path)?;
        self.undo.push(prev);
        self.last_change = None;
        self.set_text(text);
        Ok(backup)
    }

    /// Restores the file as it was before the last change.
    pub fn undo(&mut self) -> Result<()> {
        let Some(prev) = self.undo.pop() else {
            return Ok(());
        };
        std::fs::write(&self.path, &prev)?;
        self.last_change = None;
        self.set_text(prev);
        Ok(())
    }

    pub fn scope_id(&self) -> Option<ScopeId> {
        match (&self.sel, &self.config) {
            (Sel::Scope(name), Some(c)) => c.scopes.find(name),
            _ => None,
        }
    }

    /// The selection's chain (itself and enclosing groups), as for a window
    /// inside it.
    pub fn chain(&self) -> Vec<ScopeId> {
        match (self.scope_id(), &self.config) {
            (Some(id), Some(c)) => c.scopes.ancestry(id),
            _ => Vec::new(),
        }
    }
}
