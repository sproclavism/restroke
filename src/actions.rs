//! Running gesture actions.

use std::io;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, BusType, EventType, InputEvent, InputId, KeyCode, RelativeAxisCode};

use crate::config::Action;
use crate::devices::NAME_PREFIX;

/// Pause between the combinations of a `keys` sequence.
const SEQUENCE_GAP: Duration = Duration::from_millis(15);

/// A virtual keyboard + pointer used to send key combinations and clicks.
/// Cheap to clone; clones share the device.
#[derive(Clone)]
pub struct Injector {
    dev: Arc<Mutex<VirtualDevice>>,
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
        Ok(Injector {
            dev: Arc::new(Mutex::new(dev)),
        })
    }

    /// Presses the keys in order and releases them in reverse order.
    pub fn combo(&self, keys: &[KeyCode]) -> io::Result<()> {
        let mut dev = self.dev.lock().unwrap_or_else(|e| e.into_inner());
        let mut key = |code: KeyCode, down: bool| {
            dev.emit(&[InputEvent::new(EventType::KEY.0, code.code(), down as i32)])
        };
        for &k in keys {
            key(k, true)?;
        }
        for &k in keys.iter().rev() {
            key(k, false)?;
        }
        Ok(())
    }

    pub fn run(&self, action: &Action) -> io::Result<()> {
        match action {
            Action::Command(cmd) => spawn_command(cmd),
            Action::Key(keys) => self.combo(keys),
            Action::Button(b) => self.combo(&[*b]),
            Action::Keys(seq) => {
                // Asynchronously, so the pauses never hold up input handling.
                let (this, seq) = (self.clone(), seq.clone());
                tokio::spawn(async move {
                    for (i, keys) in seq.iter().enumerate() {
                        if i > 0 {
                            tokio::time::sleep(SEQUENCE_GAP).await;
                        }
                        if let Err(e) = this.combo(keys) {
                            crate::log!("key sequence failed: {e}");
                            return;
                        }
                    }
                });
                Ok(())
            }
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
