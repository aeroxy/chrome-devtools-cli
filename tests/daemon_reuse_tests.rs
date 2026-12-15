//! A command reuses a running daemon whose endpoint names the same local
//! browser, instead of spawning a second one whose connection the browser asks
//! a human to approve.
//!
//! No browser is involved. Each case runs the built binary with `TMPDIR` set to
//! a fresh directory, so its whole daemon registry lives there and it can
//! neither see nor start the user's real daemons. A stand-in daemon listens on
//! the socket a real one would use and answers every request with a marker, and
//! a stand-in chrome://inspect server answers `--port`'s probe.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrome_devtools_cli::protocol::instance_key;

const MARKER: &str = "served-by-existing-daemon";

/// A temp directory short enough for a Unix socket path under it (macOS allows
/// about 104 bytes, and its default `TMPDIR` alone takes half of that).
fn registry() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("cdr")
        .tempdir_in("/tmp")
        .unwrap()
}

fn daemon_file(dir: &Path, ws_url: &str, ext: &str) -> PathBuf {
    // SAFETY: geteuid() has no preconditions and cannot fail.
    let euid = unsafe { libc::geteuid() };
    dir.join(format!(
        "chrome-devtools-daemon-{euid}-{}.{ext}",
        instance_key(ws_url)
    ))
}

/// Commands the stand-in daemon received, in order.
type Received = Arc<Mutex<Vec<String>>>;

/// Files and a listening socket as a running daemon for `ws_url` leaves them,
/// with `pid` in its PID file.
fn stand_in_daemon(dir: &Path, ws_url: &str, pid: u32) -> Received {
    let listener = UnixListener::bind(daemon_file(dir, ws_url, "sock")).unwrap();
    std::fs::write(daemon_file(dir, ws_url, "pid"), pid.to_string()).unwrap();
    let info = serde_json::json!({
        "browser": "chrome",
        "ws_url": ws_url,
        "pid": pid,
        "started_unix": 1_000,
    });
    std::fs::write(daemon_file(dir, ws_url, "info"), info.to_string()).unwrap();

    let received = Received::default();
    let log = received.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // A liveness probe connects and hangs up without a request.
            let mut len = [0u8; 4];
            if stream.read_exact(&mut len).is_err() {
                continue;
            }
            let mut body = vec![0u8; u32::from_be_bytes(len) as usize];
            if stream.read_exact(&mut body).is_err() {
                continue;
            }
            let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
            log.lock()
                .unwrap()
                .push(request["command"].as_str().unwrap_or_default().to_string());
            let reply = serde_json::json!({
                "success": true,
                "output": MARKER,
                "error": "",
                "version": env!("CARGO_PKG_VERSION"),
            })
            .to_string();
            let _ = stream.write_all(&(reply.len() as u32).to_be_bytes());
            let _ = stream.write_all(reply.as_bytes());
        }
    });
    received
}

/// A chrome://inspect server: 404 for `/json/version`, which is how `--port`
/// tells it from a `--remote-debugging-port` one.
fn stand_in_inspect_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut request = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while request.read_line(&mut line).unwrap_or(0) > 2 {
                line.clear();
            }
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        }
    });
    port
}

/// A port with nothing listening on it.
fn closed_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// A profile directory whose `DevToolsActivePort` names `port` and `path`.
fn profile(dir: &Path, port: u16, path: &str) -> String {
    let profile = dir.join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(
        profile.join("DevToolsActivePort"),
        format!("{port}\n{path}\n"),
    )
    .unwrap();
    profile.to_str().unwrap().to_string()
}

fn cli(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_chrome-devtools"));
    cmd.args(args)
        .env("TMPDIR", dir)
        // Telemetry writes under the home directory.
        .env("HOME", dir)
        .env("CHROME_CONNECT_TIMEOUT_SECS", "3")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for var in [
        "CHROME_WS_ENDPOINT",
        "CHROME_PORT",
        "CHROME_USER_DATA_DIR",
        "CHROME_BROWSER",
        "CHROME_CHANNEL",
        "DAEMON_IDLE_TIMEOUT_SECS",
        "DAEMON_WAIT_TIMEOUT_SECS",
    ] {
        cmd.env_remove(var);
    }
    cmd.envs(env.iter().copied());
    cmd
}

/// Run to completion, failing the test rather than hanging it.
fn run(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut child = cli(dir, args, env).spawn().unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("chrome-devtools {args:?} did not finish within 60s");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

fn pid_files(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".pid"))
        .count()
}

fn served(output: &Output) -> bool {
    output.status.success() && String::from_utf8_lossy(&output.stdout).contains(MARKER)
}

