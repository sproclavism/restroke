//! The Gestures tab: the tree of global / groups / apps on the left; on the
//! right the selected group/app's properties, the gestures that apply there,
//! and the editor for the selected gesture.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{Align, Orientation, gdk, gio, glib};
use restroke::config::{Action, Config, Gesture};
use restroke::config_edit::{ActionSpec, DeleteMode, Editor, OverrideSpec};
use restroke::scopes::{ScopeId, ScopeKind};

use crate::autosave::{self, Pending};
use crate::client;
use crate::model::{Model, Sel};
use crate::thumb;

const BUTTONS: [&str; 7] = ["left", "middle", "right", "side", "extra", "forward", "back"];
const ACTION_TYPES: [&str; 5] = ["Command", "Key", "Keys (sequence)", "Button", "None (disabled)"];

pub struct GesturesTab {
    pub root: gtk::Paned,
    model: Rc<RefCell<Model>>,
    tree: gtk::ListBox,
    tree_rows: RefCell<Vec<Sel>>,
    scope_panel: gtk::Box,
    list: gtk::ListBox,
    list_rows: RefCell<Vec<usize>>,
    editor: gtk::Box,
    feedback: gtk::Label,
    /// Set while rebuilding, so selection signals don't feed back.
    rebuilding: Cell<bool>,
    /// Cancels a recording in progress.
    recording: RefCell<Option<std::os::unix::net::UnixStream>>,
    /// Called after every change (e.g. to update the Undo button).
    pub on_change: RefCell<Option<Box<dyn Fn()>>>,
    /// Unsaved typing in the group/app panel and in the gesture editor.
    scope_pending: Pending,
    editor_pending: Pending,
    /// A refresh scheduled for when GTK is idle (see [`Refresh`]).
    refresh_scheduled: Cell<Option<Refresh>>,
    /// Focus the gesture name when the editor is next built (new gesture).
    focus_name: Cell<bool>,
}

/// What to rebuild after a change. Saving a field doesn't rebuild the panel
/// it's in, so typing and focus aren't disturbed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Refresh {
    Nothing,
    /// The tree and the gesture list (names, actions, marks).
    Lists,
    /// Those and the gesture editor.
    ListsAndEditor,
    /// Everything.
    All,
}

fn label(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l
}

fn dim(text: &str) -> gtk::Label {
    let l = label(text);
    l.add_css_class("dim-label");
    l
}

fn heading(text: &str) -> gtk::Label {
    let l = label(text);
    l.add_css_class("heading");
    l
}

fn hbox(spacing: i32) -> gtk::Box {
    gtk::Box::new(Orientation::Horizontal, spacing)
}

fn vbox(spacing: i32) -> gtk::Box {
    gtk::Box::new(Orientation::Vertical, spacing)
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}

/// A gesture needs an action before it can be enabled.
fn set_enabled_sensitivity(enabled: &gtk::CheckButton, has_action: bool) {
    enabled.set_sensitive(has_action);
    enabled.set_tooltip_text(if has_action {
        None
    } else {
        Some("Choose an action first; that enables it")
    });
}

/// How a gesture relates to the selected group/app.
enum Here {
    /// Defined here (or viewing global): its own action.
    Own(Option<String>),
    /// Inherited, with the action it has here.
    Inherited(String),
    /// Inherited, with a different action set here.
    Overridden(String),
    /// Turned off here (or in an enclosing group).
    Off,
    Disabled,
    /// Disabled because it has no action yet (e.g. new).
    NoAction,
}

fn here(g: &Gesture, sel: Option<ScopeId>, chain: &[ScopeId]) -> Here {
    if !g.enabled {
        return if g.action.is_none() {
            Here::NoAction
        } else {
            Here::Disabled
        };
    }
    if g.scope == sel {
        return Here::Own(g.action.as_ref().map(Action::describe));
    }
    if let Some(s) = sel
        && let Some((_, ov)) = g.overrides.iter().find(|(o, _)| *o == s)
    {
        return ov.as_ref().map_or(Here::Off, |a| Here::Overridden(a.describe()));
    }
    match g.action_in(chain) {
        Some(a) => Here::Inherited(a.describe()),
        None => Here::Off,
    }
}

/// The config text of an action, for the editor.
fn spec_of(a: &Action) -> ActionSpec {
    match a {
        Action::Command(c) => ActionSpec::Command(c.clone()),
        Action::Key(_) | Action::Keys(_) | Action::Button(_) => {
            // describe() gives "key: ctrl+t" etc.; reuse its formatting.
            let d = a.describe();
            let (kind, rest) = d.split_once(": ").unwrap_or(("", ""));
            match kind {
                "key" => ActionSpec::Key(rest.to_string()),
                "keys" => ActionSpec::Keys(rest.split(", ").map(str::to_string).collect()),
                _ => ActionSpec::Button(rest.to_string()),
            }
        }
    }
}

impl GesturesTab {
    pub fn new(model: Rc<RefCell<Model>>) -> Rc<GesturesTab> {
        let tree = gtk::ListBox::new();
        tree.add_css_class("navigation-sidebar");
        let tree_scroll = gtk::ScrolledWindow::builder().child(&tree).vexpand(true).build();
        let add_group = gtk::Button::with_label("+ Group");
        let add_app = gtk::Button::with_label("+ App");
        let tree_buttons = hbox(6);
        tree_buttons.append(&add_group);
        tree_buttons.append(&add_app);
        tree_buttons.set_margin_top(6);
        let left = vbox(0);
        left.set_margin_start(6);
        left.set_margin_end(6);
        left.set_margin_top(6);
        left.set_margin_bottom(6);
        left.append(&tree_scroll);
        left.append(&tree_buttons);

        let scope_panel = vbox(6);
        let list = gtk::ListBox::new();
        list.add_css_class("gesture-list");
        let list_scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .vexpand(true)
            .min_content_height(160)
            .build();
        let new_gesture = gtk::Button::with_label("+ Gesture");
        new_gesture.set_halign(Align::Start);
        let editor = vbox(8);
        let feedback = label("");
        feedback.set_wrap(true);
        let right_inner = vbox(8);
        right_inner.append(&scope_panel);
        right_inner.append(&gtk::Separator::new(Orientation::Horizontal));
        right_inner.append(&list_scroll);
        right_inner.append(&new_gesture);
        right_inner.append(&gtk::Separator::new(Orientation::Horizontal));
        right_inner.append(&editor);
        right_inner.append(&feedback);
        right_inner.set_margin_start(10);
        right_inner.set_margin_end(10);
        right_inner.set_margin_top(8);
        right_inner.set_margin_bottom(8);

        let root = gtk::Paned::new(Orientation::Horizontal);
        root.set_start_child(Some(&left));
        root.set_end_child(Some(&right_inner));
        root.set_position(260);
        root.set_shrink_start_child(false);

        let tab = Rc::new(GesturesTab {
            root,
            model,
            tree,
            tree_rows: RefCell::new(Vec::new()),
            scope_panel,
            list,
            list_rows: RefCell::new(Vec::new()),
            editor,
            feedback,
            rebuilding: Cell::new(false),
            recording: RefCell::new(None),
            on_change: RefCell::new(None),
            scope_pending: Pending::default(),
            editor_pending: Pending::default(),
            refresh_scheduled: Cell::new(None),
            focus_name: Cell::new(false),
        });

        let t = tab.clone();
        tab.tree.connect_row_selected(move |_, row| {
            if t.rebuilding.get() {
                return;
            }
            let Some(row) = row else { return };
            let sel = t.tree_rows.borrow().get(row.index() as usize).cloned();
            if let Some(sel) = sel {
                {
                    let mut m = t.model.borrow_mut();
                    m.sel = sel;
                    m.gesture = None;
                }
                t.refresh_right();
            }
        });
        let t = tab.clone();
        tab.list.connect_row_selected(move |_, row| {
            if t.rebuilding.get() {
                return;
            }
            let idx = row.and_then(|r| t.list_rows.borrow().get(r.index() as usize).copied());
            t.model.borrow_mut().gesture = idx;
            t.refresh_editor();
        });
        let t = tab.clone();
        add_group.connect_clicked(move |_| t.add_scope(false));
        let t = tab.clone();
        add_app.connect_clicked(move |_| t.add_scope(true));
        let t = tab.clone();
        new_gesture.connect_clicked(move |_| t.new_gesture());

        tab.refresh();
        tab
    }

