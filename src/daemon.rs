//! `restroke run`: the daemon.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{mpsc, oneshot, watch};

use crate::actions::Injector;
use crate::config::{self, Config};
use crate::devices::{DeviceEvent, DeviceManager};
use crate::ipc::{self, Request, Response};
use crate::scopes::Window;
use crate::stroke::Stroke;
use crate::trail::{Trail, TrailEnd};
use crate::{log, vlog, window};

struct Daemon {
    config_path: PathBuf,
    config: Config,
    cfg_tx: watch::Sender<crate::tracker::TrackerConfig>,
    tp_tx: watch::Sender<crate::touchpad::tracker::TpConfig>,
    trail: Trail,
    injector: Injector,
    devices: BTreeMap<PathBuf, String>,
    recorder: Option<oneshot::Sender<Response>>,
    window: watch::Receiver<Window>,
}

pub async fn run(config_path: &Path, exit_after: Option<Duration>) -> Result<()> {
    let config = Config::load_or_init(config_path)?;
    let listener = ipc::bind().await?;
    let injector = Injector::new().context(
        "cannot create a virtual input device: no write access to /dev/uinput \
         (see the README for the udev rule)",
    )?;

    let (cfg_tx, cfg_rx) = watch::channel(config.tracker.clone());
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (dev_tx, mut dev_rx) = mpsc::unbounded_channel();
    let (ipc_tx, mut ipc_rx) = mpsc::unbounded_channel();

    let (tp_tx, tp_rx) = watch::channel(config.touchpad_tracker.clone());
    let touchpad = config.touchpad.enabled.then_some(tp_rx);
    let trail = Trail::spawn(config.trail.clone());
    let manager =
        DeviceManager::new(config.devices.clone(), cfg_rx, touchpad, dev_tx, shutdown_rx, trail.clone());
    let manager = tokio::spawn(manager.run());
    tokio::spawn(ipc::serve(listener, ipc_tx));
    let mut window_rx = window::spawn();

    log!(
        "running with {} gesture(s) from {}; gesture button {:?}",
        config.gestures.len(),
        config_path.display(),
        config.tracker.button
    );

    let mut d = Daemon {
        config_path: config_path.to_path_buf(),
        config,
        cfg_tx,
        tp_tx,
        trail,
        injector,
        devices: BTreeMap::new(),
        recorder: None,
        window: window_rx.clone(),
    };
    d.apply_policy();

    let mut sigint = signal(SignalKind::interrupt())?;
    let mut sigterm = signal(SignalKind::terminate())?;
    let mut sighup = signal(SignalKind::hangup())?;
    let exit_timer = tokio::time::sleep(exit_after.unwrap_or(Duration::from_secs(u64::MAX / 4)));
    tokio::pin!(exit_timer);

    // Without any mouse grabbed nothing will ever happen; say so once.
    let no_devices_check = tokio::time::sleep(Duration::from_secs(2));
    tokio::pin!(no_devices_check);
    let mut checked_devices = false;

    loop {
        tokio::select! {
            Some(ev) = dev_rx.recv() => d.on_device_event(ev).await,
            Some((req, reply)) = ipc_rx.recv() => d.on_request(req, reply),
            Ok(()) = window_rx.changed() => d.apply_policy(),
            _ = sighup.recv() => { let _ = d.reload(); }
            _ = sigint.recv() => break,
            _ = sigterm.recv() => break,
            _ = &mut exit_timer, if exit_after.is_some() => {
                log!("--exit-after reached");
                break;
            }
            _ = &mut no_devices_check, if !checked_devices => {
                checked_devices = true;
                if d.devices.is_empty() {
                    log!("warning: no mouse grabbed yet; run `restroke devices` to see why");
                }
            }
        }
    }

    log!("shutting down");
    let _ = shutdown_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(3), manager).await;
    let _ = std::fs::remove_file(ipc::socket_path());
    Ok(())
}

impl Daemon {
    /// Applies the focused window's app settings (gestures on/off, gesture
    /// button) to the device trackers. They pick it up when idle, so a
    /// gesture in progress is never affected.
    fn apply_policy(&mut self) {
        let window = self.window.borrow().clone();
        let policy = self.config.policy(&window);
        let mouse = self.config.tracker_for(policy);
        let touchpad = self.config.touchpad_for(policy);
        self.cfg_tx.send_if_modified(|c| set_if_changed(c, mouse));
        self.tp_tx.send_if_modified(|c| set_if_changed(c, touchpad));
    }

    async fn on_device_event(&mut self, ev: DeviceEvent) {
        match ev {
            DeviceEvent::Added { path, name } => {
                log!("grabbed {name} ({})", path.display());
                self.devices.insert(path, name);
            }
            DeviceEvent::Removed { path, name, error } => {
                match error {
                    Some(e) => log!("released {name}: {e}"),
                    None => log!("released {name}"),
                }
                self.devices.remove(&path);
            }
            DeviceEvent::Cancelled { name } => {
                vlog!("{name}: gesture cancelled");
                self.trail.end(TrailEnd::Cancelled);
            }
            DeviceEvent::Stroke { name, points } => self.on_stroke(&name, &points).await,
        }
    }

