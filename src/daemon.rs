use anyhow::{Context, Result};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(windows)]
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::net::UnixListener;

use crate::cdp::{is_connection_lost, CdpClient};
use crate::commands::executor;
use crate::error::ErrorCode;
use crate::protocol::*;
use crate::result::CommandResult;
use crate::telemetry;

/// Carries the endpoint from the CLI to the daemon it spawns. Every local user
/// can read a process's arguments, but only its owner can read its
/// environment, and a hosted CDP service may put an API key in the URL.
pub const WS_URL_ENV: &str = "CHROME_DEVTOOLS_DAEMON_WS_URL";

/// The endpoint and browser label for `__daemon__`. The spawner passes
/// `__daemon__ <browser>` with the endpoint in [`WS_URL_ENV`]. Without that
/// variable the spawner is an older binary, which passes
/// `__daemon__ <ws_url> [browser]`: a CLI that started before an in-place
/// upgrade spawns the new binary at its own path.
///
/// Kept pure so it is unit-testable without setting env vars.
pub fn daemon_target(args: &[String], env_ws_url: Option<String>) -> Option<(String, String)> {
    // Descriptive only, for `list-daemons`, so default rather than fail.
    let browser = |i: usize| args.get(i).cloned().unwrap_or_else(|| "chrome".into());
    match env_ws_url {
        Some(ws_url) => Some((ws_url, browser(2))),
        None => Some((args.get(2)?.clone(), browser(3))),
    }
}

/// Read the daemon idle timeout from `DAEMON_IDLE_TIMEOUT_SECS`, defaulting to 300 (5 minutes).
fn idle_timeout() -> Duration {
    parse_idle_timeout(std::env::var("DAEMON_IDLE_TIMEOUT_SECS").ok().as_deref())
}

/// `0` falls back to the default rather than meaning "don't wait": a daemon
/// that exits the moment it is idle makes every command reconnect, and each
/// reconnect can ask the user to approve it again.
///
/// Kept pure so it is unit-testable without setting env vars.
fn parse_idle_timeout(value: Option<&str>) -> Duration {
    value
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&secs| secs > 0)
        .map(Duration::from_secs)
        .unwrap_or(Duration::from_secs(300))
}

/// Result of handling a single daemon connection.
enum ConnectionOutcome {
    /// Continue accepting new connections.
    Continue,
    /// Fatal error occurred; daemon should exit.
    Fatal,
}

/// Path-parameterized body of [`open_lock_file`], so tests can exercise the
/// hostile-path checks against a scratch directory instead of the real
/// `temp_dir()`.
pub(crate) fn open_lock_file_at(path: &std::path::Path) -> Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        opts.mode(0o600);
    }
    let f = opts
        .open(path)
        .with_context(|| format!("Failed to open daemon lock file {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let md = f.metadata().with_context(|| {
            format!(
                "Failed to read metadata of daemon lock file {}",
                path.display()
            )
        })?;
        // SAFETY: geteuid() is a pure kernel query with no preconditions; it
        // is thread-safe and cannot fail.
        if !md.is_file() || md.uid() != unsafe { libc::geteuid() } {
            anyhow::bail!(
                "Daemon lock path {} is not a regular file owned by the current user; refusing to lock it",
                path.display()
            );
        }
    }
    Ok(f)
}

/// Write this process's PID to `path`, without trusting the path it lives at.
///
/// `std::fs::write` opens with `O_CREAT | O_TRUNC` and **follows symlinks**,
/// which is the one hostile-path hole the read side doesn't cover: on Linux's
/// shared /tmp, another user can pre-create
/// `chrome-devtools-daemon-<victim-uid>.pid` as a symlink to any file the
/// victim can write, and the first `chrome-devtools` invocation would then
/// truncate that file and write a PID into it. The startup lock is no defense
/// — the squatter never takes it, and it guards a different path.
///
/// So this mirrors [`open_lock_file_at`]: O_NOFOLLOW refuses the symlink,
/// O_NONBLOCK keeps a planted FIFO from wedging the open (the `is_file` check
/// then rejects it), and mode 0o600 creates it unreadable by others. The
/// truncation is deliberately deferred until after the checks pass, and the
/// checks run against the already-open fd rather than the path, so there is no
/// window to swap the file in between. A hardlink to someone else's file would
/// pass the uid check, but planting one requires owning the target under
/// Linux's default `protected_hardlinks`.
#[cfg(unix)]
fn write_private_file_checked(path: &std::path::Path, contents: &[u8], what: &str) -> Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        // Not O_TRUNC: truncating is destructive, so it waits for the checks.
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("Failed to open daemon {what} file {}", path.display()))?;
    let md = f.metadata().with_context(|| {
        format!(
            "Failed to read metadata of daemon {what} file {}",
            path.display()
        )
    })?;
    // SAFETY: geteuid() is a pure kernel query with no preconditions; it is
    // thread-safe and cannot fail.
    if !md.is_file() || md.uid() != unsafe { libc::geteuid() } {
        anyhow::bail!(
            "Daemon {what} path {} is not a regular file owned by the current user; refusing to write it",
            path.display()
        );
    }
    f.set_len(0)
        .with_context(|| format!("Failed to truncate daemon {what} file {}", path.display()))?;
    f.write_all(contents)
        .with_context(|| format!("Failed to write daemon {what} file {}", path.display()))
}