    // ------------------------------------------------------------ plumbing

    fn window(&self) -> Option<gtk::Window> {
        self.root.root().and_downcast::<gtk::Window>()
    }

    pub fn say(&self, text: &str) {
        self.feedback.remove_css_class("error");
        self.feedback.set_text(text);
    }

    pub fn error(&self, text: &str) {
        self.feedback.add_css_class("error");
        self.feedback.set_text(text);
    }

    /// Applies a change to the config and reloads the daemon. `merge`: edits
    /// with the same key in a row are one undo step (typing in a field).
    fn change(
        self: &Rc<Self>,
        what: &str,
        refresh: Refresh,
        merge: Option<&str>,
        f: impl FnOnce(&mut Editor) -> anyhow::Result<()>,
    ) -> bool {
        let res = self.model.borrow_mut().apply_merging(merge, f);
        match res {
            Ok(()) => {
                self.saved(what);
                if let Some(cb) = self.on_change.borrow().as_ref() {
                    cb();
                }
                if refresh == Refresh::All {
                    self.refresh();
                } else {
                    self.refresh_soon(refresh);
                }
                true
            }
            Err(e) => {
                self.error(&format!("{e:#}"));
                false
            }
        }
    }

    /// Shows `what` and, once the daemon has reloaded, whether it did.
    pub fn saved(self: &Rc<Self>, what: &str) {
        self.say(what);
        let (fb, what) = (self.feedback.clone(), what.to_string());
        reload_daemon(move |result, failed| {
            // Unless something else was shown in the meantime.
            if fb.text() == what {
                fb.set_text(&format!("{what}{result}"));
                if failed {
                    fb.add_css_class("error");
                }
            }
        });
    }

    /// Rebuilds (at least) `what` when GTK is idle: never in the middle of
    /// a signal of a widget that would be rebuilt.
    fn refresh_soon(self: &Rc<Self>, what: Refresh) {
        if what == Refresh::Nothing {
            return;
        }
        let before = self.refresh_scheduled.get();
        self.refresh_scheduled
            .set(Some(before.map_or(what, |b| b.max(what))));
        if before.is_some() {
            return;
        }
        let t = self.clone();
        glib::idle_add_local_once(move || match t.refresh_scheduled.take() {
            Some(Refresh::All) => t.refresh(),
            Some(r) => {
                t.refresh_tree();
                t.refresh_list();
                if r == Refresh::ListsAndEditor {
                    t.refresh_editor();
                }
            }
            None => {}
        });
    }

    /// Saves typing that isn't saved yet.
    pub fn flush(&self) {
        self.scope_pending.flush();
        self.editor_pending.flush();
    }

    pub fn refresh(self: &Rc<Self>) {
        self.refresh_tree();
        self.refresh_right();
    }

    fn refresh_right(self: &Rc<Self>) {
        self.refresh_scope_panel();
        self.refresh_list();
        self.refresh_editor();
    }

    // ------------------------------------------------------------ tree

    fn refresh_tree(self: &Rc<Self>) {
        self.rebuilding.set(true);
        self.tree.remove_all();
        let mut rows = Vec::new();
        let m = self.model.borrow();
        let Some(c) = &m.config else {
            self.rebuilding.set(false);
            return;
        };

        let row = hbox(6);
        row.append(&gtk::Image::from_icon_name("globe-symbolic"));
        row.append(&label("Global"));
        self.tree.append(&row);
        rows.push(Sel::Global);

        fn walk(
            tab: &Rc<GesturesTab>,
            c: &Config,
            m: &Model,
            parent: Option<ScopeId>,
            depth: i32,
            rows: &mut Vec<Sel>,
        ) {
            for (id, s) in c.scopes.iter().filter(|(_, s)| s.parent == parent) {
                let row = hbox(4);
                row.set_margin_start(depth * 18);
                let has_children = c.scopes.iter().any(|(_, x)| x.parent == Some(id));
                let collapsed = m.collapsed.contains(&s.name.to_lowercase());
                if has_children {
                    let toggle = gtk::Button::with_label(if collapsed { "▸" } else { "▾" });
                    toggle.add_css_class("flat");
                    toggle.add_css_class("tree-toggle");
                    let (t, name) = (tab.clone(), s.name.to_lowercase());
                    toggle.connect_clicked(move |_| {
                        {
                            let mut m = t.model.borrow_mut();
                            if !m.collapsed.remove(&name) {
                                m.collapsed.insert(name.clone());
                            }
                        }
                        t.refresh_tree();
                    });
                    row.append(&toggle);
                } else {
                    let spacer = gtk::Box::new(Orientation::Horizontal, 0);
                    spacer.set_size_request(22, -1);
                    row.append(&spacer);
                }
                let icon = match s.kind {
                    ScopeKind::Group => "folder-symbolic",
                    ScopeKind::App(_) => "window-symbolic",
                };
                row.append(&gtk::Image::from_icon_name(icon));
                row.append(&label(&s.name));
                if s.gestures == Some(false) {
                    let l = dim("⊘ off");
                    l.set_tooltip_text(Some("Gestures are turned off here"));
                    row.append(&l);
                }
                if let Some(b) = s.gesture_button {
                    row.append(&dim(&format!(
                        "({})",
                        format!("{b:?}").trim_start_matches("BTN_").to_lowercase()
                    )));
                }
                tab.tree.append(&row);
                rows.push(Sel::Scope(s.name.clone()));
                if !collapsed {
                    walk(tab, c, m, Some(id), depth + 1, rows);
                }
            }
        }
        walk(self, c, &m, None, 0, &mut rows);

        let selected = rows.iter().position(|r| *r == m.sel).unwrap_or(0);
        drop(m);
        *self.tree_rows.borrow_mut() = rows;
        if let Some(r) = self.tree.row_at_index(selected as i32) {
            self.tree.select_row(Some(&r));
        }
        self.rebuilding.set(false);
    }

