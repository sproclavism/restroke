//! Control socket between the `restroke` CLI and the running daemon.
//!
//! One JSON request line per connection, answered with one JSON line.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    /// Capture the next stroke instead of running an action.
    Record,
    Reload,
    Status,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Response {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Recorded, normalised stroke.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<Vec<(f64, f64)>>,
    /// Existing gestures that look like the recorded stroke: (name, score).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub similar: Vec<(String, f64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl Response {
    pub fn error(msg: impl Into<String>) -> Response {
        Response { error: Some(msg.into()), ..Default::default() }
    }
    pub fn message(msg: impl Into<String>) -> Response {
        Response { message: Some(msg.into()), ..Default::default() }
    }
}

pub type Incoming = (Request, oneshot::Sender<Response>);

pub fn socket_path() -> PathBuf {
    // Override for tests, so a test daemon can run next to the real one.
    if let Some(p) = std::env::var_os("RESTROKE_SOCKET") {
        return PathBuf::from(p);
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    dir.join("restroke.sock")
}

/// Binds the control socket, refusing to start if a daemon already listens.
pub async fn bind() -> Result<UnixListener> {
    let path = socket_path();
    if UnixStream::connect(&path).await.is_ok() {
        bail!("restroke is already running (socket {})", path.display());
    }
    let _ = std::fs::remove_file(&path);
    UnixListener::bind(&path).with_context(|| format!("binding {}", path.display()))
}

pub async fn serve(listener: UnixListener, tx: mpsc::UnboundedSender<Incoming>) {
    loop {
        let Ok((stream, _)) = listener.accept().await else { continue };
        let tx = tx.clone();
        tokio::spawn(async move {
            let (read, mut write) = stream.into_split();
            let mut line = String::new();
            if BufReader::new(read).read_line(&mut line).await.is_err() {
                return;
            }
            let resp = match serde_json::from_str::<Request>(&line) {
                Ok(req) => {
                    let (reply_tx, reply_rx) = oneshot::channel();
                    if tx.send((req, reply_tx)).is_err() {
                        return;
                    }
                    reply_rx.await.unwrap_or_else(|_| Response::error("daemon is shutting down"))
                }
                Err(e) => Response::error(format!("bad request: {e}")),
            };
            let mut out = serde_json::to_string(&resp).unwrap_or_default();
            out.push('\n');
            let _ = write.write_all(out.as_bytes()).await;
        });
    }
}

/// Sends a request to the running daemon.
pub async fn call(req: &Request, timeout: Duration) -> Result<Response> {
    let path = socket_path();
    let stream = UnixStream::connect(&path)
        .await
        .context("restroke daemon is not running (start it with `restroke run`)")?;
    let (read, mut write) = stream.into_split();
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    write.write_all(line.as_bytes()).await?;
    let mut resp = String::new();
    tokio::time::timeout(timeout, BufReader::new(read).read_line(&mut resp))
        .await
        .context("timed out waiting for the daemon")??;
    let resp: Response = serde_json::from_str(&resp).context("bad response from daemon")?;
    if let Some(e) = resp.error {
        bail!(e);
    }
    Ok(resp)
}
