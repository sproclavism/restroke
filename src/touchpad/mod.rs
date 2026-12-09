//! Optional touchpad support: tap with N fingers (default two, a right-click
//! tap), then touch again and draw. Enabled with `[touchpad] enabled = true`.
//!
//! Kept separate from the mouse code on purpose; the rest of restroke only
//! touches this module in `devices.rs` (dispatch), `config.rs` (settings) and
//! `daemon.rs` (passing the settings along).

pub mod device;
pub mod tracker;

use std::time::Duration;

use anyhow::{Result, bail};
use serde::Deserialize;

use tracker::TpConfig;

/// The `[touchpad]` config section.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct TouchpadSettings {
    pub enabled: bool,
    pub tap_fingers: usize,
    pub tap_wait_ms: u64,
    pub start_distance_mm: f64,
    pub hold_timeout_ms: u64,
}

impl Default for TouchpadSettings {
    fn default() -> Self {
        TouchpadSettings {
            enabled: false,
            tap_fingers: 2,
            tap_wait_ms: 200,
            start_distance_mm: 3.0,
            hold_timeout_ms: 250,
        }
    }
}

impl TouchpadSettings {
    pub fn tp_config(&self) -> Result<TpConfig> {
        if !(1..=5).contains(&self.tap_fingers) {
            bail!("touchpad.tap_fingers must be between 1 and 5");
        }
        Ok(TpConfig {
            tap_fingers: self.tap_fingers,
            tap_wait: Duration::from_millis(self.tap_wait_ms),
            start_distance_mm: self.start_distance_mm,
            hold_timeout: Duration::from_millis(self.hold_timeout_ms),
            enabled: true,
        })
    }
}
