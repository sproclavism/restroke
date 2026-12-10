//! `restroke doctor`: checks the setup and explains how to fix problems.

use std::path::Path;
use std::time::Duration;

use evdev::Device;

use crate::config::Config;
use crate::devices::{Verdict, classify, event_nodes};
use crate::ipc::{self, Request};

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Ok,
    Note,
    Warn,
    Fail,
}

struct Report {
    worst: Level,
}

impl Report {
    fn line(&mut self, level: Level, what: &str, detail: &str, fix: &[&str]) {
        let mark = match level {
            Level::Ok => "✔",
            Level::Note => "·",
            Level::Warn => "!",
            Level::Fail => "✘",
        };
        println!("{mark} {what}: {detail}");
        for f in fix {
            println!("    {f}");
        }
        if level as u8 > self.worst as u8 {
            self.worst = level;
        }
    }
}

const RULES_70: &str = "/etc/udev/rules.d/70-restroke.rules";
const RULES_71: &str = "/etc/udev/rules.d/71-restroke-touchpad.rules";

fn install_rule(file: &str) -> [String; 2] {
    [
        format!("sudo cp contrib/{file} /etc/udev/rules.d/"),
        "sudo udevadm control --reload && sudo udevadm trigger".to_string(),
    ]
}

/// Checks everything and prints a report. Returns `false` if something
/// prevents restroke from working.
pub async fn run(config_path: &Path) -> bool {
    let mut r = Report { worst: Level::Ok };
    println!("restroke {} doctor\n", env!("CARGO_PKG_VERSION"));

    // Config.
    let config = if !config_path.exists() {
        r.line(
            Level::Note,
            "config",
            &format!("{} doesn't exist yet", config_path.display()),
            &["it's created with the defaults on the first `restroke run`"],
        );
        Config::parse("").ok()
    } else {
        match Config::load_or_init(config_path) {
            Ok(c) => {
                let groups = c.scopes.iter().count();
                r.line(
                    Level::Ok,
                    "config",
                    &format!(
                        "{} ({} gestures, {groups} groups/apps)",
                        config_path.display(),
                        c.gestures.len()
                    ),
                    &[],
                );
                let no_shape = c
                    .gestures
                    .iter()
                    .filter(|g| g.enabled && g.strokes.is_empty())
                    .count();
                if no_shape > 0 {
                    r.line(
                        Level::Note,
                        "gestures",
                        &format!("{no_shape} enabled gesture(s) have no shape yet"),
                        &["record one with `restroke record \"<name>\"` or in restroke-gui"],
                    );
                }
                Some(c)
            }
            Err(e) => {
                r.line(
                    Level::Fail,
                    "config",
                    &format!("{e:#}"),
                    &["fix the file (or restore a backup) and try again"],
                );
                None
            }
        }
    };

    // Virtual input devices.
    match std::fs::OpenOptions::new().write(true).open("/dev/uinput") {
        Ok(_) => r.line(
            Level::Ok,
            "/dev/uinput",
            "writable (virtual devices can be created)",
            &[],
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => r.line(
            Level::Fail,
            "/dev/uinput",
            "missing: the uinput kernel module isn't loaded",
            &["sudo modprobe uinput   (and add `uinput` to /etc/modules-load.d/ to make it permanent)"],
        ),
        Err(_) => {
            let rule = install_rule("70-restroke.rules");
            let mut fix: Vec<&str> = Vec::new();
            if !Path::new(RULES_70).exists() {
                fix.push("install the udev rule:");
                fix.extend(rule.iter().map(String::as_str));
            } else {
                fix.push(
                    "the udev rule is installed; log out and back in (it applies to the logged-in session)",
                );
            }
            r.line(Level::Fail, "/dev/uinput", "not writable", &fix);
        }
    }

    // Mice and touchpads.
    let filter = config.as_ref().map(|c| c.devices.clone()).unwrap_or_default();
    let touchpad_on = config.as_ref().is_some_and(|c| c.touchpad.enabled);
    let button = config.as_ref().map(|c| c.tracker.button);
    let (mut mice, mut touchpads, mut denied, mut excluded) = (Vec::new(), Vec::new(), 0, 0);
    let mut denied_touchpads = 0;
    let mut with_button = 0;
    for node in event_nodes() {
        match Device::open(&node) {
            Ok(dev) => {
                let name = dev.name().unwrap_or("?").to_string();
                match classify(&node, &dev, &filter) {
                    Verdict::Grab => {
                        if button.is_some_and(|b| dev.supported_keys().is_some_and(|k| k.contains(b))) {
                            with_button += 1;
                        }
                        mice.push(name);
                    }
                    Verdict::Touchpad => touchpads.push(name),
                    Verdict::Filtered => excluded += 1,
                    _ => {}
                }
            }
            // Only count mice/touchpads: keyboards are unreadable on purpose.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                // Like the udev rule: no keyboards, and virtual devices
                // (e.g. restroke's own) don't count.
                let props = udev_props(&node);
                if props.contains("E:ID_INPUT_KEYBOARD=1") || crate::devices::is_virtual(&node) {
                    continue;
                }
                if props.contains("E:ID_INPUT_MOUSE=1") {
                    denied += 1;
                } else if props.contains("E:ID_INPUT_TOUCHPAD=1") {
                    denied_touchpads += 1;
                }
            }
            Err(_) => {}
        }
    }
    if mice.is_empty() {
        let rule = install_rule("70-restroke.rules");
        let mut fix: Vec<String> = Vec::new();
        if denied > 0 && !Path::new(RULES_70).exists() {
            fix.push(format!(
                "{denied} mouse/mice aren't readable; install the udev rule:"
            ));
            fix.extend(rule);
        } else if denied > 0 {
            fix.push("the udev rule is installed; log out and back in, or re-plug the mouse".into());
        }
        if excluded > 0 {
            fix.push(format!(
                "{excluded} mouse/mice excluded by [devices] include/exclude"
            ));
        }
        let fix: Vec<&str> = fix.iter().map(String::as_str).collect();
        r.line(Level::Fail, "mice", "none restroke can use", &fix);
    } else {
        r.line(Level::Ok, "mice", &mice.join(", "), &[]);
        if let Some(b) = button
            && with_button == 0
        {
            let b = format!("{b:?}").trim_start_matches("BTN_").to_lowercase();
            r.line(
                Level::Warn,
                "gesture button",
                &format!("none of these mice reports a \"{b}\" button"),
                &["choose another `gesture_button` in [settings] (or in restroke-gui)"],
            );
        }
    }
    if touchpad_on {
        if !touchpads.is_empty() {
            r.line(Level::Ok, "touchpad", &touchpads.join(", "), &[]);
        } else {
            let rule = install_rule("71-restroke-touchpad.rules");
            let mut fix: Vec<&str> = vec!["touchpad gestures are on, but no touchpad is readable"];
            if denied_touchpads > 0 && !Path::new(RULES_71).exists() {
                fix.push("install the touchpad rule:");
                fix.extend(rule.iter().map(String::as_str));
            }
            r.line(Level::Warn, "touchpad", "none restroke can use", &fix);
        }
    }

    // The daemon.
    let hyprland = crate::hyprland::request_async("j/version").await.is_some();
    match ipc::call(&Request::Status, Duration::from_secs(2)).await {
        Ok(_) => {
            r.line(Level::Ok, "daemon", "running", &[]);
            if hyprland
                && let Ok(resp) = ipc::call(&Request::Window, Duration::from_secs(2)).await
                && resp
                    .window
                    .as_ref()
                    .is_some_and(|(c, t)| c.is_empty() && t.is_empty())
            {
                r.line(
                    Level::Warn,
                    "daemon",
                    "it doesn't see which window is focused",
                    &[
                        "it was probably started outside Hyprland (e.g. by systemd) without HYPRLAND_INSTANCE_SIGNATURE;",
                        "start it from Hyprland instead (see Autostart in the README)",
                    ],
                );
            }
        }
        Err(_) => r.line(
            Level::Note,
            "daemon",
            "not running",
            &["start it with `restroke run` (see Autostart in the README to start it with your session)"],
        ),
    }

    // Compositor features.
    match wayland_globals() {
        Some(globals) => {
            if globals.iter().any(|g| g == "zwlr_layer_shell_v1") {
                r.line(
                    Level::Ok,
                    "trail",
                    "the compositor supports layer-shell overlays",
                    &[],
                );
            } else {
                r.line(
                    Level::Note,
                    "trail",
                    "this compositor has no layer-shell (e.g. GNOME): gestures work, but without a trail",
                    &[],
                );
            }
        }
        None => r.line(Level::Note, "trail", "not in a Wayland session: no trail", &[]),
    }
    let uses_targeting = config.as_ref().is_some_and(|c| c.scopes.iter().next().is_some());
    if hyprland {
        r.line(Level::Ok, "window targeting", "Hyprland detected", &[]);
    } else if uses_targeting {
        r.line(
            Level::Warn,
            "window targeting",
            "the config has groups/apps, but Hyprland isn't running: only global gestures apply",
            &[],
        );
    } else {
        r.line(
            Level::Note,
            "window targeting",
            "needs Hyprland (not detected)",
            &[],
        );
    }
    if let Some(c) = &config
        && c.trail.enabled
        && c.trail.show_name
    {
        if crate::trail::label::load_font(&c.trail.font).is_some() {
            r.line(
                Level::Ok,
                "font",
                "found (for gesture names next to the trail)",
                &[],
            );
        } else {
            r.line(
                Level::Warn,
                "font",
                "no font found for gesture names",
                &["install a font (e.g. noto-fonts or ttf-dejavu) or set `font` in [trail]"],
            );
        }
    }

    println!();
    match r.worst {
        Level::Fail => println!("Something prevents restroke from working; see the ✘ lines above."),
        Level::Warn => println!("restroke can work, but see the ! lines above."),
        _ => println!("Everything looks good."),
    }
    r.worst != Level::Fail
}

