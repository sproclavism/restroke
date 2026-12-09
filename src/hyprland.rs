//! Window context from Hyprland, for app-specific gestures.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// The class of the focused window, if Hyprland is running and answers fast.
pub async fn active_window_class() -> Option<String> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let path = format!("{runtime}/hypr/{sig}/.socket.sock");
    let query = async {
        let mut s = UnixStream::connect(path).await.ok()?;
        s.write_all(b"j/activewindow").await.ok()?;
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.ok()?;
        let v: serde_json::Value = serde_json::from_slice(&buf).ok()?;
        v.get("class")?.as_str().map(str::to_string)
    };
    tokio::time::timeout(Duration::from_millis(300), query).await.ok().flatten()
}