    fn add_scope(self: &Rc<Self>, app: bool) {
        let (base, container) = {
            let m = self.model.borrow();
            let Some(c) = &m.config else { return };
            // New entries go into the selected group (or the selected app's group).
            let container = m.scope_id().and_then(|id| match c.scopes.get(id).kind {
                ScopeKind::Group => Some(c.scopes.name(id).to_string()),
                ScopeKind::App(_) => c.scopes.get(id).parent.map(|p| c.scopes.name(p).to_string()),
            });
            let base = if app { "New app" } else { "New group" };
            let mut name = base.to_string();
            let mut n = 2;
            while c.scopes.find(&name).is_some() {
                name = format!("{base} {n}");
                n += 1;
            }
            (name, container)
        };
        let ok = self.change(
            &format!("Added \"{base}\". Rename it and set its windows above."),
            Refresh::Nothing,
            None,
            |e| {
                if app {
                    e.add_app(
                        &base,
                        container.as_deref(),
                        Some(&base.to_lowercase().replace(' ', "-")),
                    )
                } else {
                    e.add_group(&base, container.as_deref())
                }
            },
        );
        if ok {
            self.model.borrow_mut().sel = Sel::Scope(base);
            self.refresh();
        }
    }

    // ------------------------------------------------------------ scope panel

    fn refresh_scope_panel(self: &Rc<Self>) {
        self.scope_pending.reset();
        clear(&self.scope_panel);
        let m = self.model.borrow();
        let Some(c) = &m.config else {
            let err = label(&format!(
                "The config file has an error, so it can't be edited here until it's fixed:\n\n{}",
                m.error.as_deref().unwrap_or("?")
            ));
            err.add_css_class("error");
            err.set_wrap(true);
            self.scope_panel.append(&err);
            return;
        };
        let Some(id) = m.scope_id() else {
            self.scope_panel.append(&heading("Global"));
            self.scope_panel.append(&dim(
                "Gestures here apply in every window, unless a group or app changes or turns them off.",
            ));
            return;
        };
        let s = c.scopes.get(id);
        let is_app = matches!(s.kind, ScopeKind::App(_));
        // The current name: renaming changes it while this panel stays.
        let cur_name = Rc::new(RefCell::new(s.name.clone()));

        // Name and group.
        let row = hbox(8);
        row.append(&heading(if is_app { "App" } else { "Group" }));
        let name = gtk::Entry::new();
        name.set_text(&s.name);
        name.set_hexpand(true);
        row.append(&name);
        row.append(&label(if is_app { "in group" } else { "inside" }));
        let mut groups = vec!["(top level)".to_string()];
        let mut group_ids = vec![None];
        for (gid, g) in c.scopes.iter() {
            if matches!(g.kind, ScopeKind::Group) && gid != id && !c.scopes.is_within(gid, id) {
                groups.push(g.name.clone());
                group_ids.push(Some(gid));
            }
        }
        let group_names: Vec<&str> = groups.iter().map(String::as_str).collect();
        let group_dd = gtk::DropDown::from_strings(&group_names);
        group_dd.set_selected(group_ids.iter().position(|g| *g == s.parent).unwrap_or(0) as u32);
        row.append(&group_dd);
        self.scope_panel.append(&row);

        // Window rules (apps).
        let rules_box = vbox(4);
        let rule_entries: Rc<RefCell<Vec<(gtk::Entry, gtk::Entry, gtk::Box)>>> = Rc::default();
        let save_rules: Rc<dyn Fn()> = {
            let (t, entries, cn) = (self.clone(), rule_entries.clone(), cur_name.clone());
            Rc::new(move || {
                let rules: Vec<(Option<String>, Option<String>)> = entries
                    .borrow()
                    .iter()
                    .map(|(c, ti, _)| {
                        let opt = |s: glib::GString| Some(s.trim().to_string()).filter(|s| !s.is_empty());
                        (opt(c.text()), opt(ti.text()))
                    })
                    .filter(|(c, ti)| c.is_some() || ti.is_some())
                    .collect();
                let name = cn.borrow().clone();
                if rules == app_rules(&t.model.borrow().editor.text(), &name) {
                    return;
                }
                if rules.is_empty() {
                    t.error("Not saved: an app needs a window rule (a class and/or a title).");
                    return;
                }
                t.change(
                    &format!("Saved the windows of \"{name}\""),
                    Refresh::Nothing,
                    Some(&format!("rules:{id}")),
                    |e| e.set_app_matches(&name, &rules),
                );
            })
        };
        if is_app {
            let text = m.editor.text();
            let rules = app_rules(&text, &s.name);
            let header = hbox(8);
            header.append(&label("Windows:"));
            header.append(&dim(
                "class (whole class) and/or title (anywhere), regular expressions",
            ));
            rules_box.append(&header);
            let add_rule_row = {
                let rules_box = rules_box.clone();
                let entries = rule_entries.clone();
                let (t, save_rules) = (self.clone(), save_rules.clone());
                move |class: &str, title: &str| {
                    let r = hbox(6);
                    let ce = gtk::Entry::new();
                    ce.set_placeholder_text(Some("class"));
                    ce.set_text(class);
                    ce.set_hexpand(true);
                    let te = gtk::Entry::new();
                    te.set_placeholder_text(Some("title"));
                    te.set_text(title);
                    te.set_hexpand(true);
                    for e in [&ce, &te] {
                        let sr = save_rules.clone();
                        autosave::entry(e, &t.scope_pending, move || sr());
                    }
                    let rm = gtk::Button::from_icon_name("list-remove-symbolic");
                    rm.set_tooltip_text(Some("Remove this alternative"));
                    r.append(&ce);
                    r.append(&te);
                    r.append(&rm);
                    rules_box.append(&r);
                    entries.borrow_mut().push((ce, te, r.clone()));
                    let (entries, rules_box, sr) = (entries.clone(), rules_box.clone(), save_rules.clone());
                    rm.connect_clicked(move |_| {
                        {
                            let mut list = entries.borrow_mut();
                            if let Some(pos) = list.iter().position(|(_, _, b)| *b == r) {
                                let (_, _, b) = list.remove(pos);
                                rules_box.remove(&b);
                            }
                        }
                        sr();
                    });
                }
            };
            let add_rule_row = Rc::new(add_rule_row);
            for (cl, ti) in &rules {
                add_rule_row(cl.as_deref().unwrap_or(""), ti.as_deref().unwrap_or(""));
            }
            self.scope_panel.append(&rules_box);
            let buttons = hbox(6);
            let add_rule = gtk::Button::with_label("+ Alternative");
            let pick = gtk::Button::with_label("Pick window…");
            pick.set_tooltip_text(Some(
                "Move the pointer over the window you mean; its class is filled in",
            ));
            buttons.append(&add_rule);
            buttons.append(&pick);
            self.scope_panel.append(&buttons);
            let arr = add_rule_row.clone();
            add_rule.connect_clicked(move |_| arr("", ""));
            let (t, entries, sr) = (self.clone(), rule_entries.clone(), save_rules.clone());
            pick.connect_clicked(move |b| t.pick_window(b, entries.clone(), sr.clone()));
        }

        // App settings.
        let row = hbox(8);
        row.append(&label("Gestures here:"));
        let gest_dd = gtk::DropDown::from_strings(&["as enclosing", "on", "off"]);
        gest_dd.set_selected(match s.gestures {
            None => 0,
            Some(true) => 1,
            Some(false) => 2,
        });
        row.append(&gest_dd);
        row.append(&label("Gesture button:"));
        let mut btn_names = vec!["as enclosing"];
        btn_names.extend(BUTTONS);
        let btn_dd = gtk::DropDown::from_strings(&btn_names);
        let cur_btn = s
            .gesture_button
            .map(|b| format!("{b:?}").trim_start_matches("BTN_").to_lowercase());
        btn_dd.set_selected(
            cur_btn
                .and_then(|b| BUTTONS.iter().position(|x| *x == b))
                .map_or(0, |p| p as u32 + 1),
        );
        row.append(&btn_dd);
        self.scope_panel.append(&row);

        let row = hbox(8);
        let delete = gtk::Button::with_label("Delete…");
        delete.add_css_class("destructive-action");
        row.append(&delete);
        self.scope_panel.append(&row);
        drop(m);

        // Saving: each field on its own, as it's changed.
        let (t, cn, entry) = (self.clone(), cur_name.clone(), name.downgrade());
        autosave::entry(&name, &self.scope_pending, move || {
            let Some(entry) = entry.upgrade() else { return };
            let new = entry.text().trim().to_string();
            let old = cn.borrow().clone();
            if new == old {
                return;
            }
            let ok = t.change(
                &format!("Renamed \"{old}\" to \"{new}\""),
                Refresh::ListsAndEditor,
                Some(&format!("scope-name:{id}")),
                |e| e.rename_scope(&old, &new),
            );
            if ok {
                *cn.borrow_mut() = new.clone();
                let mut m = t.model.borrow_mut();
                if m.sel == Sel::Scope(old) {
                    m.sel = Sel::Scope(new);
                }
            }
        });
        let (t, cn) = (self.clone(), cur_name.clone());
        group_dd.connect_selected_notify(move |dd| {
            let group = group_ids.get(dd.selected() as usize).copied().flatten();
            let name = cn.borrow().clone();
            let group_name = {
                let m = t.model.borrow();
                group.and_then(|g| m.config.as_ref().map(|c| c.scopes.name(g).to_string()))
            };
            let into = group_name
                .as_deref()
                .map_or("the top level".to_string(), |g| format!("\"{g}\""));
            t.change(
                &format!("Moved \"{name}\" into {into}"),
                Refresh::Nothing,
                None,
                |e| e.move_scope(&name, group_name.as_deref()),
            );
            // Also after a refusal, so the drop-down shows the truth again.
            t.refresh_soon(Refresh::All);
        });
        let (t, cn) = (self.clone(), cur_name.clone());
        gest_dd.connect_selected_notify(move |dd| {
            let (gestures, what) = match dd.selected() {
                1 => (Some(true), "on"),
                2 => (Some(false), "off"),
                _ => (None, "as in the enclosing group"),
            };
            let name = cn.borrow().clone();
            t.change(
                &format!("Gestures in \"{name}\": {what}"),
                Refresh::Lists,
                None,
                |e| e.set_scope_gestures(&name, gestures),
            );
        });
        let (t, cn) = (self.clone(), cur_name.clone());
        btn_dd.connect_selected_notify(move |dd| {
            let button = match dd.selected() {
                0 => None,
                n => BUTTONS.get(n as usize - 1).copied(),
            };
            let name = cn.borrow().clone();
            t.change(
                &format!(
                    "Gesture button in \"{name}\": {}",
                    button.unwrap_or("as in the enclosing group")
                ),
                Refresh::Lists,
                None,
                |e| e.set_scope_button(&name, button),
            );
        });
        let t = self.clone();
        delete.connect_clicked(move |_| {
            let name = cur_name.borrow().clone();
            t.delete_scope(&name, is_app)
        });
    }

