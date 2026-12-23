use anyhow::{Context, Result};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::time::{Duration, SystemTime};
#[cfg(windows)]
use tokio::net::TcpStream;
#[cfg(unix)]
use tokio::net::UnixStream;

use crate::protocol::*;

/// Marker for a daemon socket that answers but belongs to another user. Kept
/// as a type so `wait_for_daemon` can tell it from a socket simply not yet
/// listening and carry the reason into its startup error.
#[derive(Debug)]
struct PeerRefused;

impl std::fmt::Display for PeerRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the daemon socket is served by another user's process")
    }
}

impl std::error::Error for PeerRefused {}

#[cfg(unix)]
async fn connect_daemon(key: &str) -> Result<UnixStream> {
    let path = socket_path(key);
    let stream = UnixStream::connect(&path)
        .await
        .with_context(|| format!("Failed to connect to daemon {key} at {}", path.display()))?;
    if !peer_is_this_user(&stream) {
        return Err(anyhow::Error::new(PeerRefused)).context(format!(
            "The daemon socket {} is served by another user's process, so this command was not \
             sent to it. Remove the socket if it is stale, or ask whoever owns it.",
            path.display()
        ));
    }
    Ok(stream)
}

#[cfg(windows)]
async fn connect_daemon(key: &str) -> Result<TcpStream> {
    let path = addr_path(key);
    let addr = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "Failed to read daemon {key} address file {}",
            path.display()
        )
    })?;
    let addr = addr.trim();
    TcpStream::connect(addr)
        .await
        .with_context(|| format!("Failed to connect to daemon {key} at {addr}"))
}

