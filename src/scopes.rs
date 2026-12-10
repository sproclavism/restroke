//! Window targeting: groups and apps, like easystroke's tree of action lists.
//!
//! ```text
//! global (every gesture without `in = ...`)
//!  ├─ group "Browsers"            [[group]] name = "Browsers"
//!  │   ├─ app "Zen"               [[app]] name = "Zen", group = "Browsers", match = { class = "zen" }
//!  │   └─ app "YouTube"           [[app]] ..., match = { class = "zen", title = "YouTube" }
//!  └─ app "mcomix"
//! ```
//!
//! A window is matched against the apps; the most specific matching app
//! (class *and* title beats class only; ties go to the first in the file)
//! gives the window's *chain*: that app, its group, the group's parent, ...
//! A gesture applies when its scope (`in`) is in the chain (or it's global),
//! and per-scope overrides along the chain can change its action or turn it
//! off.

use std::collections::HashMap;

use anyhow::{Result, bail};
use evdev::KeyCode;
use regex::Regex;

pub type ScopeId = usize;

/// The window a gesture is drawn over.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Window {
    pub class: String,
    pub title: String,
}

/// One alternative of an app's `match`: all given conditions must hold.
#[derive(Debug)]
pub struct WindowMatch {
    class: Option<Regex>,
    title: Option<Regex>,
}

impl WindowMatch {
    /// `class` must match the whole window class, `title` anywhere in the
    /// title; both are case-insensitive regular expressions.
    pub fn new(class: Option<&str>, title: Option<&str>) -> Result<WindowMatch> {
        if class.is_none() && title.is_none() {
            bail!("a match needs `class` and/or `title`");
        }
        let class = class.map(|c| Regex::new(&format!("(?i)^(?:{c})$"))).transpose()?;
        let title = title.map(|t| Regex::new(&format!("(?i){t}"))).transpose()?;
        Ok(WindowMatch { class, title })
    }

    /// Number of conditions if the window matches.
    fn matches(&self, w: &Window) -> Option<usize> {
        let ok = self.class.as_ref().is_none_or(|r| r.is_match(&w.class))
            && self.title.as_ref().is_none_or(|r| r.is_match(&w.title));
        ok.then(|| self.class.is_some() as usize + self.title.is_some() as usize)
    }
}

#[derive(Debug)]
pub enum ScopeKind {
    Group,
    App(Vec<WindowMatch>),
}

#[derive(Debug)]
pub struct Scope {
    pub name: String,
    pub parent: Option<ScopeId>,
    pub kind: ScopeKind,
    /// `gestures = false`: restroke stays out of the way in these windows.
    pub gestures: Option<bool>,
    /// A different gesture button for these windows.
    pub gesture_button: Option<KeyCode>,
}

/// What restroke does for the window under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Policy {
    pub enabled: bool,
    pub button: Option<KeyCode>,
}

#[derive(Debug, Default)]
pub struct Scopes {
    list: Vec<Scope>,
    by_name: HashMap<String, ScopeId>,
}

impl Scopes {
    /// Adds a scope; parents are resolved later with [`Scopes::link`].
    pub fn add(&mut self, scope: Scope) -> Result<ScopeId> {
        let key = scope.name.to_lowercase();
        if scope.name.trim().is_empty() {
            bail!("groups and apps need a name");
        }
        if self.by_name.contains_key(&key) {
            bail!(
                "there is more than one group/app called \"{}\" (names must be unique)",
                scope.name
            );
        }
        let id = self.list.len();
        self.list.push(scope);
        self.by_name.insert(key, id);
        Ok(id)
    }

    pub fn find(&self, name: &str) -> Option<ScopeId> {
        self.by_name.get(&name.to_lowercase()).copied()
    }

    pub fn get(&self, id: ScopeId) -> &Scope {
        &self.list[id]
    }

    pub fn name(&self, id: ScopeId) -> &str {
        &self.list[id].name
    }

    pub fn iter(&self) -> impl Iterator<Item = (ScopeId, &Scope)> {
        self.list.iter().enumerate()
    }

    pub fn set_parent(&mut self, id: ScopeId, parent: ScopeId) -> Result<()> {
        // Refuse cycles.
        let mut p = Some(parent);
        while let Some(x) = p {
            if x == id {
                bail!("\"{}\" can't be inside itself", self.list[id].name);
            }
            p = self.list[x].parent;
        }
        self.list[id].parent = Some(parent);
        Ok(())
    }

    /// `id` and its ancestors, most specific first.
    pub fn ancestry(&self, id: ScopeId) -> Vec<ScopeId> {
        let mut out = vec![id];
        while let Some(p) = self.list[*out.last().unwrap()].parent {
            out.push(p);
        }
        out
    }