    fn pick_window(
        self: &Rc<Self>,
        button: &gtk::Button,
        entries: Rc<RefCell<Vec<(gtk::Entry, gtk::Entry, gtk::Box)>>>,
        save_rules: Rc<dyn Fn()>,
    ) {
        let remaining = Rc::new(Cell::new(3));
        button.set_sensitive(false);
        self.say("Move the pointer over the window you mean… 3");
        let (t, b) = (self.clone(), button.clone());
        glib::timeout_add_seconds_local(1, move || {
            remaining.set(remaining.get() - 1);
            if remaining.get() > 0 {
                t.say(&format!(
                    "Move the pointer over the window you mean… {}",
                    remaining.get()
                ));
                return glib::ControlFlow::Continue;
            }
            let (t, b, entries, save_rules) = (t.clone(), b.clone(), entries.clone(), save_rules.clone());
            glib::spawn_future_local(async move {
                let res = gio::spawn_blocking(client::window).await;
                b.set_sensitive(true);
                match res {
                    Ok(Ok((class, title))) if !class.is_empty() => {
                        {
                            let list = entries.borrow();
                            if let Some((ce, _, _)) =
                                list.iter().find(|(c, _, _)| c.text().is_empty()).or(list.first())
                            {
                                ce.set_text(&regex_escape(&class));
                            }
                        }
                        save_rules();
                        t.say(&format!(
                            "Picked class \"{class}\" (title: \"{title}\"); add a title to narrow it down."
                        ));
                    }
                    Ok(Ok(_)) => t.error("No window information: is restroke running under Hyprland?"),
                    Ok(Err(e)) => t.error(&format!("{e:#}")),
                    Err(_) => t.error("couldn't ask the daemon"),
                }
            });
            glib::ControlFlow::Break
        });
    }