/// Read the daemon wait timeout from `DAEMON_WAIT_TIMEOUT_SECS`, defaulting to
/// 5. This is the whole budget a spawned daemon has to become reachable, so the
/// daemon derives its own startup lock wait from it (`daemon::lock_wait_timeout`)
/// — the spawned process inherits this environment.
pub(crate) fn daemon_wait_timeout() -> Duration {
    std::env::var("DAEMON_WAIT_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(5))
}

/// Try to send a request to the daemon for `key`. Returns an error if no
/// daemon is attached to that endpoint.
///
/// The key is what makes that scoping real: it selects one daemon's socket, so
/// a request can never be answered by a daemon attached to a different browser.
/// A single per-user socket would route this to whichever browser the first
/// command happened to resolve, silently ignoring the caller's `--browser` and
/// `--user-data-dir`.
pub async fn send_to_daemon(key: &str, request: &DaemonRequest) -> Result<DaemonResponse> {
    let mut stream = connect_daemon(key).await?;

    let req_bytes = serde_json::to_vec(request)?;
    write_msg(&mut stream, &req_bytes).await?;

    let resp_bytes = read_msg(&mut stream).await?;
    let response: DaemonResponse = serde_json::from_slice(&resp_bytes)?;
    Ok(response)
}

/// A daemon this command spawned, until it is known to be up.
pub struct SpawnedDaemon {
    process: std::process::Child,
    /// What it wrote to stderr. A file rather than a pipe: the daemon outlives
    /// this command, and writing to a pipe nobody reads any more panics it.
    stderr: Option<std::fs::File>,
}

impl SpawnedDaemon {
    fn start(mut command: std::process::Command) -> Result<Self> {
        // Elsewhere too, because a temp directory that can't be written to is
        // itself a reason the daemon fails. With no file at all it still runs.
        let stderr = tempfile::tempfile()
            .or_else(|_| tempfile::tempfile_in(dirs::home_dir().unwrap_or_default()))
            .ok();
        if let Some(copy) = stderr.as_ref().and_then(|file| file.try_clone().ok()) {
            command.stderr(copy);
        }
        Ok(Self {
            process: command.spawn()?,
            stderr,
        })
    }

    /// Why the daemon is gone, or `None` while it runs.
    fn startup_failure(&mut self) -> Option<anyhow::Error> {
        use std::io::{Read, Seek};
        let status = self.process.try_wait().ok()??;
        let mut said = Vec::new();
        if let Some(file) = &mut self.stderr {
            let _ = file.rewind();
            let _ = file.take(MAX_STARTUP_STDERR).read_to_end(&mut said);
        }
        let said = String::from_utf8_lossy(&said);
        Some(match said.trim() {
            "" => anyhow::anyhow!("The daemon exited while starting ({status})"),
            said => anyhow::anyhow!("The daemon exited while starting ({status}): {said}"),
        })
    }
}

/// How much of a failed daemon's stderr an error quotes.
const MAX_STARTUP_STDERR: u64 = 4096;

/// Spawn the daemon process in the background.
///
/// `browser` is descriptive only — it is recorded in the daemon's info file so
/// `list-daemons` can name the browser. The daemon's identity comes from
/// `ws_url` alone.
pub fn spawn_daemon(ws_url: &str, browser: &str) -> Result<SpawnedDaemon> {
    SpawnedDaemon::start(daemon_command(&std::env::current_exe()?, ws_url, browser))
}

/// The endpoint goes in the environment, not the arguments (see
/// [`crate::daemon::WS_URL_ENV`]).
fn daemon_command(exe: &std::path::Path, ws_url: &str, browser: &str) -> std::process::Command {
    let mut cmd = std::process::Command::new(exe);
    cmd.args(["__daemon__", browser])
        .env(crate::daemon::WS_URL_ENV, ws_url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    #[cfg(windows)]
    cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW

    cmd
}

/// Wait for the daemon socket for `key` to become available, with exponential
/// backoff.
///
/// Keyed for the same reason as [`send_to_daemon`]: the loop must wait for the
/// daemon this command just spawned for this endpoint, not settle for any
/// daemon that happens to be running.
///
/// A daemon that exits ends the wait at once, with the reason it gave.
pub async fn wait_for_daemon(key: &str, daemon: &mut SpawnedDaemon) -> Result<()> {
    let deadline = tokio::time::Instant::now() + daemon_wait_timeout();
    let mut delay = Duration::from_millis(50);
    // A socket answered but rejected us: that is not the "not listening yet"
    // case this loop waits out, so keep its reason for the timeout error.
    let mut refusal: Option<anyhow::Error> = None;
    loop {
        if tokio::time::Instant::now() > deadline {
            return Err(daemon_start_timeout(refusal.as_ref()));
        }
        // Looked at before the socket: another command's daemon may be the one
        // that got it, and then this one's end doesn't matter.
        let failure = daemon.startup_failure();
        match connect_daemon(key).await {
            Ok(_) => return Ok(()),
            Err(e) if e.downcast_ref::<PeerRefused>().is_some() => refusal = Some(e),
            Err(_) => {}
        }
        if let Some(failure) = failure {
            return Err(failure);
        }
        // Simple jitter based on current time subseconds
        let jitter = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| {
                Duration::from_millis(d.subsec_nanos() as u64 % (delay.as_millis() as u64 + 1))
            })
            .unwrap_or_default();
        tokio::time::sleep(delay + jitter).await;
        delay = (delay * 2).min(Duration::from_millis(500));
    }
}

/// The startup error keeps a peer refusal's reason; a socket that was simply
/// not listening yet still gets the plain timeout.
fn daemon_start_timeout(refusal: Option<&anyhow::Error>) -> anyhow::Error {
    let base = format!(
        "Daemon failed to start within {} seconds",
        daemon_wait_timeout().as_secs()
    );
    match refusal {
        Some(e) => anyhow::anyhow!("{base}: {e:#}"),
        None => anyhow::anyhow!("{base}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_peer_refusal_survives_the_startup_timeout() {
        let refusal = anyhow::Error::new(PeerRefused).context("socket owned by somebody else");
        let error = daemon_start_timeout(Some(&refusal));
        assert!(
            error.to_string().contains("socket owned by somebody else"),
            "{error:#}"
        );
        let plain = daemon_start_timeout(None);
        assert!(
            plain.to_string().starts_with("Daemon failed to start"),
            "{plain:#}"
        );
    }

    /// Waiting out the whole timeout for a daemon that is already gone told
    /// the caller nothing about why.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_daemon_that_dies_at_startup_says_why() {
        let daemon_that = |script: &str| {
            let mut command = std::process::Command::new("/bin/sh");
            command.args(["-c", script]);
            SpawnedDaemon::start(command).unwrap()
        };
        let started = std::time::Instant::now();
        let error = wait_for_daemon("no-such-key", &mut daemon_that("echo no room >&2; exit 3"))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("exit status: 3): no room"), "{error}");
        let error = wait_for_daemon("no-such-key", &mut daemon_that("exit 4"))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.ends_with("(exit status: 4)"), "{error}");
        assert!(started.elapsed() < daemon_wait_timeout());
    }

    #[test]
    fn daemon_endpoint_stays_out_of_its_arguments() {
        let url = "wss://cdp.example/devtools/browser?token=secret";
        let cmd = daemon_command(std::path::Path::new("chrome-devtools"), url, "chrome");

        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args, ["__daemon__", "chrome"]);
        let env = cmd
            .get_envs()
            .find(|(k, _)| *k == crate::daemon::WS_URL_ENV)
            .and_then(|(_, v)| v);
        assert_eq!(env, Some(std::ffi::OsStr::new(url)));
    }
}