/// udev's properties for an input node (readable without opening it).
fn udev_props(node: &Path) -> String {
    let Some(name) = node.file_name() else {
        return String::new();
    };
    let dev =
        std::fs::read_to_string(Path::new("/sys/class/input").join(name).join("dev")).unwrap_or_default();
    std::fs::read_to_string(format!("/run/udev/data/c{}", dev.trim())).unwrap_or_default()
}

/// Interface names the Wayland compositor offers, if there is one.
fn wayland_globals() -> Option<Vec<String>> {
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry;
    use wayland_client::{Connection, Dispatch, QueueHandle};

    struct Probe;
    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Probe {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }
    let conn = Connection::connect_to_env().ok()?;
    let (globals, _queue) = registry_queue_init::<Probe>(&conn).ok()?;
    Some(
        globals
            .contents()
            .with_list(|list| list.iter().map(|g| g.interface.clone()).collect()),
    )
}

/// Explains common device errors (used when grabbing fails).
pub fn explain_io(e: &std::io::Error) -> Option<&'static str> {
    match e.raw_os_error() {
        Some(16) => Some(
            "another program already has exclusive access to it (e.g. input-remapper or another restroke)",
        ),
        Some(13) => Some("permission denied: see `restroke doctor`"),
        _ => None,
    }
}