    fn delete_scope(self: &Rc<Self>, name: &str, is_app: bool) {
        let Some(window) = self.window() else { return };
        let describe = |mode| {
            let p = self.model.borrow().editor.delete_preview(name, mode);
            let mut lines = Vec::new();
            if p.scopes.len() > 1 {
                lines.push(format!("Groups/apps: {}", p.scopes.join(", ")));
            }
            if !p.gestures.is_empty() {
                lines.push(format!("Gestures: {}", p.gestures.join(", ")));
            }
            if !p.overrides.is_empty() {
                lines.push(format!("Overrides: {}", p.overrides.join(", ")));
            }
            if lines.is_empty() {
                "Nothing else is affected.".to_string()
            } else {
                lines.join("\n")
            }
        };
        let (buttons, detail): (Vec<&str>, String) = if is_app {
            (
                vec!["Cancel", "Delete"],
                format!("This also removes:\n{}", describe(DeleteMode::WithContents)),
            )
        } else {
            (
                vec!["Cancel", "Move contents up", "Delete with contents"],
                format!(
                    "Move contents up: its apps, groups and gestures move to the enclosing group.\n\n\
                     Delete with contents removes:\n{}",
                    describe(DeleteMode::WithContents)
                ),
            )
        };
        let dialog = gtk::AlertDialog::builder()
            .modal(true)
            .message(format!("Delete \"{name}\"?"))
            .detail(detail)
            .buttons(buttons)
            .cancel_button(0)
            .default_button(0)
            .build();
        let (t, name) = (self.clone(), name.to_string());
        dialog.choose(Some(&window), gio::Cancellable::NONE, move |res| {
            let mode = match (res, is_app) {
                (Ok(1), true) => DeleteMode::WithContents,
                (Ok(1), false) => DeleteMode::MoveContentsUp,
                (Ok(2), false) => DeleteMode::WithContents,
                _ => return,
            };
            let ok = t.change(&format!("Deleted \"{name}\""), Refresh::Nothing, None, |e| {
                e.delete_scope(&name, mode).map(|_| ())
            });
            if ok {
                t.model.borrow_mut().sel = Sel::Global;
                t.refresh();
            }
        });
    }

    // ------------------------------------------------------------ list

    fn refresh_list(self: &Rc<Self>) {
        self.rebuilding.set(true);
        self.list.remove_all();
        let m = self.model.borrow();
        let Some(c) = &m.config else {
            self.rebuilding.set(false);
            return;
        };
        let sel = m.scope_id();
        let chain = m.chain();
        // Own gestures first, then inherited ones from the closest scope out.
        let mut items: Vec<(usize, usize)> = c
            .gestures
            .iter()
            .enumerate()
            .filter_map(|(i, g)| match g.scope {
                s if s == sel => Some((i, 0)),
                None => Some((i, chain.len() + 1)),
                Some(s) => chain.iter().position(|&x| x == s).map(|p| (i, p + 1)),
            })
            .collect();
        items.sort_by_key(|&(i, depth)| (depth, i));

        let mut rows = Vec::new();
        for (i, _) in items {
            let g = &c.gestures[i];
            let row = hbox(10);
            row.set_margin_top(3);
            row.set_margin_bottom(3);
            let pts = g.strokes.first().map(thumb::stroke_points).unwrap_or_default();
            row.append(&thumb::thumbnail(pts, 36));
            let text = vbox(0);
            let name_row = hbox(6);
            name_row.append(&label(&g.name));
            if g.scope != sel {
                let from = g
                    .scope
                    .map_or("global".to_string(), |s| c.scopes.name(s).to_string());
                name_row.append(&dim(&format!("from {from}")));
            }
            if g.strokes.len() > 1 {
                name_row.append(&dim(&format!("· {} shapes", g.strokes.len())));
            }
            if g.strokes.is_empty() {
                let l = dim("· no shape yet");
                l.add_css_class("warning");
                name_row.append(&l);
            }
            text.append(&name_row);
            let (action_text, faded) = match here(g, sel, &chain) {
                Here::Own(Some(a)) | Here::Inherited(a) => (a, false),
                Here::Own(None) => ("no action".to_string(), true),
                Here::Overridden(a) => (format!("{a}   (changed here)"), false),
                Here::Off => ("off here".to_string(), true),
                Here::Disabled => ("disabled".to_string(), true),
                Here::NoAction => ("no action yet".to_string(), true),
            };
            let al = dim(&action_text);
            al.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.append(&al);
            text.set_hexpand(true);
            row.append(&text);
            if faded {
                row.set_opacity(0.55);
            }
            self.list.append(&row);
            rows.push(i);
        }
        let selected = m.gesture.and_then(|g| rows.iter().position(|&r| r == g));
        drop(m);
        *self.list_rows.borrow_mut() = rows;
        match selected.and_then(|p| self.list.row_at_index(p as i32)) {
            Some(r) => self.list.select_row(Some(&r)),
            None => self.model.borrow_mut().gesture = None,
        }
        self.rebuilding.set(false);
    }

    fn new_gesture(self: &Rc<Self>) {
        let scope = match &self.model.borrow().sel {
            Sel::Global => None,
            Sel::Scope(s) => Some(s.clone()),
        };
        let mut idx = None;
        let ok = self.change(
            "New gesture: name it, choose an action (that enables it) and record its shape. Changes are saved as you make them.",
            Refresh::Nothing,
            None,
            |e| {
                idx = Some(e.add_gesture("New gesture", scope.as_deref(), None, &[])?);
                Ok(())
            },
        );
        if ok {
            self.model.borrow_mut().gesture = idx;
            self.focus_name.set(true);
            self.refresh();
        }
    }

    // ------------------------------------------------------------ editor

