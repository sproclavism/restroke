//! Finding input devices and handing them to the right handler.
//!
//! Every device restroke takes over gets its own virtual "mirror" device
//! with identical capabilities (and vendor/product id, so libinput applies the
//! same quirks). The per-kind handlers live in [`crate::mouse`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use evdev::{AbsoluteAxisCode, Device, KeyCode, RelativeAxisCode};
use futures_util::StreamExt;
use inotify::{Inotify, WatchMask};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::config::DeviceFilter;
use crate::tracker::TrackerConfig;

/// Prefix of our own virtual devices, so we never grab them.
pub const NAME_PREFIX: &str = "restroke";

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Grab,
    NotAMouse,
    Touchpad,
    /// uinput/virtual devices (ours, ydotool, other remappers): grabbing those
    /// could create feedback loops.
    Virtual,
    Filtered,
}

pub fn is_virtual(path: &Path) -> bool {
    let Some(node) = path.file_name() else { return false };
    std::fs::canonicalize(Path::new("/sys/class/input").join(node))
        .map(|p| p.to_string_lossy().contains("/devices/virtual/"))
        .unwrap_or(false)
}

pub fn classify(path: &Path, dev: &Device, filter: &DeviceFilter) -> Verdict {
    let name = dev.name().unwrap_or("");
    if name.starts_with(NAME_PREFIX) || (is_virtual(path) && !filter.allows_virtual(name)) {
        return Verdict::Virtual;
    }
    let keys = dev.supported_keys();
    let has_key = |k: KeyCode| keys.is_some_and(|ks| ks.contains(k));
    if has_key(KeyCode::BTN_TOOL_FINGER)
        || dev
            .supported_absolute_axes()
            .is_some_and(|a| a.contains(AbsoluteAxisCode::ABS_MT_POSITION_X))
    {
        return Verdict::Touchpad;
    }
    let rel = dev.supported_relative_axes();
    let has_rel = |r: RelativeAxisCode| rel.is_some_and(|rs| rs.contains(r));
    if !(has_rel(RelativeAxisCode::REL_X) && has_rel(RelativeAxisCode::REL_Y) && has_key(KeyCode::BTN_LEFT)) {
        return Verdict::NotAMouse;
    }
    if !filter.allows(name) {
        return Verdict::Filtered;
    }
    Verdict::Grab
}

fn is_event_node(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("event"))
}

pub fn event_nodes() -> Vec<PathBuf> {
    let mut nodes: Vec<PathBuf> = std::fs::read_dir("/dev/input")
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| is_event_node(p)).collect())
        .unwrap_or_default();
    nodes.sort_by_key(|p| {
        p.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.trim_start_matches("event").parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    });
    nodes
}

/// Messages from device tasks to the daemon core.
#[derive(Debug)]
pub enum DeviceEvent {
    Added { path: PathBuf, name: String },
    Removed { path: PathBuf, name: String, error: Option<String> },
    Stroke { name: String, points: Vec<(f64, f64)> },
    Cancelled { name: String },
}

/// The device was unplugged.
pub(crate) const ENODEV: i32 = 19;

/// How long a new mirror device gets to be set up before we grab the device.
pub(crate) const MIRROR_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

/// Watches `/dev/input` and runs a task per grabbed mouse.
pub struct DeviceManager {
    filter: DeviceFilter,
    cfg: watch::Receiver<TrackerConfig>,
    events: mpsc::UnboundedSender<DeviceEvent>,
    shutdown: watch::Receiver<bool>,
    tasks: HashMap<PathBuf, JoinHandle<()>>,
}

impl DeviceManager {
    pub fn new(
        filter: DeviceFilter,
        cfg: watch::Receiver<TrackerConfig>,
        events: mpsc::UnboundedSender<DeviceEvent>,
        shutdown: watch::Receiver<bool>,
    ) -> DeviceManager {
        DeviceManager { filter, cfg, events, shutdown, tasks: HashMap::new() }
    }

    fn consider(&mut self, path: &Path) {
        self.tasks.retain(|_, t| !t.is_finished());
        if self.tasks.contains_key(path) {
            return;
        }
        // Opening fails right after hotplug until udev has applied the
        // permissions; we retry on the following IN_ATTRIB event.
        let Ok(dev) = Device::open(path) else { return };
        if classify(path, &dev, &self.filter) != Verdict::Grab {
            return;
        }
        let task = tokio::spawn(crate::mouse::run(
            path.to_path_buf(),
            dev,
            self.cfg.clone(),
            self.events.clone(),
            self.shutdown.clone(),
        ));
        self.tasks.insert(path.to_path_buf(), task);
    }

    /// Runs until shutdown, then waits for all device tasks to release
    /// their grabs.
    pub async fn run(mut self) -> Result<()> {
        let inotify = Inotify::init().context("inotify")?;
        inotify
            .watches()
            .add("/dev/input", WatchMask::CREATE | WatchMask::ATTRIB)
            .context("watching /dev/input")?;
        let mut stream = inotify.into_event_stream([0u8; 4096])?;

        for path in event_nodes() {
            self.consider(&path);
        }

        let mut shutdown = self.shutdown.clone();
        loop {
            tokio::select! {
                ev = stream.next() => {
                    let Some(Ok(ev)) = ev else { break };
                    if let Some(name) = ev.name {
                        let path = Path::new("/dev/input").join(name);
                        if is_event_node(&path) {
                            self.consider(&path);
                        }
                    }
                }
                _ = shutdown.changed() => break,
            }
        }
        for (_, task) in self.tasks.drain() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), task).await;
        }
        Ok(())
    }
}
