use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use anyhow::Context;

use crate::format::OutputFormat;

/// Request from CLI client to daemon.
#[derive(Serialize, Deserialize, Debug)]
pub struct DaemonRequest {
    pub command: String,
    pub args: Value,
    pub page: Option<usize>,
    pub target: Option<String>,
    #[serde(default)]
    pub json_output: bool,
    #[serde(default)]
    pub output_format: Option<OutputFormat>,
    /// URL patterns to add to the daemon's network blocklist (from global CLI flags).
    #[serde(default)]
    pub block_url: Vec<String>,
    /// URL patterns to remove from the daemon's network blocklist (from global CLI flags).
    #[serde(default)]
    pub unblock_url: Vec<String>,
    /// The CLI's working directory. The daemon keeps its own, so it needs this
    /// to resolve a path it only recognizes as one on the page: `fill`'s value
    /// on a file input. It is a top-level field because a daemon from an older
    /// binary ignores unknown fields here but rejects unknown args, which would
    /// break every `fill` until that daemon exited.
    #[serde(default)]
    pub cwd: Option<String>,
}

impl DaemonRequest {
    /// Resolve the output format, preferring the new `output_format` field
    /// and falling back to the legacy `json_output` bool.
    pub fn format(&self) -> OutputFormat {
        self.output_format.unwrap_or(if self.json_output {
            OutputFormat::Json
        } else {
            OutputFormat::Text
        })
    }
}

/// Response from daemon to CLI client.
#[derive(Serialize, Deserialize, Debug, Default)]
pub struct DaemonResponse {
    pub success: bool,
    pub output: String,
    pub error: String,
    pub navigated_to: Option<String>,
    /// `navigated_to` was reached without loading a new document. Defaulted,
    /// as a daemon older than this field doesn't say.
    #[serde(default)]
    pub same_document: bool,
    /// Friendly name of the page the command ran on; the CLI prints it as `[target:name]`.
    pub target_id: Option<String>,
    pub error_code: Option<u32>,
    /// Lines for stderr beside the output: warnings, errors the page raised
    /// while the command ran. Defaulted both ways, so CLIs and daemons of
    /// different versions still understand each other.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The daemon's version, so a CLI upgraded while an older daemon keeps
    /// serving can say why a fix or command it expects is missing. `None` from
    /// daemons older than this field.
    #[serde(default)]
    pub version: Option<String>,
}

/// Whether the other end of a daemon socket runs as this user.
///
/// The socket lives in the temp directory, which on Linux is the shared
/// `/tmp`. Its permissions follow the umask, and its name is predictable for
/// `--port`, so another local user could connect to a daemon (and drive the
/// browser) or create the socket first (and receive this CLI's requests:
/// expressions, fill values, headers). Both ends check. Windows uses a
/// loopback TCP port, which has no peer identity to check.
#[cfg(unix)]
pub fn peer_is_this_user(stream: &tokio::net::UnixStream) -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    let me = unsafe { libc::geteuid() };
    stream.peer_cred().is_ok_and(|cred| cred.uid() == me)
}

#[cfg(windows)]
pub fn peer_is_this_user(_stream: &tokio::net::TcpStream) -> bool {
    true
}

/// Per-user filename suffix. `temp_dir()` is per-user on macOS ($TMPDIR) and
/// Windows (%TEMP%), but shared /tmp on Linux — a fixed name there lets users
/// collide on (or squat) each other's daemon files.
///
/// Effective uid, not real: the kernel stamps a new file with the creating
/// process's *effective* uid, and that is what the daemon's ownership checks
/// compare against. Keying the name to the real uid instead would make the two
/// disagree wherever they differ (a setuid binary, a credential-transitioning
/// launcher): the daemon would create its files at a path derived from one
/// identity and then refuse them as belonging to another user.
#[cfg(unix)]
fn user_suffix() -> std::borrow::Cow<'static, str> {
    // SAFETY: geteuid() is a pure kernel query with no preconditions; it is
    // thread-safe and cannot fail.
    std::borrow::Cow::Owned(format!("-{}", unsafe { libc::geteuid() }))
}

#[cfg(windows)]
fn user_suffix() -> std::borrow::Cow<'static, str> {
    std::borrow::Cow::Borrowed("")
}