    async fn on_stroke(&mut self, device: &str, raw: &[(f64, f64)]) {
        let Some((points, stroke)) =
            config::normalise_points(raw).and_then(|p| Stroke::new(&p).map(|s| (p, s)))
        else {
            vlog!("{device}: stroke too short");
            self.trail.end(TrailEnd::Cancelled);
            return;
        };

        // A recorder whose CLI was interrupted no longer counts.
        if self.recorder.as_ref().is_some_and(|r| r.is_closed()) {
            self.recorder = None;
        }
        if let Some(reply) = self.recorder.take() {
            // Compare with every gesture, wherever it applies.
            let mut similar: Vec<(String, f64)> = self
                .config
                .gestures
                .iter()
                .filter_map(|g| {
                    let score = g.strokes.iter().map(|s| Stroke::score(&stroke, s)).fold(0.0, f64::max);
                    let place = g.scope.map(|s| format!(" (in {})", self.config.scopes.name(s))).unwrap_or_default();
                    (score > 0.0).then(|| (format!("{}{place}", g.name), score))
                })
                .collect();
            similar.sort_by(|a, b| b.1.total_cmp(&a.1));
            similar.truncate(3);
            if reply.send(Response { points: Some(points), similar, ..Default::default() }).is_err() {
                log!("recorder went away; stroke discarded");
                self.trail.end(TrailEnd::Cancelled);
            } else {
                self.trail.end(TrailEnd::Matched);
            }
            return;
        }

        let window = self.window.borrow().clone();
        let chain = self.config.scopes.chain(&window);
        let ranked = config::rank(&self.config.gestures, &stroke, &chain);
        if crate::verbose() {
            let top: Vec<String> = ranked
                .iter()
                .take(3)
                .map(|r| format!("{} {:.2}", r.gesture.name, r.score))
                .collect();
            vlog!("stroke in {} [{}]: {}", window.class, self.config.scopes.describe(&chain), top.join(", "));
        }
        match config::pick(&ranked, self.config.min_score) {
            Some(best) => {
                self.trail.end(TrailEnd::Matched);
                log!("{} ({:.2})", best.gesture.name, best.score);
                if let Err(e) = self.injector.run(best.action) {
                    log!("action of {} failed: {e}", best.gesture.name);
                }
            }
            None => {
                self.trail.end(TrailEnd::NoMatch);
                vlog!("no gesture matched");
            }
        }
    }

    fn on_request(&mut self, req: Request, reply: oneshot::Sender<Response>) {
        let resp = match req {
            Request::Record => {
                if let Some(old) = self.recorder.replace(reply) {
                    let _ = old.send(Response::error("another recording was started"));
                }
                log!("recording the next gesture");
                return;
            }
            Request::Reload => match self.reload() {
                Ok(n) => Response::message(format!("reloaded {n} gesture(s)")),
                Err(e) => Response::error(format!("{e:#}")),
            },
            Request::Status => {
                let window = self.window.borrow().clone();
                let chain = self.config.scopes.chain(&window);
                let policy = self.config.scopes.policy(&chain);
                let mut msg = format!(
                    "config: {}\ngestures: {}\ngesture button: {:?}\n\
                     window: {} \"{}\"\napplies: {}{}\n",
                    self.config_path.display(),
                    self.config.gestures.len(),
                    self.config.tracker.button,
                    window.class,
                    window.title,
                    self.config.scopes.describe(&chain),
                    if policy.enabled { "" } else { " (gestures off here)" },
                );
                if self.devices.is_empty() {
                    msg.push_str("grabbed mice: none\n");
                } else {
                    msg.push_str("grabbed mice:\n");
                    for (path, name) in &self.devices {
                        msg.push_str(&format!("  {name} ({})\n", path.display()));
                    }
                }
                Response::message(msg.trim_end())
            }
        };
        let _ = reply.send(resp);
    }

    fn reload(&mut self) -> Result<usize> {
        match Config::load_or_init(&self.config_path) {
            Ok(new) => {
                if new.devices != self.config.devices
                    || new.touchpad.enabled != self.config.touchpad.enabled
                {
                    log!("note: [devices] and touchpad on/off changes take effect after restarting restroke");
                }
                self.trail.set_style(new.trail.clone());
                self.config = new;
                self.apply_policy();
                log!("reloaded {} gesture(s)", self.config.gestures.len());
                Ok(self.config.gestures.len())
            }
            Err(e) => {
                log!("reload failed, keeping the old config: {e:#}");
                Err(e)
            }
        }
    }
}

fn set_if_changed<T: PartialEq>(cur: &mut T, new: T) -> bool {
    if *cur == new {
        false
    } else {
        *cur = new;
        true
    }
}
