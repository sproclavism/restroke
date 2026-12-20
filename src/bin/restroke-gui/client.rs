//! Talking to the daemon from the GUI: plain blocking socket calls, run off
//! the UI thread with `gio::spawn_blocking`.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use restroke::ipc::{self, Request, Response};

fn connect() -> Result<UnixStream> {
    UnixStream::connect(ipc::socket_path()).context("restroke isn't running")
}

fn send(stream: &mut UnixStream, req: &Request) -> Result<()> {
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    Ok(())
}

fn read_response(stream: &UnixStream) -> Result<Response> {
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    if line.is_empty() {
        bail!("the daemon closed the connection");
    }
    let resp: Response = serde_json::from_str(&line).context("bad response from daemon")?;
    if let Some(e) = &resp.error {
        bail!("{e}");
    }
    Ok(resp)
}

/// One request, one response.
pub fn call(req: &Request, timeout: Duration) -> Result<Response> {
    let mut stream = connect()?;
    stream.set_read_timeout(Some(timeout))?;
    send(&mut stream, req)?;
    read_response(&stream)
}

pub fn is_running() -> bool {
    call(&Request::Status, Duration::from_secs(1)).is_ok()
}

/// Asks the daemon to reload its config: `Ok(Some(message))` if it did,
/// `Ok(None)` if it isn't running, an error if the reload failed.
pub fn reload() -> Result<Option<String>> {
    if UnixStream::connect(ipc::socket_path()).is_err() {
        return Ok(None);
    }
    Ok(Some(
        call(&Request::Reload, Duration::from_secs(5))?
            .message
            .unwrap_or_default(),
    ))
}

pub fn window() -> Result<(String, String)> {
    call(&Request::Window, Duration::from_secs(2))?
        .window
        .context("no window information")
}

/// A recording in progress: [`Recording::wait`] blocks until a stroke is
/// drawn; [`Recording::cancel`] (from another thread) ends it early.
pub struct Recording {
    stream: UnixStream,
}

impl Recording {
    pub fn start() -> Result<Recording> {
        let mut stream = connect()?;
        send(&mut stream, &Request::Record)?;
        Ok(Recording { stream })
    }

    /// A handle that can cancel this recording.
    pub fn canceller(&self) -> Result<UnixStream> {
        Ok(self.stream.try_clone()?)
    }

    pub fn wait(self) -> Result<Response> {
        self.stream.set_read_timeout(Some(Duration::from_secs(300)))?;
        read_response(&self.stream)
    }
}

/// A stream of stroke reports (`restroke test`). Dropping it (or calling
/// `stop` on the canceller) ends the watch.
pub struct Watch {
    reader: BufReader<UnixStream>,
    _keep: UnixStream,
}

impl Watch {
    pub fn start(dry_run: bool) -> Result<(Watch, UnixStream)> {
        let mut stream = connect()?;
        send(&mut stream, &Request::Watch { dry_run })?;
        let keep = stream.try_clone()?;
        let cancel = stream.try_clone()?;
        Ok((
            Watch {
                reader: BufReader::new(stream),
                _keep: keep,
            },
            cancel,
        ))
    }

    pub fn next(&mut self) -> Result<Response> {
        let mut line = String::new();
        if self.reader.read_line(&mut line)? == 0 {
            bail!("the daemon stopped");
        }
        let resp: Response = serde_json::from_str(&line)?;
        if let Some(e) = &resp.error {
            bail!("{e}");
        }
        Ok(resp)
    }
}