    fn refresh_editor(self: &Rc<Self>) {
        self.editor_pending.reset();
        clear(&self.editor);
        let m = self.model.borrow();
        let (Some(c), Some(i)) = (&m.config, m.gesture) else {
            if m.config.is_some() {
                self.editor.append(&dim("Select a gesture to edit it."));
            }
            return;
        };
        let g = &c.gestures[i];
        let sel = m.scope_id();
        let inherited = g.scope != sel;
        let sel_name = sel.map(|s| c.scopes.name(s).to_string());

        // Name, enabled, where it belongs.
        let row = hbox(8);
        row.append(&heading("Gesture"));
        let name = gtk::Entry::new();
        name.set_text(&g.name);
        name.set_hexpand(true);
        row.append(&name);
        let enabled = gtk::CheckButton::with_label("Enabled");
        enabled.set_active(g.enabled);
        set_enabled_sensitivity(&enabled, g.action.is_some());
        row.append(&enabled);
        self.editor.append(&row);
        // Where the gesture belongs; for its own view it can be moved.
        let mut places = vec!["global (every window)".to_string()];
        let mut place_ids: Vec<Option<ScopeId>> = vec![None];
        for (sid, sc) in c.scopes.iter() {
            places.push(sc.name.clone());
            place_ids.push(Some(sid));
        }
        let place_dd = gtk::DropDown::from_strings(&places.iter().map(String::as_str).collect::<Vec<_>>());
        place_dd.set_selected(place_ids.iter().position(|p| *p == g.scope).unwrap_or(0) as u32);
        let row = hbox(8);
        row.append(&dim("Belongs to:"));
        if inherited {
            let from = g.scope.map_or("global (every window)".to_string(), |s| {
                c.scopes.name(s).to_string()
            });
            row.append(&dim(&from));
        } else {
            row.append(&place_dd);
        }
        self.editor.append(&row);

        // Inherited gestures: what happens in the selected group/app.
        let here_choice = Rc::new(Cell::new(0u8)); // 0 inherited, 1 own action, 2 off
        let mut here_buttons = Vec::new();

        let action_spec_shown: Option<ActionSpec> = if inherited {
            let s = sel.expect("inherited implies a selection");
            let ov = g.overrides.iter().find(|(o, _)| *o == s).map(|(_, a)| a.clone());
            let row = hbox(10);
            row.append(&label(&format!("In {}:", sel_name.as_deref().unwrap_or("?"))));
            // A segmented control: linked toggle buttons in one group.
            let r_inh = gtk::ToggleButton::with_label("as inherited");
            let r_own = gtk::ToggleButton::with_label("own action");
            let r_off = gtk::ToggleButton::with_label("off");
            r_own.set_group(Some(&r_inh));
            r_off.set_group(Some(&r_inh));
            here_choice.set(match &ov {
                None => 0,
                Some(Some(_)) => 1,
                Some(None) => 2,
            });
            [&r_inh, &r_own, &r_off][here_choice.get() as usize].set_active(true);
            let segmented = hbox(0);
            segmented.add_css_class("linked");
            segmented.append(&r_inh);
            segmented.append(&r_own);
            segmented.append(&r_off);
            row.append(&segmented);
            self.editor.append(&row);
            here_buttons = vec![(r_inh, 0u8), (r_own, 1), (r_off, 2)];
            match ov {
                Some(Some(a)) => Some(spec_of(&a)),
                _ => g
                    .action_in(&m.chain())
                    .map(spec_of)
                    .or_else(|| g.action.as_ref().map(spec_of)),
            }
        } else {
            g.action.as_ref().map(spec_of)
        };

        // Action.
        let action_row = hbox(8);
        action_row.append(&label("Action:"));
        let types: Vec<&str> = if inherited {
            ACTION_TYPES[..4].to_vec()
        } else {
            ACTION_TYPES.to_vec()
        };
        let type_dd = gtk::DropDown::from_strings(&types);
        let value = gtk::Entry::new();
        value.set_hexpand(true);
        let capture = gtk::Button::with_label("Press keys…");
        capture.set_tooltip_text(Some("Click, then press the key combination"));
        let button_dd = gtk::DropDown::from_strings(&BUTTONS);
        let (ty, val) = match &action_spec_shown {
            Some(ActionSpec::Command(c)) => (0, c.clone()),
            Some(ActionSpec::Key(k)) => (1, k.clone()),
            Some(ActionSpec::Keys(ks)) => (2, ks.join(", ")),
            Some(ActionSpec::Button(b)) => {
                button_dd.set_selected(BUTTONS.iter().position(|x| *x == b).unwrap_or(1) as u32);
                (3, String::new())
            }
            // No action (yet): offer a command, ready to type.
            None => (0, String::new()),
        };
        type_dd.set_selected(ty);
        value.set_text(&val);
        action_row.append(&type_dd);
        action_row.append(&value);
        action_row.append(&capture);
        action_row.append(&button_dd);
        if inherited {
            // Only an own action here is edited here.
            action_row.set_sensitive(here_choice.get() == 1);
        }
        self.editor.append(&action_row);
        let update_visibility = {
            let (value, capture, button_dd) = (value.clone(), capture.clone(), button_dd.clone());
            move |ty: u32| {
                value.set_visible(ty <= 2);
                capture.set_visible(ty == 1 || ty == 2);
                button_dd.set_visible(ty == 3);
                value.set_placeholder_text(Some(match ty {
                    0 => "shell command, e.g. notify-send hello",
                    1 => "key combination, e.g. ctrl+shift+t",
                    2 => "key combinations, e.g. ctrl+l, f6",
                    _ => "",
                }));
            }
        };
        update_visibility(ty);

        // Delete.
        let row = hbox(8);
        let delete = gtk::Button::with_label("Delete gesture…");
        delete.add_css_class("destructive-action");
        row.append(&delete);
        if inherited {
            row.append(&dim("Name, Enabled and Delete apply to the gesture everywhere."));
        }
        self.editor.append(&row);

        // Shapes.
        let row = hbox(8);
        let shapes_label = label("Shapes:");
        shapes_label.set_valign(Align::Start);
        shapes_label.set_margin_top(8);
        row.append(&shapes_label);
        let shapes = gtk::FlowBox::new();
        shapes.set_selection_mode(gtk::SelectionMode::None);
        shapes.set_max_children_per_line(12);
        shapes.set_homogeneous(false);
        shapes.set_halign(Align::Start);
        shapes.set_valign(Align::Start);
        for (v, s) in g.strokes.iter().enumerate() {
            let cell = vbox(2);
            cell.append(&thumb::thumbnail(thumb::stroke_points(s), 56));
            let rm = gtk::Button::from_icon_name("edit-delete-symbolic");
            rm.add_css_class("flat");
            rm.set_tooltip_text(Some("Remove this shape"));
            let t = self.clone();
            rm.connect_clicked(move |_| {
                t.change("Removed a shape", Refresh::All, None, |e| e.remove_stroke(i, v));
            });
            cell.append(&rm);
            shapes.insert(&cell, -1);
        }
        row.append(&shapes);
        let record = gtk::Button::with_label("+ Record shape");
        record.set_valign(Align::Start);
        record.set_margin_top(4);
        row.append(&record);
        if g.strokes.is_empty() {
            row.append(&dim(
                "No shape yet: record one, drawing with the gesture button anywhere on screen.",
            ));
        }
        self.editor.append(&row);
        drop(m);

        let t = self.clone();
        record.connect_clicked(move |b| t.record(b, i));
        let t = self.clone();
        delete.connect_clicked(move |_| {
            let name = g_name(&t.model.borrow(), i);
            t.delete_gesture(i, &name)
        });

        // Saving: each field on its own, as it's changed.
        let (t, entry) = (self.clone(), name.downgrade());
        autosave::entry(&name, &self.editor_pending, move || {
            let Some(entry) = entry.upgrade() else { return };
            let new = entry.text().trim().to_string();
            let old = g_name(&t.model.borrow(), i);
            if new != old {
                t.change(
                    &format!("Renamed \"{old}\" to \"{new}\""),
                    Refresh::Lists,
                    Some(&format!("gesture-name:{i}")),
                    |e| e.rename_gesture(i, &new),
                );
            }
        });
        let t = self.clone();
        enabled.connect_toggled(move |b| {
            let on = b.is_active();
            let Some((cur, name)) = t.with_gesture(i, |g| (g.enabled, g.name.clone())) else {
                return;
            };
            if on != cur {
                let what = if on { "Enabled" } else { "Disabled" };
                t.change(&format!("{what} \"{name}\""), Refresh::Lists, None, |e| {
                    e.set_gesture_enabled(i, on)
                });
            }
        });
        let t = self.clone();
        place_dd.connect_selected_notify(move |dd| {
            let place = place_ids.get(dd.selected() as usize).copied().flatten();
            let Some((scope, name)) = t.with_gesture(i, |g| (g.scope, g.name.clone())) else {
                return;
            };
            if place == scope {
                return;
            }
            let place_name = {
                let m = t.model.borrow();
                place.and_then(|p| m.config.as_ref().map(|c| c.scopes.name(p).to_string()))
            };
            let to = place_name
                .as_deref()
                .map_or("global".to_string(), |p| format!("\"{p}\""));
            let ok = t.change(
                &format!("Moved \"{name}\" to {to}"),
                Refresh::Nothing,
                None,
                |e| e.set_gesture_scope(i, place_name.as_deref()),
            );
            if ok {
                // Follow the gesture to where it belongs now.
                let mut m = t.model.borrow_mut();
                m.sel = place_name.map_or(Sel::Global, Sel::Scope);
                m.gesture = Some(i);
            }
            t.refresh_soon(Refresh::All);
        });

        // The action shown, or a hint for what's missing.
        let read_spec: Rc<dyn Fn() -> Result<Option<ActionSpec>, &'static str>> = {
            let (type_dd, value, button_dd) = (type_dd.clone(), value.downgrade(), button_dd.clone());
            Rc::new(move || {
                let text = value
                    .upgrade()
                    .map(|v| v.text().trim().to_string())
                    .unwrap_or_default();
                let ty = type_dd.selected();
                if ty <= 2 && text.is_empty() {
                    return Err(match ty {
                        0 => "Type the command to run; it's saved as you type.",
                        1 => "Click \"Press keys…\" and press the key combination, or type it.",
                        _ => "Click \"Press keys…\" and press each key combination, or type them.",
                    });
                }
                Ok(match ty {
                    0 => Some(ActionSpec::Command(text)),
                    1 => Some(ActionSpec::Key(text)),
                    2 => Some(ActionSpec::Keys(
                        text.split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string)
                            .collect(),
                    )),
                    3 => Some(ActionSpec::Button(
                        BUTTONS[button_dd.selected() as usize].to_string(),
                    )),
                    _ => None,
                })
            })
        };
        // Saves the action (own gesture) or what happens in the selected
        // group/app (inherited gesture).
        let save_action: Rc<dyn Fn()> = {
            let (t, read_spec, here_choice, enabled) = (
                self.clone(),
                read_spec.clone(),
                here_choice.clone(),
                enabled.clone(),
            );
            Rc::new(move || {
                let Some((name, action, overrides)) = t.with_gesture(i, |g| {
                    let overrides: Vec<(ScopeId, OverrideSpec)> = g
                        .overrides
                        .iter()
                        .map(|(s, a)| {
                            (
                                *s,
                                a.as_ref()
                                    .map_or(OverrideSpec::Off, |a| OverrideSpec::Action(spec_of(a))),
                            )
                        })
                        .collect();
                    (g.name.clone(), g.action.as_ref().map(spec_of), overrides)
                }) else {
                    return;
                };
                if inherited {
                    let scope = sel_name.clone().expect("inherited implies a selection");
                    let sid = sel.expect("inherited implies a selection");
                    let ov = match here_choice.get() {
                        0 => None,
                        2 => Some(OverrideSpec::Off),
                        _ => match read_spec() {
                            Ok(Some(spec)) => Some(OverrideSpec::Action(spec)),
                            Ok(None) => return,
                            Err(hint) => return t.say(hint),
                        },
                    };
                    let current = overrides.into_iter().find(|(o, _)| *o == sid).map(|(_, a)| a);
                    if ov == current {
                        return;
                    }
                    let what = match &ov {
                        None => "as inherited",
                        Some(OverrideSpec::Off) => "off",
                        Some(OverrideSpec::Action(_)) => "own action",
                    };
                    t.change(
                        &format!("\"{name}\" in \"{scope}\": {what}"),
                        Refresh::Lists,
                        Some(&format!("override:{i}:{sid}")),
                        |e| e.set_override(i, &scope, ov),
                    );
                    return;
                }
                let spec = match read_spec() {
                    Ok(s) => s,
                    Err(hint) => return t.say(hint),
                };
                let current = action;
                if spec == current {
                    return;
                }
                // Giving an action to a gesture that had none enables it.
                let enable = spec.is_some() && current.is_none();
                let what = match (&spec, enable) {
                    (None, _) => format!("\"{name}\" has no action, so it's disabled"),
                    (Some(_), true) => format!("Saved the action of \"{name}\"; it's enabled now"),
                    (Some(_), false) => format!("Saved the action of \"{name}\""),
                };
                let has_action = spec.is_some();
                let ok = t.change(&what, Refresh::Lists, Some(&format!("action:{i}")), |e| {
                    e.set_gesture_action(i, spec)?;
                    if enable {
                        e.set_gesture_enabled(i, true)?;
                    }
                    Ok(())
                });
                if ok && let Some(on) = t.with_gesture(i, |g| g.enabled) {
                    // Its handler sees no difference with the config.
                    enabled.set_active(on);
                    set_enabled_sensitivity(&enabled, has_action);
                }
            })
        };
        let commit_value = {
            let sa = save_action.clone();
            autosave::entry(&value, &self.editor_pending, move || sa())
        };
        let (sa, last_ty, v) = (save_action.clone(), Cell::new(ty), value.clone());
        type_dd.connect_selected_notify(move |dd| {
            let ty = dd.selected();
            let prev = last_ty.replace(ty);
            update_visibility(ty);
            // A command and key names don't make sense as each other.
            if ty <= 2 && prev <= 2 && (ty == 0) != (prev == 0) {
                v.set_text("");
            }
            sa();
        });
        let sa = save_action.clone();
        button_dd.connect_selected_notify(move |_| sa());
        self.setup_key_capture(&capture, &value, &type_dd, commit_value);
        for (b, v) in here_buttons {
            let (hc, sa, row, t) = (
                here_choice.clone(),
                save_action.clone(),
                action_row.clone(),
                self.clone(),
            );
            b.connect_toggled(move |b| {
                if b.is_active() {
                    hc.set(v);
                    row.set_sensitive(v == 1);
                    sa();
                    // Show the action that applies now.
                    if v != 1 {
                        t.refresh_soon(Refresh::ListsAndEditor);
                    }
                }
            });
        }

        if self.focus_name.replace(false) {
            name.grab_focus();
        }
    }

    /// Looks at the gesture `i` as it is in the config now.
    fn with_gesture<R>(&self, i: usize, f: impl FnOnce(&Gesture) -> R) -> Option<R> {
        self.model.borrow().config.as_ref()?.gestures.get(i).map(f)
    }

    fn setup_key_capture(
        &self,
        button: &gtk::Button,
        entry: &gtk::Entry,
        type_dd: &gtk::DropDown,
        commit: Rc<dyn Fn()>,
    ) {
        let capturing = Rc::new(Cell::new(false));
        let keys = gtk::EventControllerKey::new();
        let (c, b) = (capturing.clone(), button.clone());
        button.connect_clicked(move |b2| {
            c.set(true);
            b2.set_label("Press a key combination…");
            b2.grab_focus();
            let _ = &b;
        });
        let (c, b, e, dd) = (capturing.clone(), button.clone(), entry.clone(), type_dd.clone());
        keys.connect_key_pressed(move |_, _keyval, keycode, state| {
            if !c.get() {
                return glib::Propagation::Proceed;
            }
            let Some(name) = key_name(keycode) else {
                return glib::Propagation::Stop;
            };
            if [
                "leftctrl",
                "rightctrl",
                "leftshift",
                "rightshift",
                "leftalt",
                "rightalt",
                "leftmeta",
                "rightmeta",
            ]
            .contains(&name.as_str())
            {
                return glib::Propagation::Stop; // wait for the actual key
            }
            let mut parts = Vec::new();
            if state.contains(gdk::ModifierType::CONTROL_MASK) {
                parts.push("ctrl".to_string());
            }
            if state.contains(gdk::ModifierType::SHIFT_MASK) {
                parts.push("shift".to_string());
            }
            if state.contains(gdk::ModifierType::ALT_MASK) {
                parts.push("alt".to_string());
            }
            if state.contains(gdk::ModifierType::SUPER_MASK) {
                parts.push("super".to_string());
            }
            parts.push(name);
            let combo = parts.join("+");
            if dd.selected() == 2 && !e.text().trim().is_empty() {
                e.set_text(&format!("{}, {combo}", e.text().trim()));
            } else {
                e.set_text(&combo);
            }
            c.set(false);
            b.set_label("Press keys…");
            commit();
            glib::Propagation::Stop
        });
        button.add_controller(keys);
    }

    fn record(self: &Rc<Self>, button: &gtk::Button, i: usize) {
        if let Some(cancel) = self.recording.borrow_mut().take() {
            let _ = cancel.shutdown(std::net::Shutdown::Both);
            button.set_label("+ Record shape");
            self.say("Recording cancelled");
            return;
        }
        let rec = match client::Recording::start() {
            Ok(r) => r,
            Err(e) => {
                self.error(&format!("Can't record: {e:#}"));
                return;
            }
        };
        if let Ok(c) = rec.canceller() {
            *self.recording.borrow_mut() = Some(c);
        }
        button.set_label("Cancel recording");
        self.say("Draw the gesture now, with the gesture button (anywhere on screen)…");
        let (t, b) = (self.clone(), button.clone());
        glib::spawn_future_local(async move {
            let res = gio::spawn_blocking(move || rec.wait()).await;
            let was_recording = t.recording.borrow_mut().take().is_some();
            b.set_label("+ Record shape");
            match res {
                Ok(Ok(resp)) => {
                    let Some(points) = resp.points else { return };
                    let min = t.model.borrow().config.as_ref().map_or(0.7, |c| c.min_score);
                    let name = g_name(&t.model.borrow(), i);
                    let similar: Vec<String> = resp
                        .similar
                        .iter()
                        .filter(|(n, s)| *s > min && !n.starts_with(&name))
                        .map(|(n, s)| format!("\"{n}\" ({s:.2})"))
                        .collect();
                    if t.change("Added the shape", Refresh::All, None, |e| {
                        e.add_stroke(i, &points)
                    }) && !similar.is_empty()
                    {
                        t.error(&format!(
                            "Added. Note: it also looks like {}; the best match wins.",
                            similar.join(", ")
                        ));
                    }
                }
                Ok(Err(_)) if !was_recording => {}
                Ok(Err(e)) => t.error(&format!("Recording failed: {e:#}")),
                Err(_) => t.error("Recording failed"),
            }
        });
    }

    fn delete_gesture(self: &Rc<Self>, i: usize, name: &str) {
        let Some(window) = self.window() else { return };
        let dialog = gtk::AlertDialog::builder()
            .modal(true)
            .message(format!("Delete the gesture \"{name}\"?"))
            .detail("It's removed everywhere, including its shapes and overrides. Undo can bring it back.")
            .buttons(["Cancel", "Delete"])
            .cancel_button(0)
            .default_button(0)
            .build();
        let (t, name) = (self.clone(), name.to_string());
        dialog.choose(Some(&window), gio::Cancellable::NONE, move |res| {
            if res == Ok(1)
                && t.change(&format!("Deleted \"{name}\""), Refresh::Nothing, None, |e| {
                    e.delete_gesture(i)
                })
            {
                t.model.borrow_mut().gesture = None;
                t.refresh();
            }
        });
    }
}