/// Identity of a single daemon instance: a short hash of the resolved
/// WebSocket endpoint.
///
/// A daemon owns exactly one live CDP connection, so its identity *is* that
/// connection. Keying the socket/PID/info filenames by endpoint gives Chrome,
/// Edge, every release channel and every headless instance a daemon of its
/// own, which is what stops a command aimed at one browser from being served
/// by a daemon attached to another — the failure mode when a single per-user
/// daemon bound to whichever browser happened to be resolved first, and every
/// later `--browser`/`--user-data-dir` flag was silently ignored.
///
/// The endpoint's browser GUID changes on every browser launch, so a restarted
/// browser deliberately gets a fresh daemon instead of inheriting a dead
/// connection. The orphan holds no lock and exits on its own idle timeout.
pub fn instance_key(ws_url: &str) -> String {
    // FNV-1a, 64-bit. Not cryptographic, and does not need to be: the input is
    // a loopback URL this process just derived, not attacker-chosen, and a
    // collision would only mean two browser sessions sharing one daemon —
    // exactly the behavior that predates keying.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in ws_url.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Whether two resolved endpoints reach the same browser, so a command can use
/// a daemon already attached to it instead of opening a second connection.
///
/// [`instance_key`] hashes the exact string, but auto-connect and `--port` (or
/// the unreadable-profile fallback) name one Chrome by two URLs: with and
/// without the session UUID from `DevToolsActivePort`. Keyed apart,
/// `--port 9222` next to a caffeinated auto-connect daemon spawned a second
/// daemon, and Chrome asked a human who was away to approve its connection.
///
/// Only local endpoints are compared by parts: same loopback port, and the same
/// session when both name one. Two sessions on one port are a restarted
/// browser, which must still get a fresh daemon. Anything else, `wss://`, other
/// hosts, page endpoints, a query (Kitesurf's `?s=2` is a separate browser) or
/// userinfo, matches only itself, so reuse of a remote daemon is unchanged.
/// So does `localhost`: it can reach `::1` first, and a second browser can
/// listen there on the same port number as the one on `127.0.0.1`.
pub fn same_browser(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (local_browser_endpoint(a), local_browser_endpoint(b)) {
        (Some((port_a, session_a)), Some((port_b, session_b))) => {
            port_a == port_b
                && (session_a.is_none() || session_b.is_none() || session_a == session_b)
        }
        _ => false,
    }
}

/// The port of a browser on this machine, or `None` for any other endpoint.
pub(crate) fn local_browser_port(url: &str) -> Option<u16> {
    local_browser_endpoint(url).map(|(port, _)| port)
}

/// Port and session UUID of `ws://127.0.0.1:<port>/devtools/browser[/<uuid>]`,
/// or `None` for any endpoint that is not exactly that shape.
fn local_browser_endpoint(url: &str) -> Option<(u16, Option<&str>)> {
    let (authority, path) = url.strip_prefix("ws://")?.split_once('/')?;
    if url.contains(['?', '#', '@']) {
        return None;
    }
    let (host, port) = authority.rsplit_once(':')?;
    // The only host auto-connect and `--port` build.
    if host != "127.0.0.1" {
        return None;
    }
    // `parse` alone would take "+9222" as the same port as "9222".
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port.parse().ok().filter(|&p| p != 0)?;
    let session = match path.strip_prefix("devtools/browser")? {
        "" | "/" => None,
        rest => {
            let session = rest.strip_prefix('/')?;
            if session.contains('/') {
                return None;
            }
            Some(session)
        }
    };
    Some((port, session))
}

/// Leading part shared by every daemon file belonging to this user.
///
/// The naming scheme is the daemon registry: [`enumerate_instance_keys`]
/// discovers instances by scanning the temp directory for this prefix and
/// stripping it back off, so `list-daemons` and `kill-daemon --all` enumerate
/// what is on disk rather than a separate index that could drift out of sync
/// with it. Two consequences worth knowing before changing this string: every
/// file an older binary left behind becomes undiscoverable (which is what
/// [`legacy_unkeyed_pid_path`] exists to sweep), and any other file in the temp
/// directory that happens to start with it would be read as a daemon of ours.
/// See [`user_suffix`] for why the uid is part of it.
fn daemon_file_prefix() -> String {
    format!("chrome-devtools-daemon{}", user_suffix())
}

/// Unix domain socket a daemon listens on. The key keeps concurrent daemons
/// from binding the same path, which is what lets one browser's daemon exist
/// alongside another's.
#[cfg(unix)]
pub fn socket_path(key: &str) -> PathBuf {
    std::env::temp_dir().join(format!("{}-{key}.sock", daemon_file_prefix()))
}

/// File recording the loopback TCP address a daemon listens on (Windows has no
/// Unix sockets, so the address is published rather than the endpoint itself).
/// Keyed for the same reason as [`socket_path`].
#[cfg(windows)]
pub fn addr_path(key: &str) -> PathBuf {
    std::env::temp_dir().join(format!("{}-{key}.addr", daemon_file_prefix()))
}

/// PID file for one daemon. Keyed so a sweep can tell the instances apart and
/// signal only the one it means to — an unkeyed name would make every daemon
/// look like the same process to `kill-daemon`.
pub fn pid_path(key: &str) -> PathBuf {
    std::env::temp_dir().join(format!("{}-{key}.pid", daemon_file_prefix()))
}

/// Metadata sidecar for one daemon (see [`DaemonInfo`]), keyed alongside its
/// PID and socket so the three always describe the same instance.
pub fn info_path(key: &str) -> PathBuf {
    std::env::temp_dir().join(format!("{}-{key}.info", daemon_file_prefix()))
}

/// Path to the lock file serializing daemon startup and cleanup.
///
/// Deliberately *not* keyed per instance. It only serializes the brief
/// write-pid-then-bind critical section, so one lock for all instances costs
/// nothing measurable — while a per-instance lock would accumulate a file per
/// browser session forever, since the lock file is never removed once created:
/// deleting it while another process may be about to lock it would reintroduce
/// the race it prevents.
pub fn lock_path() -> PathBuf {
    std::env::temp_dir().join(format!("{}.lock", daemon_file_prefix()))
}

/// Every daemon instance key with a PID file belonging to this user.
///
/// Used by `list-daemons` and `kill-daemon --all`. Unreadable temp dirs and
/// non-UTF-8 names are skipped rather than reported: a name we cannot parse is
/// not a daemon of ours.
pub fn enumerate_instance_keys() -> Vec<String> {
    let prefix = format!("{}-", daemon_file_prefix());
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return Vec::new();
    };
    let mut keys: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let name = name.to_str()?;
            let key = name.strip_prefix(&prefix)?.strip_suffix(".pid")?;
            (!key.is_empty()).then(|| key.to_string())
        })
        .collect();
    keys.sort();
    keys
}