/// Windows has no O_NOFOLLOW, and `%TEMP%` is already per-user, so the
/// shared-/tmp squatting the Unix version defends against doesn't apply.
#[cfg(not(unix))]
fn write_private_file_checked(path: &std::path::Path, contents: &[u8], what: &str) -> Result<()> {
    std::fs::write(path, contents)
        .with_context(|| format!("Failed to write daemon {what} file {}", path.display()))
}

/// Write this process's PID to `path` (see [`write_private_file_checked`]).
fn write_pid_file_checked(path: &std::path::Path) -> Result<()> {
    write_private_file_checked(path, std::process::id().to_string().as_bytes(), "PID")
}

/// Publish the daemon's metadata sidecar, so `list-daemons` can name the
/// browser without inspecting process arguments.
///
/// Best-effort by design: readers tolerate a missing info file, so a failure
/// here is reported to the daemon's (usually null) stderr rather than failing
/// startup — losing a display column must not cost a working daemon.
fn write_info_file(key: &str, browser: &str, ws_url: &str) {
    let info = crate::protocol::DaemonInfo {
        browser: browser.to_string(),
        ws_url: ws_url.to_string(),
        pid: std::process::id(),
        started_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        version: Some(env!("CARGO_PKG_VERSION").to_string()),
    };
    let path = crate::protocol::info_path(key);
    match serde_json::to_vec(&info) {
        Ok(bytes) => {
            if let Err(e) = write_private_file_checked(&path, &bytes, "info") {
                eprintln!("daemon: could not write info file: {e:#}");
            }
        }
        Err(e) => eprintln!("daemon: could not serialize info file: {e}"),
    }
}

/// Ceiling on the lock wait. Legitimate holders (a predecessor's cleanup,
/// another daemon's startup) finish in milliseconds; anything longer means the
/// lock is wedged or squatted, so there is no reason to wait past this even
/// when the client is willing to.
const LOCK_WAIT_CEILING: Duration = Duration::from_secs(2);

/// How long startup will wait for the daemon-file lock, given the CLI's own
/// wait budget. Half the budget, capped at [`LOCK_WAIT_CEILING`]: the lock
/// wait must stay strictly shorter than the client's deadline, or a daemon
/// that spent the whole budget waiting here would bind at the exact moment
/// `wait_for_daemon` gives up, and the CLI would fall back to direct execution
/// despite a usable daemon. Halving (rather than subtracting a fixed margin)
/// keeps that true for every value `DAEMON_WAIT_TIMEOUT_SECS` accepts, and
/// leaves the other half for the pid write and bind that follow.
///
/// Kept pure so the relationship is unit-testable without setting env vars.
fn derive_lock_wait_timeout(client_timeout: Duration) -> Duration {
    (client_timeout / 2).min(LOCK_WAIT_CEILING)
}

/// The lock wait for this process. The daemon is spawned by the CLI and
/// inherits its environment, so both sides read the same
/// `DAEMON_WAIT_TIMEOUT_SECS` (default 5s, see `client.rs`).
fn lock_wait_timeout() -> Duration {
    derive_lock_wait_timeout(crate::client::daemon_wait_timeout())
}

/// Acquire the cross-process lock serializing the daemon-file critical
/// sections: startup's pid-write/rebind and cleanup's check-then-remove.
/// The OS releases the lock when the handle drops.
///
/// Errors instead of degrading: the lock is what makes ownership handoff
/// correct, and a daemon that can't create a file in temp_dir couldn't write
/// its PID file either — failing here just surfaces the cause sooner. The
/// wait is bounded because an indefinite `lock()` would let any process that
/// pre-acquired the predictable lock path park daemon startup forever.
/// Async (poll + `tokio::time::sleep`) so a contended lock never blocks the
/// runtime's worker thread.
pub(crate) async fn lock_daemon_files() -> Result<std::fs::File> {
    lock_daemon_files_at(&lock_path()).await
}

/// Path-parameterized body of [`lock_daemon_files`], mirroring
/// [`open_lock_file_at`] and [`cleanup_at`], so tests can exercise callers of
/// the startup lock against a scratch file instead of contending for the real
/// one — which a concurrently starting daemon on the same machine could
/// otherwise hold, making those tests flaky in both directions.
pub(crate) async fn lock_daemon_files_at(path: &std::path::Path) -> Result<std::fs::File> {
    let f = open_lock_file_at(path)?;
    let timeout = lock_wait_timeout();
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match f.try_lock() {
            Ok(()) => return Ok(f),
            Err(std::fs::TryLockError::WouldBlock) => {
                if tokio::time::Instant::now() >= deadline {
                    anyhow::bail!(
                        "Timed out after {timeout:?} waiting for daemon lock file {} (held by another process)",
                        path.display()
                    );
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(e).with_context(|| {
                    format!("Failed to lock daemon lock file {}", path.display())
                });
            }
        }
    }
}