fn g_name(m: &Model, i: usize) -> String {
    m.config
        .as_ref()
        .and_then(|c| c.gestures.get(i))
        .map_or(String::new(), |g| g.name.clone())
}

/// Linux key name for a hardware keycode (evdev + 8).
fn key_name(keycode: u32) -> Option<String> {
    let code = keycode.checked_sub(8)?;
    let name = format!("{:?}", evdev::KeyCode::new(code as u16));
    Some(name.strip_prefix("KEY_")?.to_lowercase())
}

fn regex_escape(s: &str) -> String {
    regex::escape(s).replace("\\-", "-")
}

/// An app's match rules as (class, title) pairs, read from the config text.
fn app_rules(text: &str, app: &str) -> Vec<(Option<String>, Option<String>)> {
    let Ok(doc) = text.parse::<toml_edit::DocumentMut>() else {
        return Vec::new();
    };
    let Some(apps) = doc.get("app").and_then(|a| a.as_array_of_tables()) else {
        return Vec::new();
    };
    let Some(t) = apps.iter().find(|t| {
        t.get("name")
            .and_then(|v| v.as_str())
            .is_some_and(|n| n.to_lowercase() == app.to_lowercase())
    }) else {
        return Vec::new();
    };
    let one = |v: &dyn toml_edit::TableLike| {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_string);
        (s("class"), s("title"))
    };
    match t.get("match") {
        Some(item) => {
            if let Some(tl) = item.as_table_like() {
                vec![one(tl)]
            } else if let Some(arr) = item.as_array() {
                arr.iter()
                    .filter_map(|v| v.as_inline_table())
                    .map(|t| one(t))
                    .collect()
            } else if let Some(aot) = item.as_array_of_tables() {
                aot.iter().map(|t| one(t)).collect()
            } else {
                Vec::new()
            }
        }
        None => Vec::new(),
    }
}

/// Asks the daemon to reload, in the background, then calls `done` with a
/// note to show after "Saved …" and whether it's a failure.
pub fn reload_daemon(done: impl FnOnce(&str, bool) + 'static) {
    glib::spawn_future_local(async move {
        let (note, failed) = match gio::spawn_blocking(client::reload).await {
            Ok(Ok(Some(_))) => (" · restroke reloaded".to_string(), false),
            Ok(Ok(None)) => (
                " · restroke isn't running; it uses this when started".to_string(),
                false,
            ),
            Ok(Err(e)) => (format!(" · but restroke couldn't reload it: {e:#}"), true),
            Err(_) => (String::new(), false),
        };
        done(&note, failed);
    });
}

pub const RELOAD_INTERVAL: Duration = Duration::from_secs(2);
