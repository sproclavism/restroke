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
use crate::stroke::Stroke;
use crate::trail::{Trail, TrailEnd};
use crate::{hyprland, log, vlog};

struct Daemon {
    config_path: PathBuf,
    config: Config,
    cfg_tx: watch::Sender<crate::tracker::TrackerConfig>,
    tp_tx: watch::Sender<crate::touchpad::tracker::TpConfig>,
    trail: Trail,
    injector: Injector,
    devices: BTreeMap<PathBuf, String>,
    recorder: Option<oneshot::Sender<Response>>,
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
    };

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
            let similar = config::rank(&self.config.gestures, &stroke, None)
                .into_iter()
                .filter(|r| r.score > 0.0)
                .take(3)
                .map(|r| (r.gesture.name.clone(), r.score))
                .collect();
            if reply.send(Response { points: Some(points), similar, ..Default::default() }).is_err() {
                log!("recorder went away; stroke discarded");
                self.trail.end(TrailEnd::Cancelled);
            } else {
                self.trail.end(TrailEnd::Matched);
            }
            return;
        }

        let app = hyprland::active_window_class().await;
        let ranked = config::rank(&self.config.gestures, &stroke, app.as_deref());
        if crate::verbose() {
            let top: Vec<String> = ranked
                .iter()
                .take(3)
                .map(|r| format!("{} {:.2}", r.gesture.name, r.score))
                .collect();
            vlog!("stroke in {}: {}", app.as_deref().unwrap_or("?"), top.join(", "));
        }
        match config::pick(&ranked, self.config.min_score) {
            Some(best) => {
                self.trail.end(TrailEnd::Matched);
                log!("{} ({:.2})", best.gesture.name, best.score);
                if let Err(e) = self.injector.run(&best.gesture.action) {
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
                let mut msg = format!(
                    "config: {}\ngestures: {}\ngesture button: {:?}\n",
                    self.config_path.display(),
                    self.config.gestures.len(),
                    self.config.tracker.button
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
                let _ = self.cfg_tx.send(new.tracker.clone());
                let _ = self.tp_tx.send(new.touchpad_tracker.clone());
                self.trail.set_style(new.trail.clone());
                self.config = new;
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