/// Metadata a daemon publishes about itself, so `list-daemons` can name the
/// browser it is attached to without inspecting process arguments.
///
/// Best-effort and purely descriptive: the daemon works if this file is
/// missing, and readers must tolerate its absence.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct DaemonInfo {
    /// Browser the daemon was spawned for, as passed to `--browser`.
    pub browser: String,
    /// The resolved endpoint this daemon is attached to.
    pub ws_url: String,
    pub pid: u32,
    /// Unix seconds at daemon start, for the uptime column.
    pub started_unix: u64,
    /// The daemon's version; `None` in files from daemons older than this field.
    #[serde(default)]
    pub version: Option<String>,
}

/// Pre-uid-suffix PID file name, so `kill-daemon` can still stop a daemon
/// left running by an older binary after an upgrade.
#[cfg(unix)]
pub fn legacy_pid_path() -> PathBuf {
    std::env::temp_dir().join("chrome-devtools-daemon.pid")
}

/// Pre-instance-key PID file name: `chrome-devtools-daemon-<uid>.pid`, written
/// by versions that ran one daemon per user. Swept by `kill-daemon --all` so an
/// upgrade doesn't leave an unreachable daemon holding a CDP connection.
pub fn legacy_unkeyed_pid_path() -> PathBuf {
    std::env::temp_dir().join(format!("{}.pid", daemon_file_prefix()))
}

/// Pre-instance-key socket name (see [`legacy_unkeyed_pid_path`]).
#[cfg(unix)]
pub fn legacy_unkeyed_socket_path() -> PathBuf {
    std::env::temp_dir().join(format!("{}.sock", daemon_file_prefix()))
}

/// Pre-uid-suffix socket name (see [`legacy_pid_path`]).
#[cfg(unix)]
pub fn legacy_socket_path() -> PathBuf {
    std::env::temp_dir().join("chrome-devtools-daemon.sock")
}