/// Best-effort removal of the daemon's socket/address and PID files.
///
/// Only cleans up when the PID file still names this process: the paths are
/// shared, so a stale-but-alive old daemon exiting must not delete the files
/// of a newer daemon that has since rebound them. The ownership check and the
/// removals happen under the daemon-file lock so a replacement can't write
/// its pid and rebind in between (it would keep running but be unreachable,
/// and every later CLI call would spawn yet another daemon).
///
/// The `eprintln!` diagnostics here are only visible when `__daemon__` is run
/// in a foreground terminal: `spawn_daemon` detaches with stderr to a file
/// that only a failed startup is read from.
/// That's acceptable — every branch below fails safe (files are left in
/// place and self-heal on the next daemon start), so the messages exist for
/// interactive debugging, not operational monitoring.
fn cleanup() {
    // Published by run_daemon before the guard is armed. Unset means nothing
    // has been written yet, so there is nothing to remove.
    let Some(key) = INSTANCE_KEY.get() else {
        return;
    };
    #[cfg(unix)]
    let endpoint = socket_path(key);
    #[cfg(windows)]
    let endpoint = addr_path(key);
    cleanup_at(&lock_path(), &pid_path(key), &endpoint, &info_path(key));
}

/// This daemon's instance key, so [`cleanup`] can derive its paths when it
/// runs from a `Drop` guard, a signal handler or the panic hook — none of
/// which can be passed an argument.
static INSTANCE_KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Path-parameterized body of [`cleanup`] (see its doc for the locking and
/// ownership rules), so tests can drive it against a scratch directory
/// instead of the real `temp_dir()` files.
fn cleanup_at(
    lock: &std::path::Path,
    pid: &std::path::Path,
    endpoint: &std::path::Path,
    info: &std::path::Path,
) {
    // `lock_file` holds the OS lock until it drops at the end of this scope,
    // covering the ownership check and removals below.
    let lock_file = match open_lock_file_at(lock) {
        Ok(f) => f,
        Err(e) => {
            // Without the lock, removal could race a replacement's startup —
            // leaving the files is the safe side (they self-heal on the next
            // daemon start), but say why so the cause isn't swallowed.
            // open_lock_file_at's error already names the operation and path.
            eprintln!("daemon: leaving socket/PID files in place: {e:#}");
            return;
        }
    };
    match lock_file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            // Contended: a replacement is mid-startup. Its rebind supersedes
            // our files, and any leftovers self-heal on the next start.
            return;
        }
        Err(std::fs::TryLockError::Error(e)) => {
            eprintln!(
                "daemon: leaving socket/PID files in place: cannot lock {}: {e}",
                lock.display()
            );
            return;
        }
    }
    // Same trust rule as `kill-daemon`'s read, in one place: a PID file is
    // only believable if it's a regular file we own and small enough to be a
    // PID. Any failure means "not provably ours", which leaves the files in
    // place — the safe side, and where an unreadable file already landed.
    #[cfg(unix)]
    let contents = crate::read_pid_file_checked(pid).ok();
    #[cfg(not(unix))]
    let contents = std::fs::read_to_string(pid).ok();
    let owns_files =
        contents.and_then(|s| s.trim().parse::<u32>().ok()) == Some(std::process::id());
    if !owns_files {
        return;
    }
    let _ = std::fs::remove_file(endpoint);
    let _ = std::fs::remove_file(info);
    let _ = std::fs::remove_file(pid);
}

/// Removes the daemon's on-disk files when `run_daemon`'s frame is left for
/// any reason: normal return, early `?` error, or an unwinding panic.
/// (SIGKILL and other non-catchable terminations are inherently not covered.)
struct CleanupGuard;

impl Drop for CleanupGuard {
    fn drop(&mut self) {
        cleanup();
    }
}

/// A macro (not a generic fn) because the Unix `UnixListener` and Windows
/// `TcpListener` have no common accept trait; the cfg-gated call site passes
/// whichever exists. Contract for callers:
/// - `$accept` is re-evaluated every iteration (pass `listener.accept()`,
///   which creates a fresh accept future each time around the loop).
/// - `$shutdown` is polled by `&mut` reference, so the caller must pin it
///   first (`tokio::pin!`); passing an unpinned future fails to compile.
macro_rules! run_accept_loop_body {
    ($accept:expr, $client:expr, $ws_url:expr, $browser:expr, $shutdown:expr) => {
        loop {
            tokio::select! {
                // Shutdown first, and `biased` so a ready signal always wins
                // over a ready accept instead of being picked at random —
                // otherwise a steady stream of requests can defer the exit by
                // an iteration at a time.
                biased;
                _ = &mut $shutdown => {
                    // SIGTERM/SIGINT (or Ctrl-C on Windows) — exit cleanly.
                    // Only observed between requests: an in-flight command
                    // finishes and its response is written before shutdown, so
                    // a daemon busy with a slow CDP call exits late, not now.
                    break;
                }
                accept = tokio::time::timeout(idle_timeout(), $accept) => match accept {
                    Ok(Ok((stream, _))) if !crate::protocol::peer_is_this_user(&stream) => {
                        eprintln!("daemon: refused a connection from another user");
                    }
                    Ok(Ok((stream, _))) => match handle_connection(stream, $client, $ws_url, $browser).await {
                        ConnectionOutcome::Continue => {}
                        ConnectionOutcome::Fatal => break,
                    },
                    Ok(Err(e)) => {
                        eprintln!("daemon: accept error: {e}");
                    }
                    Err(_) => {
                        // Idle timeout — exit
                        break;
                    }
                },
                // With network mocks set, the page's requests wait on answers
                // that only reads produce, so keep reading between commands.
                // Each event restarts the idle timer above, so a busy page
                // keeps the daemon (and its mocks) alive.
                pumped = async {
                    match $client.as_mut() {
                        Some(c) if c.wants_idle_reads() => c.pump_once().await,
                        _ => std::future::pending().await,
                    }
                } => {
                    if let Err(e) = pumped {
                        if is_connection_lost(&e) {
                            break;
                        }
                    }
                }
            }
        }
    };
}

