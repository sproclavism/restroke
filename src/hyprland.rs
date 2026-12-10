//! Talking to Hyprland's control socket (window context, cursor position).

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

/// Sends a request (`j/...` commands) to Hyprland's control socket. `None`
/// if Hyprland isn't running or doesn't answer quickly.
pub async fn request_async(cmd: &str) -> Option<serde_json::Value> {
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let path = format!("{runtime}/hypr/{sig}/.socket.sock");
    let query = async {
        let mut s = UnixStream::connect(path).await.ok()?;
        s.write_all(cmd.as_bytes()).await.ok()?;
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await.ok()?;
        serde_json::from_slice(&buf).ok()
    };
    tokio::time::timeout(Duration::from_millis(300), query)
        .await
        .ok()
        .flatten()
}

/// Blocking variant of a Hyprland socket request (`j/...` commands), for
/// threads without an async runtime. `None` if Hyprland isn't reachable.
pub fn request_sync(cmd: &str) -> Option<serde_json::Value> {
    use std::io::{Read, Write};
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").ok()?;
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok()?;
    let mut s = std::os::unix::net::UnixStream::connect(format!("{runtime}/hypr/{sig}/.socket.sock")).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(200))).ok()?;
    s.set_write_timeout(Some(Duration::from_millis(200))).ok()?;
    s.write_all(cmd.as_bytes()).ok()?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

/// The monitor under the cursor: its name, the cursor position within it
/// (logical pixels) and its scale.
pub fn cursor_monitor() -> Option<(String, (f64, f64), f64)> {
    let pos = request_sync("j/cursorpos")?;
    let (cx, cy) = (pos.get("x")?.as_f64()?, pos.get("y")?.as_f64()?);
    let monitors = request_sync("j/monitors")?;
    for m in monitors.as_array()? {
        let f = |k: &str| m.get(k).and_then(|v| v.as_f64());
        let (x, y, scale) = (f("x")?, f("y")?, f("scale")?);
        let (mut w, mut h) = (f("width")? / scale, f("height")? / scale);
        // Rotated by 90 or 270 degrees: logical width and height swap.
        if m.get("transform")
            .and_then(|t| t.as_i64())
            .is_some_and(|t| t % 2 == 1)
        {
            std::mem::swap(&mut w, &mut h);
        }
        if cx >= x && cx < x + w && cy >= y && cy < y + h {
            return Some((m.get("name")?.as_str()?.to_string(), (cx - x, cy - y), scale));
        }
    }
    None
}
