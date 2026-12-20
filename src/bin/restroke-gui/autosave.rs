//! Saving as you edit. Choices (drop-downs, check boxes) are saved at once;
//! text fields when Enter is pressed, when they lose focus, and after a short
//! pause in typing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;

/// How long typing has to pause before a text field is saved.
pub const TYPING_PAUSE: Duration = Duration::from_millis(800);

/// The save functions of a panel's text fields, so that unsaved typing can
/// be saved before the panel is rebuilt.
#[derive(Default)]
pub struct Pending(RefCell<Vec<Rc<dyn Fn()>>>);

impl Pending {
    /// Saves whatever was typed and not saved yet.
    pub fn flush(&self) {
        let all: Vec<_> = self.0.borrow().clone();
        for save in all {
            save();
        }
    }

    /// Flushes, then forgets the fields (before rebuilding the panel).
    pub fn reset(&self) {
        self.flush();
        self.0.borrow_mut().clear();
    }
}

/// Calls `save` after edits of `entry` (Enter, focus leaving, a pause in
/// typing), at most once per edit. Returns a function that saves now if
/// there's an unsaved edit, e.g. after setting the text in code.
pub fn entry(entry: &gtk::Entry, pending: &Pending, save: impl Fn() + 'static) -> Rc<dyn Fn()> {
    let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let dirty = Rc::new(Cell::new(false));
    let commit: Rc<dyn Fn()> = {
        let (timer, dirty) = (timer.clone(), dirty.clone());
        Rc::new(move || {
            let t = timer.borrow_mut().take();
            if let Some(t) = t {
                t.remove();
            }
            if dirty.replace(false) {
                save();
            }
        })
    };
    let (c, t) = (commit.clone(), timer.clone());
    entry.connect_changed(move |_| {
        dirty.set(true);
        let old = t.borrow_mut().take();
        if let Some(old) = old {
            old.remove();
        }
        let (c, t2) = (c.clone(), t.clone());
        let id = glib::timeout_add_local_once(TYPING_PAUSE, move || {
            // Fired: forget the id (removing it now would be an error).
            t2.borrow_mut().take();
            c();
        });
        *t.borrow_mut() = Some(id);
    });
    let c = commit.clone();
    entry.connect_activate(move |_| c());
    let focus = gtk::EventControllerFocus::new();
    let c = commit.clone();
    focus.connect_leave(move |_| c());
    entry.add_controller(focus);
    pending.0.borrow_mut().push(commit.clone());
    commit
}

/// Wraps `f` so that a burst of calls (e.g. clicking a spin button's +)
/// runs it once, after a pause (or when `pending` is flushed).
pub fn debounced(pending: &Pending, f: impl Fn() + 'static) -> Rc<dyn Fn()> {
    let timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
    let f = Rc::new(f);
    let flush = {
        let (f, timer) = (f.clone(), timer.clone());
        move || {
            let t = timer.borrow_mut().take();
            if let Some(t) = t {
                t.remove();
                f();
            }
        }
    };
    pending.0.borrow_mut().push(Rc::new(flush));
    Rc::new(move || {
        let old = timer.borrow_mut().take();
        if let Some(old) = old {
            old.remove();
        }
        let (f, t2) = (f.clone(), timer.clone());
        let id = glib::timeout_add_local_once(TYPING_PAUSE, move || {
            t2.borrow_mut().take();
            f();
        });
        *timer.borrow_mut() = Some(id);
    })
}
