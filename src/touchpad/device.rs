//! Grabbing a touchpad and mirroring it as a virtual touchpad.

use std::io;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use evdev::uinput::VirtualDevice;
use evdev::{AbsoluteAxisCode, Device, EventType, SynchronizationCode, UinputAbsSetup};
use tokio::sync::{mpsc, watch};

use super::tracker::{Geometry, TpConfig, TpOutput, TpState, TpTracker};
use crate::devices::{DeviceEvent, ENODEV, MIRROR_SETTLE, NAME_PREFIX};
use crate::trail::{Trail, TrailFeed, Units};

/// Name of the virtual touchpad: `restroke <name>`, plus "Touchpad" if the
/// name doesn't say so already. Some touchpads share their name with other
/// nodes of the same chip (e.g. a TrackPoint), which makes compositors number
/// them (`...-2`); the suffix keeps the touchpad's name unique and stable, so
/// per-device settings can refer to it.
pub fn mirror_name(name: Option<&str>) -> String {
    let name = name.unwrap_or("touchpad");
    let mut out = format!("{NAME_PREFIX} {name}");
    if !name.to_lowercase().contains("touchpad") {
        out.push_str(" Touchpad");
    }
    while out.len() > 79 {
        out.pop();
    }
    out
}

/// Creates a virtual touchpad with the same axes (ranges, resolution),
/// buttons and properties, and returns it with its initial state and the
/// touchpad's resolution. MSC_TIMESTAMP is deliberately not mirrored.
fn build_mirror(dev: &Device) -> io::Result<(VirtualDevice, TpState, Geometry)> {
    let name = mirror_name(dev.name());
    let absinfo: Vec<_> = dev.get_absinfo()?.collect();
    let info = |code: AbsoluteAxisCode| absinfo.iter().find(|(c, _)| *c == code).map(|(_, i)| *i);

    let mut b = VirtualDevice::builder()?
        .name(&name)
        .input_id(dev.input_id())
        .with_properties(dev.properties())?;
    if let Some(keys) = dev.supported_keys() {
        b = b.with_keys(keys)?;
    }
    for (code, i) in &absinfo {
        b = b.with_absolute_axis(&UinputAbsSetup::new(*code, *i))?;
    }
    let mirror = b.build()?;

    let slots = info(AbsoluteAxisCode::ABS_MT_SLOT).map_or(1, |i| (i.maximum() + 1).max(1) as usize);
    let mut state = TpState::new(slots);
    state.cur_slot = info(AbsoluteAxisCode::ABS_MT_SLOT).map_or(0, |i| i.value());
    for (code, i) in &absinfo {
        if (code.0 as usize) < state.abs.len() {
            state.abs[code.0 as usize] = i.value();
        }
    }

    let res = |mt: AbsoluteAxisCode, single: AbsoluteAxisCode| {
        let i = info(mt).or_else(|| info(single));
        match i {
            Some(i) if i.resolution() > 0 => i.resolution() as f64,
            // No resolution reported: assume the pad is about 100 mm wide.
            Some(i) => ((i.maximum() - i.minimum()) as f64 / 100.0).max(1.0),
            None => 1.0,
        }
    };
    let geo = Geometry {
        res_x: res(AbsoluteAxisCode::ABS_MT_POSITION_X, AbsoluteAxisCode::ABS_X),
        res_y: res(AbsoluteAxisCode::ABS_MT_POSITION_Y, AbsoluteAxisCode::ABS_Y),
    };
    Ok((mirror, state, geo))
}

/// Grabs one touchpad and runs its tracker until the device disappears or
/// shutdown is requested.
pub async fn run(
    path: PathBuf,
    mut dev: Device,
    mut cfg: watch::Receiver<TpConfig>,
    events: mpsc::UnboundedSender<DeviceEvent>,
    mut shutdown: watch::Receiver<bool>,
    trail: Trail,
) {
    let name = dev.name().unwrap_or("?").to_string();
    let result = async {
        let (mut mirror, initial, geo) = build_mirror(&dev).context("creating virtual touchpad (uinput)")?;
        tokio::time::sleep(MIRROR_SETTLE).await;
        dev.grab().map_err(|e| {
            let hint = crate::doctor::explain_io(&e)
                .map(|h| format!(" ({h})"))
                .unwrap_or_default();
            anyhow::anyhow!("grabbing touchpad: {e}{hint}")
        })?;
        let _ = events.send(DeviceEvent::Added {
            path: path.clone(),
            name: name.clone(),
        });
        let mut stream = dev.into_event_stream()?;
        let mut tracker = TpTracker::new(cfg.borrow_and_update().clone(), geo, initial);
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
                    TpOutput::Emit(f) => {
                        if let Err(e) = mirror.emit(&f) {
                            failed = Some(e);
                        }
                    }
                    TpOutput::Stroke(points) => {
                        let _ = events.send(DeviceEvent::Stroke {
                            name: name.clone(),
                            points,
                        });
                    }
                    TpOutput::Cancelled => {
                        let _ = events.send(DeviceEvent::Cancelled { name: name.clone() });
                    }
                }
            }
            feed.update(&trail, tracker.live_points(), Units::TouchpadMm);
            if let Some(e) = failed {
                break Err(anyhow::Error::from(e).context("writing to virtual touchpad"));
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

#[cfg(test)]
mod tests {
    use super::mirror_name;

    #[test]
    fn mirror_names() {
        assert_eq!(
            mirror_name(Some("SYNA30BE:00 06CB:CE09")),
            "restroke SYNA30BE:00 06CB:CE09 Touchpad"
        );
        assert_eq!(
            mirror_name(Some("ELAN0001:00 04F3:3140 Touchpad")),
            "restroke ELAN0001:00 04F3:3140 Touchpad"
        );
        assert_eq!(
            mirror_name(Some("fake-test-touchpad")),
            "restroke fake-test-touchpad"
        );
        assert!(mirror_name(Some(&"x".repeat(200))).len() <= 79);
    }
}
