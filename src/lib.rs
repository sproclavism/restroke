//! restroke: easystroke-style mouse gestures for Wayland (and anything else
//! that reads input through evdev).

use std::sync::atomic::{AtomicBool, Ordering};

pub mod actions;
pub mod config;
pub mod config_edit;
pub mod daemon;
pub mod devices;
pub mod doctor;
pub mod hyprland;
pub mod import;
pub mod ipc;
pub mod mouse;
pub mod scopes;
pub mod stroke;
pub mod touchpad;
pub mod tracker;
pub mod trail;
pub mod window;

static VERBOSE: AtomicBool = AtomicBool::new(false);

pub fn set_verbose(v: bool) {
    VERBOSE.store(v, Ordering::Relaxed);
}

pub fn verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => { eprintln!("restroke: {}", format!($($arg)*)) };
}

#[macro_export]
macro_rules! vlog {
    ($($arg:tt)*) => { if $crate::verbose() { $crate::log!($($arg)*) } };
}
