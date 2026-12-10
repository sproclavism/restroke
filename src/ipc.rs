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
    /// The window under the pointer (class and title).
    Window,
    /// Stream a report for every stroke (`restroke test`). With `dry_run`,
    /// no actions run while this connection is open.
    Watch {
        dry_run: bool,
    },
}

/// What happened with one stroke, for `restroke test`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StrokeReport {
    pub device: String,
    pub window_class: String,
    pub window_title: String,
    /// The window's groups/apps, e.g. `YouTube › Browsers › global`.
    pub applies: String,
    /// `false` if gestures are turned off for this window.
    pub gestures_enabled: bool,
    pub min_score: f64,
    /// Best matches first.
    pub candidates: Vec<Candidate>,
    /// Name of the gesture that matched, if any.
    pub matched: Option<String>,
    /// Whether its action was run (not in a dry run).
    pub ran: bool,
    /// `cancelled`, `too short`, `recorded`, or empty.
    pub note: String,
    /// The drawn stroke, normalised (as stored in the config).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<(f64, f64)>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Candidate {
    pub name: String,
    /// Where the gesture is defined: `global` or a group/app name.
    pub place: String,
    pub score: f64,
    pub action: String,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<StrokeReport>,
    /// For `Window`: (class, title).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<(String, String)>,
}

impl Response {
    pub fn error(msg: impl Into<String>) -> Response {
        Response {
            error: Some(msg.into()),
            ..Default::default()
        }
    }
    pub fn message(msg: impl Into<String>) -> Response {
        Response {
            message: Some(msg.into()),
            ..Default::default()
        }
    }
}

/// How the daemon answers a request.
pub enum Reply {
    Once(oneshot::Sender<Response>),
    /// For `Watch`: any number of responses until either side hangs up.
    Stream(mpsc::UnboundedSender<Response>),
}

pub type Incoming = (Request, Reply);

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
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        let tx = tx.clone();
        tokio::spawn(async move {
            let (read, mut write) = stream.into_split();
            let mut read = BufReader::new(read);
            let mut line = String::new();
            if read.read_line(&mut line).await.is_err() {
                return;
            }
            let send = |resp: &Response| {
                let mut out = serde_json::to_string(resp).unwrap_or_default();
                out.push('\n');
                out
            };
            match serde_json::from_str::<Request>(&line) {
                Ok(req @ Request::Watch { .. }) => {
                    let (stream_tx, mut stream_rx) = mpsc::unbounded_channel();
                    if tx.send((req, Reply::Stream(stream_tx))).is_err() {
                        return;
                    }
                    // Forward until the client hangs up (read returns EOF)
                    // or the daemon drops the stream.
                    let mut buf = String::new();
                    loop {
                        tokio::select! {
                            msg = stream_rx.recv() => match msg {
                                Some(resp) => {
                                    if write.write_all(send(&resp).as_bytes()).await.is_err() {
                                        return;
                                    }
                                }
                                None => return,
                            },
                            n = read.read_line(&mut buf) => {
                                if matches!(n, Ok(0) | Err(_)) {
                                    return;
                                }
                                buf.clear();
                            }
                        }
                    }
                }
                Ok(req) => {
                    let (reply_tx, reply_rx) = oneshot::channel();
                    if tx.send((req, Reply::Once(reply_tx))).is_err() {
                        return;
                    }
                    let resp = reply_rx
                        .await
                        .unwrap_or_else(|_| Response::error("daemon is shutting down"));
                    let _ = write.write_all(send(&resp).as_bytes()).await;
                }
                Err(e) => {
                    let _ = write
                        .write_all(send(&Response::error(format!("bad request: {e}"))).as_bytes())
                        .await;
                }
            }
        });
    }
}

/// Starts a `Watch` stream; returns a reader yielding one response per line.
pub async fn watch(
    dry_run: bool,
) -> Result<(
    BufReader<tokio::net::unix::OwnedReadHalf>,
    tokio::net::unix::OwnedWriteHalf,
)> {
    let stream = UnixStream::connect(socket_path())
        .await
        .context("restroke daemon is not running (start it with `restroke run`)")?;
    let (read, mut write) = stream.into_split();
    let mut line = serde_json::to_string(&Request::Watch { dry_run })?;
    line.push('\n');
    write.write_all(line.as_bytes()).await?;
    // Keep the write half: dropping it would tell the daemon we left.
    Ok((BufReader::new(read), write))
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
