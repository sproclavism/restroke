//! Mice: one virtual mirror per grabbed mouse, events forwarded through the
//! gesture [`Tracker`].

use std::io;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use evdev::uinput::VirtualDevice;
use evdev::{Device, EventType, SynchronizationCode};
use tokio::sync::{mpsc, watch};

use crate::devices::{DeviceEvent, ENODEV, MIRROR_SETTLE, NAME_PREFIX};
use crate::tracker::{Output, Tracker, TrackerConfig};
use crate::trail::{Trail, TrailFeed, Units};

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

/// Grabs one mouse and runs its gesture tracker until the device disappears
/// or shutdown is requested. The grab is released when this returns (and by
/// the kernel if the process dies).
pub async fn run(
    path: PathBuf,
    mut dev: Device,
    mut cfg: watch::Receiver<TrackerConfig>,
    events: mpsc::UnboundedSender<DeviceEvent>,
    mut shutdown: watch::Receiver<bool>,
    trail: Trail,
) {
    let name = dev.name().unwrap_or("?").to_string();
    let result = async {
        let mut mirror = build_mirror(&dev).context("creating virtual mirror (uinput)")?;
        // Give udev and the compositor time to pick up the mirror before we
        // grab: until then the mouse keeps working directly, whereas events
        // sent to a mirror nobody listens to yet would be lost.
        tokio::time::sleep(MIRROR_SETTLE).await;
        dev.grab().map_err(|e| {
            let hint = crate::doctor::explain_io(&e)
                .map(|h| format!(" ({h})"))
                .unwrap_or_default();
            anyhow::anyhow!("grabbing device: {e}{hint}")
        })?;
        let _ = events.send(DeviceEvent::Added {
            path: path.clone(),
            name: name.clone(),
        });
        let mut stream = dev.into_event_stream()?;
        let mut tracker = Tracker::new(cfg.borrow_and_update().clone());
        let mut frame = Vec::new();
        let mut out = Vec::new();
        let mut feed = TrailFeed::default();
        let far_future = tokio::time::Instant::now() + std::time::Duration::from_secs(86400 * 365);

        let res: Result<()> = loop {
            let deadline = tracker
                .deadline()
                .map(tokio::time::Instant::from_std)
                .unwrap_or(far_future);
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
                        let _ = events.send(DeviceEvent::Stroke {
                            name: name.clone(),
                            points,
                        });
                    }
                    Output::Cancelled => {
                        let _ = events.send(DeviceEvent::Cancelled { name: name.clone() });
                    }
                }
            }
            feed.update(&trail, tracker.live_points(), Units::MouseCounts);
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
