//! The Test tab: the live view of `restroke test`, plus a check for
//! gestures whose shapes are similar enough to be confused.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{Align, Orientation, glib};
use restroke::ipc::StrokeReport;
use restroke::stroke::Stroke;

use crate::client;
use crate::model::Model;
use crate::thumb;

pub struct TestTab {
    pub root: gtk::Box,
    model: Rc<RefCell<Model>>,
    dry_run: gtk::CheckButton,
    status: gtk::Label,
    reports: gtk::ListBox,
    similar: gtk::ListBox,
    /// Ends the current watch.
    cancel: RefCell<Option<std::os::unix::net::UnixStream>>,
    inbox: Arc<Mutex<Vec<Result<StrokeReport, String>>>>,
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

impl TestTab {
    pub fn new(model: Rc<RefCell<Model>>) -> Rc<TestTab> {
        let dry_run = gtk::CheckButton::with_label("Don't run actions while testing");
        dry_run.set_active(true);
        let status = dim("");
        let clear = gtk::Button::with_label("Clear");
        let top = gtk::Box::new(Orientation::Horizontal, 12);
        top.append(&dry_run);
        top.append(&status);
        status.set_hexpand(true);
        top.append(&clear);

        let reports = gtk::ListBox::new();
        reports.set_selection_mode(gtk::SelectionMode::None);
        let placeholder = dim("Draw gestures anywhere; each one shows up here with its best matches.");
        placeholder.set_margin_top(20);
        placeholder.set_halign(Align::Center);
        reports.set_placeholder(Some(&placeholder));
        let reports_scroll = gtk::ScrolledWindow::builder()
            .child(&reports)
            .vexpand(true)
            .build();

        let similar_head = gtk::Box::new(Orientation::Horizontal, 12);
        similar_head.append(&label("Similar gestures"));
        let find = gtk::Button::with_label("Find similar gestures");
        similar_head.append(&find);
        similar_head.append(&dim(
            "pairs of shapes above the match threshold, which may be confused where both apply",
        ));
        let similar = gtk::ListBox::new();
        similar.set_selection_mode(gtk::SelectionMode::None);
        let similar_scroll = gtk::ScrolledWindow::builder()
            .child(&similar)
            .min_content_height(160)
            .build();

        let root = gtk::Box::new(Orientation::Vertical, 10);
        root.set_margin_start(12);
        root.set_margin_end(12);
        root.set_margin_top(10);
        root.set_margin_bottom(10);
        root.append(&top);
        root.append(&reports_scroll);
        root.append(&gtk::Separator::new(Orientation::Horizontal));
        root.append(&similar_head);
        root.append(&similar_scroll);

        let tab = Rc::new(TestTab {
            root,
            model,
            dry_run,
            status,
            reports,
            similar,
            cancel: RefCell::new(None),
            inbox: Arc::default(),
        });
        let t = tab.clone();
        clear.connect_clicked(move |_| t.reports.remove_all());
        let t = tab.clone();
        find.connect_clicked(move |_| t.find_similar());
        let t = tab.clone();
        tab.dry_run.connect_toggled(move |_| {
            if t.cancel.borrow().is_some() {
                t.stop();
                t.start();
            }
        });

        // Reports arrive on a reader thread; show them from the UI thread.
        let t = tab.clone();
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let items: Vec<_> = std::mem::take(&mut *t.inbox.lock().unwrap());
            for item in items {
                match item {
                    Ok(r) => t.show(&r),
                    Err(e) => {
                        t.status.set_text(&e);
                        t.cancel.borrow_mut().take();
                    }
                }
            }
            glib::ControlFlow::Continue
        });
        tab
    }

    /// Starts watching strokes (when the tab becomes visible).
    pub fn start(&self) {
        if self.cancel.borrow().is_some() {
            return;
        }
        match client::Watch::start(self.dry_run.is_active()) {
            Ok((mut watch, cancel)) => {
                *self.cancel.borrow_mut() = Some(cancel);
                self.status.set_text(if self.dry_run.is_active() {
                    "Watching. Actions are not run while this tab is open."
                } else {
                    "Watching. Actions run as usual."
                });
                let inbox = self.inbox.clone();
                std::thread::spawn(move || {
                    loop {
                        match watch.next() {
                            Ok(resp) => {
                                if let Some(r) = resp.report {
                                    inbox.lock().unwrap().push(Ok(r));
                                }
                            }
                            Err(_) => {
                                inbox
                                    .lock()
                                    .unwrap()
                                    .push(Err("Not watching: the connection to restroke ended.".into()));
                                return;
                            }
                        }
                    }
                });
            }
            Err(e) => self.status.set_text(&format!("Can't watch strokes: {e:#}")),
        }
    }

    /// Stops watching (when the tab is hidden), so actions run again.
    pub fn stop(&self) {
        if let Some(c) = self.cancel.borrow_mut().take() {
            let _ = c.shutdown(std::net::Shutdown::Both);
        }
    }

    fn show(&self, r: &StrokeReport) {
        let row = gtk::Box::new(Orientation::Horizontal, 12);
        row.set_margin_top(6);
        row.set_margin_bottom(6);
        let drawn = thumb::thumbnail(r.points.clone(), 64);
        drawn.set_valign(Align::Start);
        drawn.set_tooltip_text(Some("What you drew"));
        row.append(&drawn);
        let col = gtk::Box::new(Orientation::Vertical, 2);
        col.set_hexpand(true);
        let mut title: String = r.window_title.chars().take(60).collect();
        if r.window_title.chars().count() > 60 {
            title.push('…');
        }
        let window = if r.window_class.is_empty() {
            "(no window info)".to_string()
        } else {
            r.window_class.clone()
        };
        col.append(&label(&format!("{window} \"{title}\"  →  {}", r.applies)));
        match r.note.as_str() {
            "cancelled" => col.append(&dim("cancelled (another button was pressed while drawing)")),
            "too short" => col.append(&dim("too short to be a gesture")),
            "recorded" => col.append(&dim("recorded")),
            _ => {
                let m = self.model.borrow();
                for (i, c) in r.candidates.iter().enumerate() {
                    let line = gtk::Box::new(Orientation::Horizontal, 8);
                    let matched = i == 0 && r.matched.as_deref() == Some(c.name.as_str());
                    let mark = label(if matched { "✔" } else { " " });
                    mark.set_width_chars(2);
                    line.append(&mark);
                    // The gesture's own shape, for comparison.
                    let shape = m
                        .config
                        .as_ref()
                        .and_then(|cfg| cfg.gestures.iter().find(|g| g.name == c.name))
                        .and_then(|g| g.strokes.first())
                        .map(thumb::stroke_points)
                        .unwrap_or_default();
                    line.append(&thumb::thumbnail(shape, 24));
                    let score = label(&format!("{:.2}", c.score));
                    score.set_width_chars(5);
                    if c.score <= r.min_score {
                        score.add_css_class("dim-label");
                    }
                    line.append(&score);
                    line.append(&label(&c.name));
                    line.append(&dim(&format!("[{}]  {}", c.place, c.action)));
                    col.append(&line);
                }
                match &r.matched {
                    None if r.candidates.is_empty() => col.append(&dim("no gestures apply here")),
                    None => col.append(&dim(&format!(
                        "no match (needs a score above {:.2})",
                        r.min_score
                    ))),
                    Some(_) if !r.ran => col.append(&dim("not run (test mode)")),
                    Some(_) => {}
                }
            }
        }
        row.append(&col);
        self.reports.prepend(&row);
        // Keep the list bounded.
        while let Some(last) = self.reports.row_at_index(50) {
            self.reports.remove(&last);
        }
    }

    fn find_similar(&self) {
        self.similar.remove_all();
        let m = self.model.borrow();
        let Some(c) = &m.config else { return };
        let mut pairs = Vec::new();
        for (i, a) in c.gestures.iter().enumerate() {
            for b in c.gestures.iter().skip(i + 1) {
                if !a.enabled || !b.enabled {
                    continue;
                }
                let mut best: Option<(f64, &Stroke, &Stroke)> = None;
                for sa in &a.strokes {
                    for sb in &b.strokes {
                        let s = Stroke::score(sa, sb);
                        if best.is_none_or(|(x, _, _)| s > x) {
                            best = Some((s, sa, sb));
                        }
                    }
                }
                if let Some((s, sa, sb)) = best
                    && s > c.min_score
                {
                    pairs.push((s, a, sa, b, sb));
                }
            }
        }
        pairs.sort_by(|x, y| y.0.total_cmp(&x.0));
        if pairs.is_empty() {
            self.similar
                .append(&dim("No two gestures have shapes this similar."));
        }
        let place = |g: &restroke::config::Gesture| {
            g.scope
                .map_or("global".to_string(), |s| c.scopes.name(s).to_string())
        };
        for (s, a, sa, b, sb) in pairs.into_iter().take(40) {
            let row = gtk::Box::new(Orientation::Horizontal, 8);
            row.set_margin_top(2);
            row.set_margin_bottom(2);
            let score = label(&format!("{s:.2}"));
            score.set_width_chars(5);
            row.append(&score);
            row.append(&thumb::thumbnail(thumb::stroke_points(sa), 28));
            row.append(&label(&format!("{} [{}]", a.name, place(a))));
            row.append(&dim("vs"));
            row.append(&thumb::thumbnail(thumb::stroke_points(sb), 28));
            row.append(&label(&format!("{} [{}]", b.name, place(b))));
            self.similar.append(&row);
        }
    }
}
