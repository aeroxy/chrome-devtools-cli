//! Connecting again without asking a person again.
//!
//! When someone approves a connection in Chrome's remote-debugging prompt,
//! Chrome 162+ answers the handshake with a token, and a later handshake that
//! carries it is let in without the prompt. Chrome forgets the token 30
//! minutes after the last connection closes, when it quits, and when remote
//! debugging is turned off. Older versions send none, and nothing here runs.
//!
//! The token is worth as much as the approval, so it only ever goes back to
//! the loopback port that issued it, never into output or errors, and its file
//! is private to the user. A token Chrome no longer knows does no harm: the
//! prompt appears as if none was sent, and its approval replaces the file.

use std::io::Write;
use std::path::{Path, PathBuf};

use http::HeaderValue;

pub(crate) const HEADER: &str = "x-devtools-auth-token";

/// Longest token worth keeping. Chrome's is a UUID.
const MAX_LEN: usize = 256;

/// Where the approval for this endpoint's browser is kept, or `None` for an
/// endpoint that isn't a browser on this machine.
///
/// Named by port: Chrome keeps its tokens for exactly as long as it keeps
/// listening there, so there is no older one to tell apart.
pub(crate) fn path_for(ws_url: &str) -> Option<PathBuf> {
    let port = crate::protocol::local_browser_port(ws_url)?;
    let home = dirs::home_dir()?;
    Some(
        home.join(".chrome-devtools-cli")
            .join("approvals")
            .join(port.to_string()),
    )
}

pub(crate) fn load(path: &Path) -> Option<HeaderValue> {
    let token = std::fs::read(path).ok()?;
    if token.is_empty() || token.len() > MAX_LEN {
        return None;
    }
    let mut token = HeaderValue::from_bytes(&token).ok()?;
    // Keeps it out of `Debug` output of the request.
    token.set_sensitive(true);
    Some(token)
}

/// Written beside the target and renamed over it, so a reader never sees half
/// a token and whatever was at the path is replaced, not written through.
pub(crate) fn save(path: &Path, token: &HeaderValue) -> std::io::Result<()> {
    let Some(dir) = path.parent() else {
        return Ok(());
    };
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)?;

    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&temp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&temp)
        .and_then(|mut file| file.write_all(token.as_bytes()))
        .and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_browser_on_this_machine_has_a_saved_approval() {
        let by_port = path_for("ws://127.0.0.1:9222/devtools/browser").unwrap();
        assert!(by_port.ends_with(".chrome-devtools-cli/approvals/9222"));
        // Auto-connect names the same browser with its session UUID.
        assert_eq!(
            path_for("ws://127.0.0.1:9222/devtools/browser/abc"),
            Some(by_port)
        );
        for other in [
            "wss://cdp.example/devtools/browser",
            "ws://192.168.0.5:9222/devtools/browser",
            "ws://127.0.0.1:9222/devtools/browser?token=x",
            "ws://127.0.0.1:9222/devtools/page/ABC",
        ] {
            assert_eq!(path_for(other), None, "{other}");
        }
    }

    #[test]
    fn a_saved_token_reads_back_and_is_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("approvals").join("9222");
        assert_eq!(load(&path), None);
        for token in ["first", "second"] {
            save(&path, &HeaderValue::from_static(token)).unwrap();
            let read = load(&path).unwrap();
            assert_eq!(read, token);
            assert!(!format!("{read:?}").contains(token));
        }
        let files: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(files, ["9222"], "no temp file left behind");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().unwrap()), 0o700);
        }
    }

    #[test]
    fn a_file_that_holds_no_token_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("9222");
        for contents in ["".to_string(), "two\nlines".to_string(), "x".repeat(300)] {
            std::fs::write(&path, contents).unwrap();
            assert_eq!(load(&path), None);
        }
    }
}