fn describe(output: &Output) -> String {
    format!(
        "status {:?}\nstdout: {}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn port_flag_uses_the_auto_connect_daemon() {
    let dir = registry();
    let port = stand_in_inspect_server();
    let daemon = format!("ws://127.0.0.1:{port}/devtools/browser/test-uuid");
    let received = stand_in_daemon(dir.path(), &daemon, std::process::id());

    let out = run(
        dir.path(),
        &["--port", &port.to_string(), "list-pages"],
        &[],
    );
    assert!(served(&out), "{}", describe(&out));
    assert_eq!(received.lock().unwrap().len(), 1);
    assert_eq!(pid_files(dir.path()), 1, "a second daemon was started");
}

/// An exported variable never shows in the command an agent typed.
#[test]
fn chrome_port_variable_uses_the_auto_connect_daemon() {
    let dir = registry();
    let port = stand_in_inspect_server();
    let daemon = format!("ws://127.0.0.1:{port}/devtools/browser/test-uuid");
    let received = stand_in_daemon(dir.path(), &daemon, std::process::id());

    let out = run(
        dir.path(),
        &["list-pages"],
        &[("CHROME_PORT", &port.to_string())],
    );
    assert!(served(&out), "{}", describe(&out));
    assert_eq!(received.lock().unwrap().len(), 1);
    assert_eq!(pid_files(dir.path()), 1, "a second daemon was started");
}

/// `localhost` can reach `::1`, where another browser may listen on the same
/// port number, so it never borrows the daemon of a `127.0.0.1` endpoint.
#[test]
fn localhost_endpoint_is_not_sent_to_a_loopback_daemon() {
    let dir = registry();
    let port = closed_port();
    let daemon = format!("ws://127.0.0.1:{port}/devtools/browser/test-uuid");
    let received = stand_in_daemon(dir.path(), &daemon, std::process::id());

    let endpoint = format!("ws://localhost:{port}/devtools/browser");
    let out = run(dir.path(), &["--ws-endpoint", &endpoint, "list-pages"], &[]);
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(received.lock().unwrap().is_empty(), "{}", describe(&out));
}

/// The other side of the split: a terminal that could not read the profile
/// started the daemon by port, and an agent that can read it auto-connects.
#[test]
fn auto_connect_uses_a_daemon_started_by_port() {
    let dir = registry();
    let port = closed_port();
    let daemon = format!("ws://127.0.0.1:{port}/devtools/browser");
    let received = stand_in_daemon(dir.path(), &daemon, std::process::id());

    let profile = profile(dir.path(), port, "/devtools/browser/test-uuid");
    let out = run(
        dir.path(),
        &["--user-data-dir", &profile, "list-pages"],
        &[],
    );
    assert!(served(&out), "{}", describe(&out));
    assert_eq!(received.lock().unwrap().len(), 1);
}

/// A different browser still gets a daemon of its own, and when that one
/// cannot connect, the error names the daemon already running and the setting
/// that pointed elsewhere.
#[test]
fn another_browser_is_not_sent_to_the_running_daemon() {
    let dir = registry();
    let port = closed_port();
    let daemon = format!("ws://127.0.0.1:{port}/devtools/browser/test-uuid");
    let received = stand_in_daemon(dir.path(), &daemon, std::process::id());

    let other = closed_port();
    let profile = profile(dir.path(), other, "/devtools/browser/other-uuid");
    let out = run(
        dir.path(),
        &["list-pages"],
        &[("CHROME_USER_DATA_DIR", &profile)],
    );
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(received.lock().unwrap().is_empty(), "{}", describe(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&format!("chrome at 127.0.0.1:{port}")),
        "{stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "CHROME_USER_DATA_DIR={profile} in the environment"
        )),
        "{stderr}"
    );
}

/// Two sessions on one port are a restarted browser, whose old daemon holds a
/// dead connection.
#[test]
fn a_restarted_browser_is_not_sent_to_the_old_daemon() {
    let dir = registry();
    let port = closed_port();
    let daemon = format!("ws://127.0.0.1:{port}/devtools/browser/uuid-one");
    let received = stand_in_daemon(dir.path(), &daemon, std::process::id());

    let profile = profile(dir.path(), port, "/devtools/browser/uuid-two");
    let out = run(
        dir.path(),
        &["--user-data-dir", &profile, "list-pages"],
        &[],
    );
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(received.lock().unwrap().is_empty(), "{}", describe(&out));
}

#[test]
fn caffeinate_by_port_keeps_the_auto_connect_daemon_alive() {
    let dir = registry();
    let port = stand_in_inspect_server();
    let daemon = format!("ws://127.0.0.1:{port}/devtools/browser/test-uuid");
    let received = stand_in_daemon(dir.path(), &daemon, std::process::id());

    let mut child: Child = cli(
        dir.path(),
        &["--port", &port.to_string(), "caffeinate"],
        &[],
    )
    .spawn()
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while received.lock().unwrap().is_empty() && Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("caffeinate exited early with {status:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(*received.lock().unwrap(), ["caffeinate"]);
    assert_eq!(pid_files(dir.path()), 1, "a second daemon was started");
}

/// `--port 9222 kill-daemon` stops the daemon `--port 9222` commands use.
#[test]
fn scoped_kill_daemon_stops_the_daemon_its_flags_would_use() {
    let dir = registry();
    let port = stand_in_inspect_server();
    let daemon = format!("ws://127.0.0.1:{port}/devtools/browser/test-uuid");
    // A process that can safely take the SIGTERM meant for the daemon.
    let mut sleeper = Command::new("sleep").arg("60").spawn().unwrap();
    stand_in_daemon(dir.path(), &daemon, sleeper.id());

    let out = run(
        dir.path(),
        &["--port", &port.to_string(), "kill-daemon", "--force"],
        &[],
    );
    let stopped = sleeper.try_wait().unwrap().is_some() || {
        std::thread::sleep(Duration::from_millis(500));
        sleeper.try_wait().unwrap().is_some()
    };
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    assert!(out.status.success(), "{}", describe(&out));
    assert!(stopped, "{}", describe(&out));
    assert_eq!(pid_files(dir.path()), 0, "{}", describe(&out));
}