/// SIGTERM/SIGINT must be turned into a normal accept-loop exit: their
/// default disposition kills the process without unwinding, so `CleanupGuard`
/// would never run and the socket/PID files would go stale. SIGHUP is
/// deliberately left unhandled — convention reserves it for config reload,
/// not shutdown. SIGQUIT is left unhandled too, for the opposite reason: it
/// means "stop now and dump core", so honoring it as a graceful exit would
/// defeat its purpose. Both therefore skip cleanup, as does SIGKILL; the
/// leftover files are harmless and self-heal on the next daemon start.
#[cfg(unix)]
fn shutdown_signal() -> impl std::future::Future<Output = ()> {
    use tokio::signal::unix::{signal, SignalKind};
    // A plain fn returning a future (not an async fn) so the signal streams
    // are registered right here, when the caller sets up shutdown handling —
    // an async fn would defer registration to the first poll, leaving a
    // window during startup where a signal still hits the default
    // disposition and skips CleanupGuard.
    let sigterm = signal(SignalKind::terminate()).ok();
    let sigint = signal(SignalKind::interrupt()).ok();
    async move {
        // A stream that failed to register keeps its default disposition
        // (terminate without cleanup — as before this handler existed). One
        // that registered MUST still be drained here: registration replaces
        // the default handler, so ignoring it would make that signal a no-op
        // and the daemon unkillable by it.
        match (sigterm, sigint) {
            (Some(mut term), Some(mut int)) => {
                tokio::select! {
                    _ = term.recv() => {}
                    _ = int.recv() => {}
                }
            }
            (Some(mut term), None) => {
                term.recv().await;
            }
            (None, Some(mut int)) => {
                int.recv().await;
            }
            (None, None) => std::future::pending().await,
        }
    }
}

/// Best-effort on Windows: the daemon is spawned with CREATE_NO_WINDOW (no
/// console), so SetConsoleCtrlHandler-based Ctrl-C delivery typically never
/// fires for a backgrounded daemon. It does work when `__daemon__` is run
/// manually in a foreground console for debugging.
#[cfg(windows)]
fn shutdown_signal() -> impl std::future::Future<Output = ()> {
    // Registered eagerly for the same reason as the Unix version.
    let ctrl_c = tokio::signal::windows::ctrl_c().ok();
    async move {
        match ctrl_c {
            Some(mut c) => {
                c.recv().await;
            }
            None => std::future::pending().await,
        }
    }
}

pub async fn run_daemon(ws_url: &str, browser: &str) -> Result<()> {
    // Published before the guard is armed: this only sets an in-memory cell —
    // nothing on disk yet — and cleanup() needs it to find the files at all.
    let key = crate::protocol::instance_key(ws_url);
    let key = INSTANCE_KEY.get_or_init(|| key).clone();

    // Armed before anything is written: cleanup() verifies pid-file ownership
    // first, so firing "too early" is a no-op, and this declaration order
    // means the startup lock below is released (locals drop in reverse order)
    // before the guard's cleanup() tries to take it — no self-deadlock on an
    // early `?` return or panic. Covers every way this frame is left,
    // including unwinding panics, which previously leaked the files.
    let _guard = CleanupGuard;

    // Signal streams are registered here — before the lock wait and bind —
    // so a SIGTERM during startup is buffered for the accept loop instead of
    // killing the process without cleanup.
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    // Startup critical section: the pid write and endpoint (re)bind must not
    // interleave with a predecessor's cleanup() check-then-remove, or the
    // predecessor can delete files this daemon just claimed.
    let startup_lock = lock_daemon_files().await?;

    // Order matters beyond this function: the PID file is written *before* the
    // endpoint is bound, and both happen under `startup_lock`. `kill-daemon`
    // relies on that pairing — holding the same lock, it can treat a live
    // listener as proof that the PID it just read is this daemon's, because no
    // daemon can have bound the socket without its PID already being on disk.
    // Reordering these, or moving either outside the lock, breaks that.
    write_pid_file_checked(&pid_path(&key))?;
    write_info_file(&key, browser, ws_url);

    #[cfg(unix)]
    let listener = {
        // Clean up stale socket
        let sock = socket_path(&key);
        let _ = std::fs::remove_file(&sock);

        // Bind socket FIRST so the CLI knows the daemon is alive and can connect.
        // If we wait for CdpClient::connect first, a macOS network permission prompt
        // can block the daemon and cause the CLI's 5-second wait_for_daemon timeout to expire.
        UnixListener::bind(&sock)
            .with_context(|| format!("Failed to listen on {}", sock.display()))?
    };

    #[cfg(windows)]
    let listener = {
        // Clean up stale address file
        let _ = std::fs::remove_file(addr_path(&key));

        // Bind listener FIRST so the CLI knows the daemon is alive and can connect.
        // If we wait for CdpClient::connect first, a Chrome/network permission prompt
        // can block the daemon and cause the CLI's 5-second wait_for_daemon timeout to expire.
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr_file = addr_path(&key);
        std::fs::write(&addr_file, listener.local_addr()?.to_string()).with_context(|| {
            format!(
                "Failed to write daemon address file {}",
                addr_file.display()
            )
        })?;
        listener
    };

    drop(startup_lock);

    // We don't connect immediately. We wait for the first connection from the CLI.
    // This ensures the CLI wait_for_daemon() succeeds, and the CLI blocks on read_msg()
    // while the daemon handles the potentially slow macOS/Chrome network permission prompt.
    let mut client: Option<CdpClient> = None;

    // Signal readiness by socket/address existence (it's already bound)
    run_accept_loop_body!(listener.accept(), &mut client, ws_url, browser, shutdown);

    // File cleanup is handled by `_guard` (also covers signal/panic exits).

    // Shut down telemetry before exiting so the background thread
    // flushes pending entries and exits cleanly.
    telemetry::shutdown_logger();

    Ok(())
}