/// Write a length-prefixed message to a stream.
pub async fn write_msg<W: AsyncWriteExt + Unpin>(w: &mut W, data: &[u8]) -> anyhow::Result<()> {
    let len = (data.len() as u32).to_be_bytes();
    w.write_all(&len).await?;
    w.write_all(data).await?;
    w.flush().await?;
    Ok(())
}

/// Read a length-prefixed message from a stream.
pub async fn read_msg<R: AsyncReadExt + Unpin>(r: &mut R) -> anyhow::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf).await?;
    let len =
        usize::try_from(u32::from_be_bytes(len_buf)).context("Message length overflows usize")?;
    if len > 64 * 1024 * 1024 {
        anyhow::bail!("Message too large: {len} bytes");
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(buf)
}

#[cfg(test)]
mod tests {

    /// The check must pass for this user's own socket, or no command would
    /// ever reach a daemon.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_socket_from_this_user_passes_the_peer_check() {
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        assert!(peer_is_this_user(&a));
        assert!(peer_is_this_user(&b));
    }

    use super::*;

    /// A daemon keeps serving CLIs from newer and older binaries, so a field
    /// only one side knows must not fail the request: an unknown field is
    /// ignored, and a request without `cwd` (an older CLI's) still parses.
    #[test]
    fn daemon_request_tolerates_fields_from_other_versions() {
        let req: DaemonRequest = serde_json::from_value(serde_json::json!({
            "command": "fill",
            "args": {"selector": "#one", "value": "a.txt"},
            "page": null,
            "target": null,
            "from_a_newer_cli": true,
        }))
        .unwrap();
        assert_eq!(req.command, "fill");
        assert_eq!(req.cwd, None);
    }

    #[test]
    fn instance_key_is_stable_and_endpoint_specific() {
        let chrome = "ws://127.0.0.1:9222/devtools/browser/aaaa";
        let edge = "ws://127.0.0.1:56912/devtools/browser/bbbb";
        assert_eq!(instance_key(chrome), instance_key(chrome), "deterministic");
        assert_ne!(
            instance_key(chrome),
            instance_key(edge),
            "different browsers must not share a daemon"
        );
        assert_eq!(instance_key(chrome).len(), 16);
        assert!(instance_key(chrome).chars().all(|c| c.is_ascii_hexdigit()));
    }

    /// The GUID is what makes a restarted browser a new daemon rather than one
    /// inheriting a dead CDP connection.
    #[test]
    fn instance_key_distinguishes_browser_sessions_on_one_port() {
        let before = "ws://127.0.0.1:9222/devtools/browser/session-one";
        let after = "ws://127.0.0.1:9222/devtools/browser/session-two";
        assert_ne!(instance_key(before), instance_key(after));
    }

    const ACTIVE_PORT_URL: &str =
        "ws://127.0.0.1:9222/devtools/browser/5a2c0d1e-7f3b-4c2d-9e8f-0123456789ab";

    /// Today's case: auto-connect read `DevToolsActivePort`, `--port 9222`
    /// reached the chrome://inspect server without its UUID.
    #[test]
    fn the_inspect_port_and_the_active_port_file_name_one_browser() {
        let bare = "ws://127.0.0.1:9222/devtools/browser";
        assert!(same_browser(bare, ACTIVE_PORT_URL));
        assert!(same_browser(ACTIVE_PORT_URL, bare));
        assert!(same_browser(
            "ws://127.0.0.1:9222/devtools/browser/",
            ACTIVE_PORT_URL
        ));
    }

    /// Pins the same rule as `instance_key_distinguishes_browser_sessions_on_one_port`.
    #[test]
    fn restarted_sessions_on_one_port_stay_apart() {
        assert!(!same_browser(
            "ws://127.0.0.1:9222/devtools/browser/uuid-one",
            "ws://127.0.0.1:9222/devtools/browser/uuid-two"
        ));
    }

    #[test]
    fn different_ports_are_different_browsers() {
        assert!(!same_browser(
            "ws://127.0.0.1:9222/devtools/browser",
            "ws://127.0.0.1:50123/devtools/browser/headless-uuid"
        ));
        assert!(!same_browser(
            "ws://127.0.0.1:9222/devtools/browser",
            "ws://127.0.0.1:+9222/devtools/browser"
        ));
    }

    #[test]
    fn remote_query_page_and_userinfo_endpoints_only_match_themselves() {
        let pairs = [
            (
                "wss://kitesurf.dev/devtools/browser",
                "wss://kitesurf.dev/devtools/browser?s=2",
            ),
            (
                "ws://127.0.0.1:9222/devtools/browser",
                "ws://127.0.0.1:9222/devtools/browser?s=2",
            ),
            (
                "ws://127.0.0.1:9222/devtools/browser",
                "ws://127.0.0.1:9222/devtools/page/ABCDEF",
            ),
            (
                "ws://127.0.0.1:9222/devtools/browser",
                "ws://user:key@127.0.0.1:9222/devtools/browser",
            ),
            (
                "ws://127.0.0.1:9222/devtools/browser",
                "ws://192.168.1.5:9222/devtools/browser",
            ),
            (
                "ws://localhost:9222/devtools/browser",
                "ws://127.0.0.1:9222/devtools/browser/uuid",
            ),
            (
                "ws://localhost:9222/devtools/browser",
                "ws://localhost:9222/devtools/browser/uuid",
            ),
            (
                "ws://127.0.0.1:9222/devtools/browser",
                "wss://127.0.0.1:9222/devtools/browser",
            ),
            (
                "ws://127.0.0.1:9222/devtools/browser",
                "ws://127.0.0.1:9222/devtools/browser/uuid/extra",
            ),
        ];
        for (a, b) in pairs {
            assert!(!same_browser(a, b), "{a} vs {b}");
            assert!(!same_browser(b, a), "{b} vs {a}");
        }
    }

    /// Identity first, so a remote daemon is reused exactly as before.
    #[test]
    fn identical_endpoints_always_match() {
        for url in [
            ACTIVE_PORT_URL,
            "wss://kitesurf.dev/devtools/browser?s=2",
            "ws://user:key@example.test:9222/devtools/browser",
        ] {
            assert!(same_browser(url, url), "{url}");
        }
    }

    #[test]
    fn keyed_paths_are_distinct_and_lock_is_shared() {
        let a = instance_key("ws://127.0.0.1:9222/devtools/browser/a");
        let b = instance_key("ws://127.0.0.1:9223/devtools/browser/b");
        assert_ne!(pid_path(&a), pid_path(&b));
        assert_ne!(info_path(&a), info_path(&b));
        // One lock for all instances: it only serializes the brief
        // write-pid-then-bind window, and a per-instance lock would accumulate
        // a never-removed file per browser session.
        assert_eq!(lock_path(), lock_path());
        assert!(!lock_path().to_string_lossy().contains(&a));
    }

    /// The pre-key name must not be mistaken for an instance: it has no key
    /// segment, and sweeping it as one would derive a bogus socket path.
    #[test]
    fn legacy_unkeyed_pid_file_is_not_parsed_as_an_instance() {
        let legacy = legacy_unkeyed_pid_path();
        let name = legacy.file_name().unwrap().to_string_lossy().to_string();
        let prefix = format!("{}-", daemon_file_prefix());
        assert!(
            name.strip_prefix(&prefix).is_none(),
            "legacy name {name} must not match the keyed prefix {prefix}"
        );
    }

    #[test]
    fn daemon_info_round_trips() {
        let info = DaemonInfo {
            browser: "edge".to_string(),
            ws_url: "ws://127.0.0.1:56912/devtools/browser/x".to_string(),
            pid: 4242,
            started_unix: 1_700_000_000,
            version: None,
        };
        let back: DaemonInfo = serde_json::from_slice(&serde_json::to_vec(&info).unwrap()).unwrap();
        assert_eq!(back.browser, "edge");
        assert_eq!(back.pid, 4242);
        assert_eq!(back.ws_url, info.ws_url);
    }

    /// A daemon started before an upgrade keeps serving until it idles out, and
    /// its responses carry no `target_id`; they must still parse.
    #[test]
    fn daemon_response_without_target_id_still_parses() {
        let resp: DaemonResponse = serde_json::from_str(
            r#"{"success":true,"output":"ok","error":"","navigated_to":null,"error_code":null}"#,
        )
        .unwrap();
        assert!(resp.success);
        assert_eq!(resp.target_id, None);
    }
}
