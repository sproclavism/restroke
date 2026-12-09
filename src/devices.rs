//! Finding, grabbing and mirroring mice.
//!
//! Every mouse restroke takes over gets its own virtual "mirror" device with
//! identical capabilities (and vendor/product id, so libinput applies the same
//! quirks). Events are forwarded to the mirror untouched, except where the
//! [`Tracker`] decides to hold them back for a gesture.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use evdev::uinput::VirtualDevice;
use evdev::{AbsoluteAxisCode, Device, EventType, KeyCode, RelativeAxisCode, SynchronizationCode};
use futures_util::StreamExt;
use inotify::{Inotify, WatchMask};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::config::DeviceFilter;
use crate::tracker::{Output, Tracker, TrackerConfig};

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

fn build_mirror(dev: &Device) -> io::Result<VirtualDevice> {
    let mut name = format!("{NAME_PREFIX} {}", dev.name().unwrap_or("mouse"));
    while name.len() > 79 {
        name.pop();
    }
    let mut b = VirtualDevice::builder()?.name(&name).input_id(dev.input_id());
    if let Some(keys) = dev.supported_keys() {
        b = b.with_keys(keys)?;
    }
    if let Some(rel) = dev.supported_relative_axes() {
        b = b.with_relative_axes(rel)?;
    }
    if let Some(msc) = dev.misc_properties() {
        b = b.with_msc(msc)?;
    }
    b = b.with_properties(dev.properties())?;
    b.build()
}

/// Messages from device tasks to the daemon core.
#[derive(Debug)]
pub enum DeviceEvent {
    Added { path: PathBuf, name: String },
    Removed { path: PathBuf, name: String, error: Option<String> },
    Stroke { name: String, points: Vec<(f64, f64)> },
    Cancelled { name: String },
}

/// Grabs one mouse and runs its gesture tracker until the device disappears
/// or shutdown is requested. The grab is released when this returns (and by
/// the kernel if the process dies).
async fn run_device(
    path: PathBuf,
    mut dev: Device,
    mut cfg: watch::Receiver<TrackerConfig>,
    events: mpsc::UnboundedSender<DeviceEvent>,
    mut shutdown: watch::Receiver<bool>,
) {
    let name = dev.name().unwrap_or("?").to_string();
    let result = async {
        let mut mirror = build_mirror(&dev).context("creating virtual mirror (uinput)")?;
        // Give udev and the compositor time to pick up the mirror before we
        // grab: until then the mouse keeps working directly, whereas events
        // sent to a mirror nobody listens to yet would be lost.
        tokio::time::sleep(MIRROR_SETTLE).await;
        dev.grab().context("grabbing device")?;
        let _ = events.send(DeviceEvent::Added { path: path.clone(), name: name.clone() });
        let mut stream = dev.into_event_stream()?;
        let mut tracker = Tracker::new(cfg.borrow_and_update().clone());
        let mut frame = Vec::new();
        let mut out = Vec::new();
        let far_future = tokio::time::Instant::now() + std::time::Duration::from_secs(86400 * 365);

        let res: Result<()> = loop {
            let deadline = tracker.deadline().map(tokio::time::Instant::from_std).unwrap_or(far_future);
            tokio::select! {
                ev = stream.next_event() => match ev {
                    Ok(ev) if ev.event_type() == EventType::SYNCHRONIZATION => {
                        if ev.code() == SynchronizationCode::SYN_REPORT.0 && !frame.is_empty() {
                            tracker.on_frame(std::mem::take(&mut frame), Instant::now(), &mut out);
                        }
                    }
                    Ok(ev) => frame.push(ev),
                    Err(e) if e.raw_os_error() == Some(ENODEV) => break Ok(()),
                    Err(e) => break Err(e.into()),
                },
                _ = tokio::time::sleep_until(deadline) => tracker.on_timeout(Instant::now(), &mut out),
                _ = shutdown.changed() => break Ok(()),
            }
            if tracker.is_idle() && cfg.has_changed().unwrap_or(false) {
                tracker.set_config(cfg.borrow_and_update().clone());
            }
            let mut failed = None;
            for o in out.drain(..) {
                match o {
                    Output::Forward(f) => {
                        if let Err(e) = mirror.emit(&f) {
                            failed = Some(e);
                        }
                    }
                    Output::Stroke(points) => {
                        let _ = events.send(DeviceEvent::Stroke { name: name.clone(), points });
                    }
                    Output::Cancelled => {
                        let _ = events.send(DeviceEvent::Cancelled { name: name.clone() });
                    }
                }
            }
            if let Some(e) = failed {
                break Err(anyhow::Error::from(e).context("writing to virtual mirror"));
            }
        };
        let _ = stream.device_mut().ungrab();
        res
    }
    .await;
    let _ = events.send(DeviceEvent::Removed {
        path,
        name,
        error: result.err().map(|e| format!("{e:#}")),
    });
}

/// The device was unplugged.
const ENODEV: i32 = 19;

/// How long a new mirror device gets to be set up before we grab the mouse.
const MIRROR_SETTLE: std::time::Duration = std::time::Duration::from_millis(500);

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
        let task = tokio::spawn(run_device(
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
