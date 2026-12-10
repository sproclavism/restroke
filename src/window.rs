//! Keeps track of the focused window (class and title).
//!
//! Hyprland reports focus changes on its event socket (`.socket2.sock`); with
//! `follow_mouse` that is the window under the pointer. The current window is
//! published through a `watch` channel so the daemon can apply per-app
//! settings (gestures on/off, gesture button) *before* a button is pressed.
//! Without Hyprland the window stays empty and only global gestures apply.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;

use crate::scopes::Window;
use crate::vlog;

fn socket_dir() -> Option<String> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    Some(format!("{runtime}/hypr/{sig}"))
}

/// Parses an `activewindow>>CLASS,TITLE` event line.
pub fn parse_event(line: &str) -> Option<Window> {
    let data = line.strip_prefix("activewindow>>")?;
    // The class can't contain a comma; the title can.
    let (class, title) = data.split_once(',').unwrap_or((data, ""));
    Some(Window {
        class: class.to_string(),
        title: title.to_string(),
    })
}

async fn current() -> Window {
    let v = crate::hyprland::request_async("j/activewindow").await;
    let get = |k: &str| {
        v.as_ref()
            .and_then(|v| v.get(k))
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string()
    };
    Window {
        class: get("class"),
        title: get("title"),
    }
}

/// Starts following the focused window. The receiver always holds the
/// latest known window.
pub fn spawn() -> watch::Receiver<Window> {
    let (tx, rx) = watch::channel(Window::default());
    let Some(dir) = socket_dir() else {
        vlog!("not running under Hyprland: app-specific gestures and settings are inactive");
        return rx;
    };
    tokio::spawn(async move {
        loop {
            if let Ok(stream) = UnixStream::connect(format!("{dir}/.socket2.sock")).await {
                let w = current().await;
                tx.send_if_modified(|cur| replace(cur, w));
                let mut lines = BufReader::new(stream).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(w) = parse_event(&line) {
                        tx.send_if_modified(|cur| replace(cur, w));
                    }
                }
            }
            if tx.is_closed() {
                return;
            }
            // Hyprland restarted or isn't up yet: try again shortly.
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    rx
}

fn replace(cur: &mut Window, new: Window) -> bool {
    if *cur == new {
        false
    } else {
        *cur = new;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events() {
        assert_eq!(
            parse_event("activewindow>>zen,Cats, Dogs - YouTube"),
            Some(Window {
                class: "zen".into(),
                title: "Cats, Dogs - YouTube".into()
            })
        );
        assert_eq!(parse_event("activewindow>>,"), Some(Window::default()));
        assert_eq!(parse_event("workspace>>2"), None);
        assert_eq!(parse_event("activewindowv2>>abc"), None);
    }
}
