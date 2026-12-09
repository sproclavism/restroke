//! Running gesture actions.

use std::io;
use std::process::Stdio;

use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode, RelativeAxisCode};

use crate::config::Action;
use crate::devices::NAME_PREFIX;

/// A virtual keyboard + pointer used to send key combinations and clicks.
pub struct Injector {
    dev: VirtualDevice,
}

impl Injector {
    pub fn new() -> io::Result<Injector> {
        let mut keys = AttributeSet::<KeyCode>::new();
        for code in 1..=KeyCode::KEY_MICMUTE.code() {
            keys.insert(KeyCode::new(code));
        }
        for code in KeyCode::BTN_LEFT.code()..=KeyCode::BTN_TASK.code() {
            keys.insert(KeyCode::new(code));
        }
        let rel = AttributeSet::from_iter([RelativeAxisCode::REL_X, RelativeAxisCode::REL_Y]);
        let name = format!("{NAME_PREFIX} actions");
        let dev = VirtualDevice::builder()?
            .name(&name)
            .input_id(InputId::new(BusType::BUS_VIRTUAL, 0, 0, 1))
            .with_keys(&keys)?
            .with_relative_axes(&rel)?
            .build()?;
        Ok(Injector { dev })
    }

    fn key(&mut self, code: KeyCode, down: bool) -> io::Result<()> {
        self.dev.emit(&[InputEvent::new(EventType::KEY.0, code.code(), down as i32)])
    }

    /// Presses the keys in order and releases them in reverse order.
    pub fn combo(&mut self, keys: &[KeyCode]) -> io::Result<()> {
        for &k in keys {
            self.key(k, true)?;
        }
        for &k in keys.iter().rev() {
            self.key(k, false)?;
        }
        Ok(())
    }

    pub fn run(&mut self, action: &Action) -> io::Result<()> {
        match action {
            Action::Command(cmd) => spawn_command(cmd),
            Action::Key(keys) => self.combo(keys),
            Action::Button(b) => self.combo(&[*b]),
        }
    }
}

/// Runs `sh -c cmd` detached from the daemon (own process group, no stdin).
fn spawn_command(cmd: &str) -> io::Result<()> {
    let mut child = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(cmd)
        .stdin(Stdio::null())
        .process_group(0)
        .spawn()?;
    tokio::spawn(async move {
        let _ = child.wait().await; // reap
    });
    Ok(())
}