async fn handle_connection<S>(
    mut stream: S,
    client: &mut Option<CdpClient>,
    ws_url: &str,
    browser: &str,
) -> ConnectionOutcome
where
    S: AsyncReadExt + AsyncWriteExt + Unpin,
{
    let req_bytes = match read_msg(&mut stream).await {
        Ok(b) => b,
        Err(e) => {
            eprintln!("daemon: read error: {e}");
            return ConnectionOutcome::Continue;
        }
    };

    let request: DaemonRequest = match serde_json::from_slice(&req_bytes) {
        Ok(r) => r,
        Err(e) => {
            let resp = DaemonResponse {
                success: false,
                output: String::new(),
                error: format!("Invalid request: {e}"),
                navigated_to: None,
                target_id: None,
                error_code: Some(ErrorCode::InvalidInput as u32),
                ..Default::default()
            };
            if let Ok(resp_bytes) = serde_json::to_vec(&with_version(resp)) {
                let _ = write_msg(&mut stream, &resp_bytes).await;
            }
            return ConnectionOutcome::Continue;
        }
    };

    // Connect lazily
    if client.is_none() {
        let label = crate::browser::display_name(browser);
        match CdpClient::connect(ws_url, &label).await {
            Ok(c) => *client = Some(c),
            Err(e) => {
                let resp = DaemonResponse {
                    success: false,
                    output: String::new(),
                    // No prefix: CdpClient::connect's error already names the
                    // browser and the endpoint, so wrapping it here produced
                    // "Failed to connect to X: Failed to connect to X at ...".
                    error: format!("{e:#}"),
                    navigated_to: None,
                    target_id: None,
                    error_code: Some(ErrorCode::ChromeConnection as u32),
                    ..Default::default()
                };
                if let Ok(resp_bytes) = serde_json::to_vec(&with_version(resp)) {
                    let _ = write_msg(&mut stream, &resp_bytes).await;
                }
                // Exit daemon if we can't connect, so the next CLI call will spawn a fresh daemon
                return ConnectionOutcome::Fatal;
            }
        }
    }

    let (mut response, is_fatal) = match client.as_mut() {
        Some(client) => handle_request(client, &request).await,
        None => (
            DaemonResponse {
                success: false,
                output: String::new(),
                error: format!(
                    "Failed to connect to {}: client initialization failed",
                    crate::browser::display_name(browser)
                ),
                navigated_to: None,
                target_id: None,
                error_code: Some(ErrorCode::ChromeConnection as u32),
                ..Default::default()
            },
            false,
        ),
    };

    // Fatal means Chrome's WebSocket is gone: exit the daemon so it can be
    // respawned cleanly next time.
    if is_fatal {
        // A command can succeed yet lose the socket while detaching its
        // one-off session. It keeps its success output; advice belongs only on
        // an error response, where a bare transport error would not tell the
        // caller (often an agent) that the daemon is gone. A read-only
        // reconnect comes first: the action may have taken effect already.
        if !response.success {
            response.error.push_str(&lost_connection_advice(browser));
            // The code, not the text above, is how `caffeinate` tells that its
            // connection died from any other failed check.
            response.error_code = Some(ErrorCode::WebSocketDisconnected as u32);
        }
    }

    if let Ok(resp_bytes) = serde_json::to_vec(&with_version(response)) {
        let _ = write_msg(&mut stream, &resp_bytes).await;
    }

    if is_fatal {
        ConnectionOutcome::Fatal
    } else {
        ConnectionOutcome::Continue
    }
}

/// Advice appended to a fatal connection error. `caffeinate` replaces this
/// part with its own and uses only the original error's first line as the
/// cause, so wording here stays specific to ordinary commands.
fn lost_connection_advice(browser: &str) -> String {
    let name = crate::browser::display_name(browser);
    format!(
        "\nLost the connection to {name}, so the daemon has exited. Run a read-only command such \
         as `list-pages` to reconnect, using the same browser/profile or `--ws-endpoint` \
         selection flags as the failed command, then verify whether the original action took \
         effect before repeating it. {name} may ask you to approve the new connection."
    )
}