    /// Whether `inner` is `outer` or inside it.
    pub fn is_within(&self, inner: ScopeId, outer: ScopeId) -> bool {
        self.ancestry(inner).contains(&outer)
    }

    /// The scopes that apply to a window, most specific first (empty: only
    /// global gestures apply).
    pub fn chain(&self, w: &Window) -> Vec<ScopeId> {
        let mut best: Option<(usize, ScopeId)> = None;
        for (id, s) in self.iter() {
            if let ScopeKind::App(matches) = &s.kind
                && let Some(n) = matches.iter().filter_map(|m| m.matches(w)).max()
                && best.is_none_or(|(b, _)| n > b)
            {
                best = Some((n, id));
            }
        }
        best.map(|(_, id)| self.ancestry(id)).unwrap_or_default()
    }

    /// Effective app settings along a chain: the most specific scope that
    /// sets something wins.
    pub fn policy(&self, chain: &[ScopeId]) -> Policy {
        Policy {
            enabled: chain
                .iter()
                .find_map(|&id| self.list[id].gestures)
                .unwrap_or(true),
            button: chain.iter().find_map(|&id| self.list[id].gesture_button),
        }
    }

    /// Human-readable chain, e.g. `YouTube › Browsers › global`.
    pub fn describe(&self, chain: &[ScopeId]) -> String {
        let mut parts: Vec<&str> = chain.iter().map(|&id| self.name(id)).collect();
        parts.push("global");
        parts.join(" › ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, matches: Vec<WindowMatch>) -> Scope {
        Scope {
            name: name.into(),
            parent: None,
            kind: ScopeKind::App(matches),
            gestures: None,
            gesture_button: None,
        }
    }
    fn group(name: &str) -> Scope {
        Scope {
            name: name.into(),
            parent: None,
            kind: ScopeKind::Group,
            gestures: None,
            gesture_button: None,
        }
    }
    fn win(class: &str, title: &str) -> Window {
        Window {
            class: class.into(),
            title: title.into(),
        }
    }

    fn setup() -> Scopes {
        let mut s = Scopes::default();
        let browsers = s.add(group("Browsers")).unwrap();
        let zen = s
            .add(app("Zen", vec![WindowMatch::new(Some("zen"), None).unwrap()]))
            .unwrap();
        let yt = s
            .add(app(
                "YouTube",
                vec![WindowMatch::new(Some("zen|firefox"), Some("youtube")).unwrap()],
            ))
            .unwrap();
        s.set_parent(zen, browsers).unwrap();
        s.set_parent(yt, browsers).unwrap();
        let mut blender = app("Blender", vec![WindowMatch::new(Some("blender"), None).unwrap()]);
        blender.gestures = Some(false);
        s.add(blender).unwrap();
        s
    }

    #[test]
    fn class_must_match_whole_class_case_insensitively() {
        let s = setup();
        assert_eq!(s.describe(&s.chain(&win("Zen", "x"))), "Zen › Browsers › global");
        assert!(s.chain(&win("zen-beta", "x")).is_empty());
        assert!(s.chain(&win("kitty", "zen")).is_empty());
    }

    #[test]
    fn title_and_class_beat_class_only() {
        let s = setup();
        assert_eq!(
            s.describe(&s.chain(&win("zen", "Some Video - YouTube"))),
            "YouTube › Browsers › global"
        );
        assert_eq!(
            s.describe(&s.chain(&win("firefox", "YouTube"))),
            "YouTube › Browsers › global"
        );
        assert!(s.chain(&win("firefox", "News")).is_empty());
    }

    #[test]
    fn policy_comes_from_the_most_specific_scope() {
        let s = setup();
        assert_eq!(
            s.policy(&s.chain(&win("blender", ""))),
            Policy {
                enabled: false,
                button: None
            }
        );
        assert_eq!(
            s.policy(&s.chain(&win("zen", ""))),
            Policy {
                enabled: true,
                button: None
            }
        );
    }

    #[test]
    fn names_are_unique_and_cycles_refused() {
        let mut s = setup();
        assert!(s.add(group("browsers")).is_err());
        let b = s.find("Browsers").unwrap();
        let z = s.find("zen").unwrap();
        assert!(s.set_parent(b, z).is_err());
        assert!(s.is_within(z, b));
        assert!(!s.is_within(b, z));
    }

    #[test]
    fn a_match_needs_a_condition() {
        assert!(WindowMatch::new(None, None).is_err());
        assert!(WindowMatch::new(Some("("), None).is_err());
    }
}
