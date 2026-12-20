//! `restroke-gui`: the settings window. See docs/gui-plan.md.

mod autosave;
mod client;
mod gestures;
mod model;
mod settings;
mod testtab;
mod thumb;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{Orientation, gdk, gio, glib};

use gestures::GesturesTab;
use model::Model;

const CSS: &str = r#"
.heading { font-weight: bold; }
.error { color: #e5534b; }
.warning { color: #d29922; }
.tree-toggle { min-width: 18px; min-height: 18px; padding: 0 2px; }
.topbar { padding: 6px 10px; }
"#;

fn config_path() -> PathBuf {
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if (a == "--config" || a == "-c")
            && let Some(p) = args.next()
        {
            return PathBuf::from(p);
        }
    }
    restroke::config::default_path()
}

fn build(app: &gtk::Application) {
    // The icon installed with the desktop entry (contrib/restroke-gui.svg).
    gtk::Window::set_default_icon_name("restroke-gui");
    let path = config_path();
    if !path.exists() {
        let _ = restroke::config::write_default(&path);
    }
    let model = Rc::new(RefCell::new(Model::load(path.clone())));

    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }

    // Top bar: daemon status, undo, reload.
    let status = gtk::Label::new(Some("…"));
    status.set_xalign(0.0);
    status.set_hexpand(true);
    let file = gtk::Label::new(Some(&path.display().to_string()));
    file.add_css_class("dim-label");
    file.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    let undo = gtk::Button::with_label("Undo");
    undo.set_sensitive(false);
    undo.set_tooltip_text(Some("Undo the last change of this session"));
    let reload = gtk::Button::with_label("Reload restroke");
    reload.add_css_class("flat");
    reload.set_tooltip_text(Some(
        "Changes are saved and reloaded automatically; this reloads again, e.g. after editing the file elsewhere",
    ));
    let top = gtk::Box::new(Orientation::Horizontal, 10);
    top.add_css_class("topbar");
    top.append(&status);
    top.append(&file);
    top.append(&undo);
    top.append(&reload);

    let gestures = GesturesTab::new(model.clone());
    let test = testtab::TestTab::new(model.clone());
    let settings = settings::SettingsTab::new(model.clone(), gestures.clone());
    let notebook = gtk::Notebook::new();
    notebook.append_page(&gestures.root, Some(&gtk::Label::new(Some("Gestures"))));
    notebook.append_page(&test.root, Some(&gtk::Label::new(Some("Test"))));
    notebook.append_page(&settings.root, Some(&gtk::Label::new(Some("Settings"))));
    // Watch strokes only while the Test tab is shown, so actions run
    // normally the rest of the time.
    let t = test.clone();
    notebook.connect_switch_page(move |_, _, page| {
        if page == 1 {
            t.start();
        } else {
            t.stop();
        }
    });

    let content = gtk::Box::new(Orientation::Vertical, 0);
    content.append(&top);
    content.append(&notebook);
    notebook.set_vexpand(true);

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("restroke")
        .default_width(1100)
        .default_height(760)
        .child(&content)
        .build();

    // Undo button state follows the model's history.
    let (m, u) = (model.clone(), undo.clone());
    *gestures.on_change.borrow_mut() = Some(Box::new(move || u.set_sensitive(!m.borrow().undo.is_empty())));
    let (m, g, u, st) = (model.clone(), gestures.clone(), undo.clone(), settings.clone());
    undo.connect_clicked(move |_| {
        // Typing not saved yet is saved first, so it's what gets undone.
        g.flush();
        st.flush();
        let res = m.borrow_mut().undo();
        match res {
            Ok(()) => g.saved("Undone"),
            Err(e) => g.error(&format!("Undo failed: {e:#}")),
        }
        u.set_sensitive(!m.borrow().undo.is_empty());
        g.refresh();
        st.rebuild();
    });
    let g = gestures.clone();
    reload.connect_clicked(move |_| {
        let g = g.clone();
        glib::spawn_future_local(async move {
            match gio::spawn_blocking(client::reload).await {
                Ok(Ok(Some(msg))) => g.say(&format!("restroke {msg}")),
                Ok(Ok(None)) => g.error("restroke isn't running"),
                Ok(Err(e)) => g.error(&format!("{e:#}")),
                Err(_) => {}
            }
        });
    });

    // Every couple of seconds: pick up external edits, show daemon status.
    let tick = {
        let (m, g, status, st) = (model.clone(), gestures.clone(), status.clone(), settings.clone());
        move || {
            if m.borrow_mut().reload_if_changed() {
                g.refresh();
                st.rebuild();
                if m.borrow().config.is_some() {
                    // The daemon doesn't watch the file; pass the edit on.
                    g.saved("The config file was changed outside the GUI; reloaded it");
                } else {
                    g.error("The config file was changed outside the GUI and now has an error");
                }
            }
            let status = status.clone();
            glib::spawn_future_local(async move {
                let running = gio::spawn_blocking(client::is_running).await.unwrap_or(false);
                status.set_text(if running {
                    "● restroke is running"
                } else {
                    "○ restroke isn't running: editing works, recording needs `restroke run`"
                });
            });
        }
    };
    tick();
    glib::timeout_add_local(gestures::RELOAD_INTERVAL, move || {
        tick();
        glib::ControlFlow::Continue
    });

    window.present();
}

fn main() -> glib::ExitCode {
    // No application id: GTK then uses the program name as the Wayland app id / X11 class, so it
    // matches restroke-gui.desktop and the restroke-gui icon. (An application id needs a dot.)
    glib::set_prgname(Some("restroke-gui"));
    let app = gtk::Application::builder()
        .flags(gio::ApplicationFlags::NON_UNIQUE | gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    app.connect_command_line(|app, _| {
        app.activate();
        glib::ExitCode::SUCCESS
    });
    app.connect_activate(build);
    app.run()
}