/// Stamp a response with this daemon's version, for the CLI's mismatch check.
fn with_version(mut response: DaemonResponse) -> DaemonResponse {
    response.version = Some(env!("CARGO_PKG_VERSION").to_string());
    response
}

/// What a command ends in once the objects its page logged are released, and
/// whether that found the connection gone, the only way it fails. The command
/// came first and may have acted on the page, so its own outcome stands. Only
/// `caffeinate` has no other: it asks whether the connection is up.
fn after_release(
    cmd_name: &str,
    result: Result<CommandResult>,
    released: Result<()>,
) -> (Result<CommandResult>, bool) {
    match released {
        Ok(()) => (result, false),
        Err(e) if cmd_name == "caffeinate" => (Err(e), true),
        Err(_) => (result, true),
    }
}

/// Run one request. The flag says it failed because Chrome's connection is
/// gone, which the daemon exits on.
async fn handle_request(client: &mut CdpClient, req: &DaemonRequest) -> (DaemonResponse, bool) {
    let start = std::time::Instant::now();
    let cmd_name = req.command.as_str();
    let result = executor::execute_command(client, req).await;
    // Whatever the command was, `caffeinate` included, it may have read
    // console messages. A dead connection has nothing left to release.
    let lost = result
        .as_ref()
        .map_or_else(is_connection_lost, |r| r.connection_lost);
    let released = if lost {
        Ok(())
    } else {
        client.release_console_objects().await
    };
    let (result, release_lost) = after_release(cmd_name, result, released);
    match result {
        Ok(result) => {
            let duration = start.elapsed();
            // `caffeinate` checks every few seconds, which would bury real
            // commands in the log. A failed check is still logged below.
            if cmd_name != "caffeinate" {
                telemetry::log_command(cmd_name, duration, true, result.error_code);
            }
            let connection_lost = result.connection_lost || release_lost;
            let response = DaemonResponse {
                success: true,
                output: result.output,
                error: String::new(),
                navigated_to: result.navigated_to,
                same_document: result.same_document,
                target_id: result.target_id,
                error_code: result.error_code,
                notes: result.notes,
                ..Default::default()
            };
            (response, connection_lost)
        }
        Err(e) => {
            let duration = start.elapsed();
            let error_code = e
                .downcast_ref::<crate::error::CliError>()
                .map(|ce| ce.code().code());
            telemetry::log_command(cmd_name, duration, false, error_code);
            let response = DaemonResponse {
                success: false,
                output: String::new(),
                error: format!("{e:#}"),
                navigated_to: None,
                target_id: None,
                error_code,
                ..Default::default()
            };
            (response, release_lost || is_connection_lost(&e))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After Chrome resets the connection (as it did across a macOS sleep), the
    /// next write fails before anything is read. That failure has to count as a
    /// lost connection too, or the daemon keeps serving a socket that can never
    /// work again.
    #[tokio::test]
    async fn write_to_a_reset_connection_counts_as_lost() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let chrome = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            // Dropping with zero linger resets the connection instead of closing it.
            ws.get_ref().set_zero_linger().unwrap();
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}"), "Chrome")
            .await
            .unwrap();
        chrome.await.unwrap();

        // The reset can land just after a write is queued, so write until one fails.
        let mut error = None;
        for _ in 0..50 {
            match client
                .send_raw_no_wait(None, "Browser.getVersion", serde_json::json!({}))
                .await
            {
                Ok(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
        let error = error.expect("writing to a reset connection must fail");
        assert!(is_connection_lost(&error), "not treated as lost: {error:#}");
    }

    /// Chrome quitting shows up on the read side instead, as a close frame or EOF.
    #[tokio::test]
    async fn read_from_a_closed_connection_counts_as_lost() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let chrome = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.close(None).await.unwrap();
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}"), "Chrome")
            .await
            .unwrap();
        chrome.await.unwrap();

        let error = client
            .read_text()
            .await
            .expect_err("reading a closed connection must fail");
        assert!(is_connection_lost(&error), "not treated as lost: {error:#}");
    }

    /// `caffeinate` exits on a lost connection by this code alone, so a check
    /// against a browser that went away must carry it, and end the daemon.
    #[tokio::test]
    async fn a_check_over_a_lost_connection_reports_it_by_code() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ws_url = format!("ws://{addr}");
        let chrome = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.close(None).await.unwrap();
        });
        let mut client = Some(CdpClient::connect(&ws_url, "Chrome").await.unwrap());
        chrome.await.unwrap();

        let request = DaemonRequest {
            command: "caffeinate".into(),
            args: serde_json::json!({}),
            page: None,
            target: None,
            json_output: false,
            output_format: None,
            block_url: Vec::new(),
            unblock_url: Vec::new(),
            cwd: None,
        };
        let (mut cli, daemon_end) = tokio::io::duplex(64 * 1024);
        write_msg(&mut cli, &serde_json::to_vec(&request).unwrap())
            .await
            .unwrap();
        let outcome = handle_connection(daemon_end, &mut client, &ws_url, "chrome").await;
        let response: DaemonResponse =
            serde_json::from_slice(&read_msg(&mut cli).await.unwrap()).unwrap();

        assert!(matches!(outcome, ConnectionOutcome::Fatal));
        assert!(!response.success);
        assert_eq!(
            response.error_code,
            Some(ErrorCode::WebSocketDisconnected as u32),
            "{}",
            response.error
        );
    }

    /// A page that logs while only `caffeinate` runs must not grow for as long
    /// as the connection is kept up.
    #[tokio::test]
    async fn a_caffeinate_check_releases_logged_objects() {
        use futures_util::{SinkExt, StreamExt};
        use serde_json::{json, Value};
        use tokio_tungstenite::tungstenite::Message;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let chrome = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let mut calls = Vec::new();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let call: Value = serde_json::from_str(&text).unwrap();
                calls.push(call["method"].as_str().unwrap().to_string());
                let logged = json!({
                    "method": "Runtime.consoleAPICalled",
                    "sessionId": "S",
                    "params": {"type": "log", "args": [{"type": "object", "objectId": "1.1"}]}
                });
                for message in [logged, json!({"id": call["id"], "result": {}})] {
                    let _ = ws.send(Message::Text(message.to_string())).await;
                }
            }
            calls
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}"), "Chrome")
            .await
            .unwrap();
        client.persistent_session = Some("S".into());
        let request: DaemonRequest =
            serde_json::from_value(json!({"command": "caffeinate", "args": {}})).unwrap();

        let (response, lost) = handle_request(&mut client, &request).await;

        assert!(response.success && !lost, "{}", response.error);
        assert_eq!(client.console_events.len(), 1);
        drop(client);
        assert_eq!(
            chrome.await.unwrap(),
            ["Browser.getVersion", "Runtime.releaseObjectGroup"]
        );
    }

    /// A connection that goes down right after a command must not undo what
    /// the command reports, or a click would be repeated. `caffeinate` reports
    /// nothing else, and its loop has to stop on it.
    #[test]
    fn a_failed_release_fails_only_caffeinate() {
        let gone = || Err(crate::cdp::ConnectionLost("reset".into()).into());
        let clicked = || Ok(CommandResult::output("Clicked"));

        let (result, lost) = after_release("click", clicked(), gone());
        assert_eq!(result.unwrap().output, "Clicked");
        assert!(lost);
        let (result, lost) = after_release("caffeinate", clicked(), gone());
        assert!(result.is_err_and(|e| is_connection_lost(&e)) && lost);
        let (result, lost) = after_release("caffeinate", clicked(), Ok(()));
        assert!(result.is_ok() && !lost);
    }

    #[test]
    fn lost_connection_is_recognized_by_type_not_text() {
        // An `evaluate` exception carries the page's own message.
        let page_error =
            anyhow::anyhow!("Error: WebSocket closed unexpectedly\n    at <anonymous>:1:7");
        assert!(!is_connection_lost(&page_error));

        // Commands add context on the way up, which moves any label off the start.
        let wrapped =
            anyhow::Error::new(crate::cdp::ConnectionLost("WebSocket error: reset".into()))
                .context("Failed to capture screenshot via CDP")
                .context("while running screenshot");
        assert!(is_connection_lost(&wrapped));
    }

    #[test]
    fn test_lock_wait_stays_shorter_than_every_client_deadline() {
        // Any value DAEMON_WAIT_TIMEOUT_SECS accepts, not just the default:
        // an equal deadline lets the daemon bind exactly as the CLI gives up.
        for secs in [1_u64, 2, 3, 5, 10, 60, 3600] {
            let client = Duration::from_secs(secs);
            let lock = derive_lock_wait_timeout(client);
            assert!(
                lock < client,
                "lock wait {lock:?} must be shorter than client deadline {client:?}"
            );
            assert!(lock <= LOCK_WAIT_CEILING);
        }
        // A zero budget can't be beaten, only matched: one try_lock, no wait.
        assert_eq!(derive_lock_wait_timeout(Duration::ZERO), Duration::ZERO);
    }

    #[test]
    fn test_idle_timeout_treats_zero_as_unset() {
        let default = Duration::from_secs(300);
        assert_eq!(parse_idle_timeout(None), default);
        assert_eq!(parse_idle_timeout(Some("soon")), default);
        // Zero would make the daemon exit whenever it is idle.
        assert_eq!(parse_idle_timeout(Some("0")), default);
        assert_eq!(parse_idle_timeout(Some("3600")), Duration::from_secs(3600));
    }

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn daemon_takes_its_endpoint_from_the_environment() {
        let url = "wss://cdp.example/devtools/browser?token=secret";
        assert_eq!(
            daemon_target(
                &argv(&["chrome-devtools", "__daemon__", "edge"]),
                Some(url.into())
            ),
            Some((url.to_string(), "edge".to_string()))
        );
    }

    #[test]
    fn daemon_still_reads_an_older_spawners_arguments() {
        let url = "ws://127.0.0.1:9222/devtools/browser/abc";
        assert_eq!(
            daemon_target(&argv(&["chrome-devtools", "__daemon__", url, "edge"]), None),
            Some((url.to_string(), "edge".to_string()))
        );
        // The oldest spawners passed no browser.
        assert_eq!(
            daemon_target(&argv(&["chrome-devtools", "__daemon__", url]), None),
            Some((url.to_string(), "chrome".to_string()))
        );
        assert_eq!(
            daemon_target(&argv(&["chrome-devtools", "__daemon__"]), None),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_open_lock_file_at_rejects_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, "").unwrap();
        let link = dir.path().join("daemon.lock");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        // O_NOFOLLOW must refuse a planted symlink even though its target is
        // a perfectly ordinary file owned by us.
        assert!(open_lock_file_at(&link).is_err());
        // And the symlink must not have been replaced or followed-through.
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn test_write_pid_file_checked_refuses_symlink_without_touching_target() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("bashrc");
        std::fs::write(&victim, "precious\n").unwrap();
        let planted = dir.path().join("daemon.pid");
        std::os::unix::fs::symlink(&victim, &planted).unwrap();

        // The squatting attack: writing through the symlink would truncate the
        // victim's file and leave a PID in it.
        assert!(write_pid_file_checked(&planted).is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious\n");
        assert!(planted.symlink_metadata().unwrap().file_type().is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn test_write_pid_file_checked_replaces_longer_stale_contents() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.pid");
        // A stale file from a previous daemon, longer than the new PID: the
        // deferred truncation has to clear it rather than leave a tail.
        std::fs::write(&path, "4294967295 stale trailing bytes\n").unwrap();

        write_pid_file_checked(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            std::process::id().to_string()
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_write_pid_file_checked_creates_private_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("daemon.pid");
        write_pid_file_checked(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "unexpected mode {:o}", mode & 0o777);
    }

    #[cfg(unix)]
    #[test]
    fn test_open_lock_file_at_rejects_fifo() {
        use std::os::unix::ffi::OsStrExt;
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("daemon.lock");
        let c_path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: mkfifo only reads the NUL-terminated path we just built.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        // O_NONBLOCK makes the write-only open of a reader-less FIFO fail
        // with ENXIO instead of blocking forever.
        assert!(open_lock_file_at(&fifo).is_err());
    }

    #[test]
    fn test_open_lock_file_at_accepts_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("daemon.lock");
        assert!(open_lock_file_at(&lock).is_ok(), "creates when absent");
        assert!(open_lock_file_at(&lock).is_ok(), "reopens when present");
    }

    /// The invariant the whole ownership handoff rests on: a daemon whose PID
    /// file has been rebound to another process must not remove the files.
    #[test]
    fn test_cleanup_at_leaves_files_of_foreign_pid() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("daemon.lock");
        let pid = dir.path().join("daemon.pid");
        let endpoint = dir.path().join("daemon.sock");
        let info = dir.path().join("daemon.info");
        std::fs::write(&pid, std::process::id().wrapping_add(1).to_string()).unwrap();
        std::fs::write(&endpoint, "").unwrap();
        std::fs::write(&info, "{}").unwrap();
        cleanup_at(&lock, &pid, &endpoint, &info);
        assert!(pid.exists(), "foreign PID file must survive cleanup");
        assert!(
            endpoint.exists(),
            "foreign endpoint file must survive cleanup"
        );
        assert!(info.exists(), "foreign info file must survive cleanup");
    }

    #[test]
    fn test_cleanup_at_removes_own_files_but_never_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("daemon.lock");
        let pid = dir.path().join("daemon.pid");
        let endpoint = dir.path().join("daemon.sock");
        let info = dir.path().join("daemon.info");
        std::fs::write(&pid, std::process::id().to_string()).unwrap();
        std::fs::write(&endpoint, "").unwrap();
        std::fs::write(&info, "{}").unwrap();
        cleanup_at(&lock, &pid, &endpoint, &info);
        assert!(!pid.exists());
        assert!(!endpoint.exists());
        assert!(!info.exists(), "own info file must be removed");
        assert!(
            lock.exists(),
            "the lock file is intentionally never removed"
        );
    }

    /// flock is per open-file-description, so a second handle in this same
    /// process contends like another process would.
    #[test]
    fn test_cleanup_at_backs_off_when_lock_contended() {
        let dir = tempfile::tempdir().unwrap();
        let lock = dir.path().join("daemon.lock");
        let pid = dir.path().join("daemon.pid");
        let endpoint = dir.path().join("daemon.sock");
        let info = dir.path().join("daemon.info");
        std::fs::write(&pid, std::process::id().to_string()).unwrap();
        std::fs::write(&endpoint, "").unwrap();
        std::fs::write(&info, "{}").unwrap();
        let holder = open_lock_file_at(&lock).unwrap();
        holder.try_lock().unwrap();
        // A replacement holds the lock (mid-startup): even our own files must
        // be left alone, since the replacement may be about to rebind them.
        cleanup_at(&lock, &pid, &endpoint, &info);
        assert!(pid.exists());
        assert!(endpoint.exists());
        assert!(info.exists());
    }

    /// A dropped connection can follow an action that already took effect, so
    /// the advice must send callers to a read-only reconnect first.
    #[test]
    fn a_lost_connection_advises_a_read_only_reconnect() {
        let advice = lost_connection_advice("chrome");
        assert!(advice.contains("list-pages"), "{advice}");
        assert!(
            advice.contains("verify whether the original action took effect"),
            "{advice}"
        );
        assert!(
            advice.contains("--ws-endpoint") && advice.contains("same browser/profile"),
            "the reconnect must reach the same browser: {advice}"
        );
        assert!(!advice.contains("Run the command again"), "{advice}");
    }
}
