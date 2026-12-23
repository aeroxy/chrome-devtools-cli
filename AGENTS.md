# Chrome DevTools CLI — Agent Guide

## Overview

High-performance Rust CLI that connects to a running Chrome browser via the
DevTools Protocol. Talks directly to Chrome's CDP WebSocket — no MCP overhead,
no headless browser stack. One command in, one result out.

## Repository Structure

```text
src/
├── main.rs           # Entry point + daemon dispatch
├── lib.rs            # CLI (clap) + command routing
├── cdp.rs            # Raw CDP over WebSocket (JSON-RPC) + persistent session
├── browser.rs        # Auto-connect (DevToolsActivePort, --port fallback)
├── approval.rs       # Saved approvals: connecting again without a new prompt
├── daemon.rs         # Background daemon (persistent connection)
├── client.rs         # Talks to daemon via Unix socket
├── protocol.rs       # IPC message types (DaemonRequest / DaemonResponse)
├── remote_object.rs  # Console values and exceptions as DevTools prints them
├── friendly.rs       # Target ID → word-pair names
├── format.rs         # OutputFormat (text/json/toon) + format_structured
├── result.rs         # CommandResult type
├── error.rs          # CLI error types and codes
├── constants.rs      # Shared constants
├── telemetry.rs      # Logging and telemetry
└── commands/
    ├── executor.rs   # Command dispatch + persistent-session reuse
    ├── navigate.rs
    ├── pages.rs      # list/new/close/select/wait-for
    ├── screenshot.rs
    ├── snapshot.rs
    ├── read_page.rs  # read-page (Readability + HTML→Markdown)
    ├── memory.rs     # take-heapsnapshot (CDP streaming) + inspect-heapsnapshot-node / compare-heapsnapshots (offline)
    ├── evaluate.rs
    ├── input.rs      # click/fill/type/press/hover
    ├── emulation.rs  # emulate (viewport/geolocation/blocklist)
    ├── console.rs    # console drain / live collection
    ├── cookies.rs    # cookies / set-cookie / delete-cookie (Network.* cookie calls over the page's session)
    ├── network.rs    # network drain / live collection
    ├── network_mock.rs # mock-network / remove-network-mock (Fetch domain)
    ├── css.rs        # css-styles (matched rules, cascade, var(), computed)
    ├── webauthn.rs   # configure-webauthn (virtual authenticator)
    ├── sw_logs.rs    # sw-logs / sw-network (extension service workers)
    └── third_party.rs # list-3p-tools/execute-3p-tool
```

## Wiki

Detailed documentation for individual commands:

- [read-page](wiki/read-page.md) — page content extraction as markdown

## Agent Skill

`skill/chrome-devtools/SKILL.md` is the **source of truth** for the agent-facing
skill/documentation — it's what teaches an agent (e.g. Claude Code, opencode) how
to use this CLI (targeting, standard patterns, gotchas, failure handling, etc.).
It gets installed/copied into an agent's skills directory (e.g.
`~/.config/opencode/skills/chrome-devtools/SKILL.md`); that installed copy is a
**deployed artifact**, not the source — always edit `skill/chrome-devtools/SKILL.md`
in this repo, then re-sync/reinstall it, rather than editing the installed copy
directly. `skill/chrome-devtools/CUSTOM_SCRIPTING.md` documents `run-script` and
`adapter` in more depth.

An agent loads `SKILL.md` whole for every browser task, so it holds only what any
session needs: targeting, the connection rules, the everyday workflow, the stderr
lines and a compact command reference. Detail about one topic goes in the matching
file under `skill/chrome-devtools/references/`, which the table at the top of
`SKILL.md` tells the agent when to read. A new command gets a line in the command
reference and its explanation in a reference file.

`skill/chrome-devtools/scripts/` is a standard part of the skill folder and lives
next to `SKILL.md`. It ships empty (only a `.gitkeep`, since git does not track
empty directories) and is where a user keeps their own reusable `run-script` /
`adapter` files. In an installed copy it holds the user's data and may be a symlink
to a collection kept elsewhere, so re-sync by copying over the installed folder, never
by deleting and recreating it, and never commit user scripts here.

## Key Concepts

### Daemon Architecture

A background daemon keeps a persistent CDP WebSocket connection. On Unix it
listens on `$TMPDIR/chrome-devtools-daemon-<uid>.sock` (uid-suffixed to isolate
users sharing /tmp); on Windows, on a loopback TCP port published via an
unsuffixed `%TEMP%` addr file. First CLI invocation spawns it; subsequent
commands reuse it. 5-minute idle timeout; endpoint/PID files are cleaned up on
panics too, and on Unix on SIGTERM/SIGINT (Windows Ctrl-C cleanup is
best-effort — a background daemon has no console).

On Unix, a command reuses a running daemon whose endpoint names the same local browser (`same_browser` in `protocol.rs`, picked by `running_daemon_endpoint` in `lib.rs`) before it spawns one, because the chrome://inspect port and `DevToolsActivePort` name one Chrome by two URLs, and keying them apart made `--port 9222` ask for a second approval next to a caffeinated daemon. The scoped `kill-daemon` and `caffeinate` go through the same lookup. Windows has no cheap liveness probe yet, so there `running_daemon_endpoint` returns `None` and only the exact endpoint reuses a daemon. When a daemon it did spawn cannot connect while others run, the error lists them and names the flag or `CHROME_*` variable that chose the endpoint (`new_connection_hint`); `run()` parses through `ArgMatches` to know which.

`CdpClient::connect` (`cdp.rs`) bounds the WebSocket handshake with a timeout
(`CHROME_CONNECT_TIMEOUT_SECS`, default 10s). Without it, a pending Chrome
remote-debugging consent dialog would hang the handshake indefinitely — and
since the daemon binds its socket *before* connecting to Chrome (see comments
in `daemon.rs`), the CLI's `wait_for_daemon()` would succeed immediately while
the actual request silently hung forever waiting on the daemon's response, with
no error and no way for a caller (especially an unattended agent) to tell what
was wrong. The timeout error message is written to be agent-actionable: retry
at most once, then stop and ask a human rather than looping or calling
`kill-daemon`.

### Call Timeouts and Dialogs

Every CDP call waits on `read_text_for_call` (`cdp.rs`), so nothing waits
forever on a connected browser. The call's limit, 180s by default
(`CHROME_CDP_TIMEOUT_SECS`) or `SETUP_CALL_TIMEOUT` (10s) for session setup
(`Network.enable`, `Runtime.enable`, `Page.enable`, the blocklist write) and
css-styles' cleanup, while other enables (`WebAuthn.enable`
restoring an authenticator, `HeapProfiler.enable`, `Fetch.enable`) get the default,
counts from before a dialog left open is handled and the request written;
the write itself is bounded by both the call's remaining budget and the
configured default write limit, whichever is smaller (a setup call with 7s
left gets at most 7s to write, not the full 180s). A write that doesn't finish
retires the connection.
Whenever the socket is quiet for 30s, and once more when the limit runs out,
the call pings the browser (`check_alive`, which `caffeinate` uses too): no
answer within 15s is `ConnectionLost` and the daemon exits. A ping can
therefore stretch a call past its limit by up to 15s, and a reply that
arrives during that ping is still returned. Otherwise the call ends with
`PageUnresponsive`, and a `Runtime.*` call has a stop requested for its
script (Chrome does not confirm it). The
daemon serves one request at a time, so this bound is what keeps one stuck
page from blocking every caller.

While a JavaScript dialog is open, the page answers no CDP call, and Chrome
announces the dialog once, only to sessions that had `Page` enabled, and only
those can handle it (a new session gets "No dialog is showing"). So
`note_dialog_event` records it from whichever read sees it (`open_dialog`),
and every call on that session first handles it with the command's
`--dialog-action` or fails with the typed `DialogOpen` at once. The dialog
holds up only its page, so without a `--dialog-action` a browser-level call
that reads it (`list-pages`, `new-page`, the page lookup every command starts
with) only records it and still waits for its own reply. Handling
counts against the limit of the call it holds up (`handle_dialog_helper` gets
that call's clock): a dialog that opens after the limit is left open and
recorded, and the call fails with `DialogOpen` (`dialog_past_limit`).
Otherwise `while (true) alert()` with `--dialog-action accept` can hold the
call for as long as each check at the limit reads the next dialog before its
own reply, which a browser behind a proxy or across a network does; and
`Runtime.terminateExecution` does not stop such a loop on Chrome 158. An input
command whose own action opened the dialog reports success
(`dialog_opened_by_input` in `executor.rs`), since retrying would repeat the
click. Only the session that saw the dialog open can handle it, so on a
one-off session (the daemon could not attach to the tab) the report says no
later command can. A dialog the daemon never saw can't be handled at all;
the 10s setup timeout is the setup call's budget, not a promise that the error
reaches the caller that soon: a liveness ping can add up to 15s, and a
`Runtime.*` setup call can spend another 10s writing `Runtime.terminateExecution`,
before the call reports `PageUnresponsive` rather than waiting 180s.

### Stderr Notes

`CommandResult::notes` / `DaemonResponse::notes` carry lines the CLI prints on
stderr after the output: tabs an action opened, page errors raised during the
command (`page_errors_since`, counted with `console_pushed` so they are
listed without being drained), screenshot warnings. They never go to stdout,
which may be data (base64, JSON). Both IPC fields default when missing, so
CLIs and daemons of different versions still talk; responses also carry the
daemon's `version` for the CLI's mismatch warning.

### Network Mocks

`mock-network` enables the Fetch domain on the persistent session, which
pauses each matching request until it is answered. `push_event` queues
`Fetch.requestPaused`, and `read_text` answers the queue before every read, so
any code path that reads answers them. Between commands the daemon's accept
loop also runs `pump_once` while `wants_idle_reads()`, or a request the page
makes then would hang until the next command. Mocks are per-tab state in
`TabEmulation`, like the blocklist.

### Cookie Writes

`set-cookie` and `delete-cookie` (`cookies.rs`) keep the domain rule Chrome
uses in both directions: `.a.test` covers a.test and its subdomains, `a.test`
is that host only. A `Set-Cookie: Domain=a.test` attribute means the former,
but `Network.setCookie` and `Network.deleteCookies` take it as the latter, and
`Network.getCookies` prints it that way, so `--json cookies` output writes back
unchanged. Cookies are written by `domain`, never `url`: Chrome 159 marks every
cookie set through an https URL Secure even when `secure` is false.

`Network.setCookie` accepts cookies that break the browser's own rules (Secure
over http, `SameSite=None` without Secure, a malformed `__Host-` cookie, an
unknown `sameSite`, which it drops) and answers success for an expired cookie
while storing nothing, so the only check before writing is the expiry.
`Network.deleteCookies` answers the same whether it deleted anything, so
`delete-cookie` lists the candidates, deletes each by its exact domain, path
and partition, and lists again to report what went.

### Keep-alive (`caffeinate`)

`caffeinate` is a CLI-side loop (`lib.rs`): every 10s it sends the daemon a
`caffeinate` request, which the daemon answers with one `Browser.getVersion`
round trip (`CdpClient::ping`). Each request restarts the daemon's idle timer,
so the daemon and its approved connection live as long as the loop does.
Three rules keep it safe:

- Only the first check may spawn a daemon. Spawning one after the connection
  died would put up a consent dialog nobody asked for, and every check that
  then timed out on it would put up another.
- The daemon tags a lost-connection response with
  `ErrorCode::WebSocketDisconnected`, and the loop exits on that code, or on the
  daemon being gone, with an error that says "Lost the connection to
  <browser>". That message is how an agent running it in the background learns
  the connection died. Match the code, not the error text, which pages can
  imitate.
- A ping must not change what the next command sees. It leaves the event
  buffers uncleared, and a `Page.javascriptDialogOpening` it reads goes into
  `CdpClient::unread`, which `read_text` returns before reading the socket.
  Without that, the next command would never learn the dialog is open and
  could hang behind it.

### Saved Approvals

Chrome 162+ answers an approved handshake with an `X-DevTools-Auth-Token` header, and a later handshake that sends it back skips the consent dialog. `approval.rs` keeps it in a file per local port, which `CdpClient::connect` reads before and writes after the handshake. Chrome drops its tokens 30 minutes after the last connection closes, when it quits, and when remote debugging is turned off; an unknown token only brings the dialog back, so the file is never cleaned up. The token is as good as the approval: it goes only to `ws://127.0.0.1:<port>/devtools/browser`, never into output or errors. A 403 is a declined dialog, and its error tells agents not to retry. This does not replace `caffeinate`, since a pause of more than 30 minutes still loses the approval.

### Daemon Startup

`client.rs` keeps the spawned daemon's `Child` and its stderr (in an unnamed temp file, so nothing has to drain a pipe) and checks both while it waits for the endpoint, so a daemon that dies at startup is reported at once with what it said. The command then runs directly (`run_direct_fallback`), while `caffeinate` fails. The reason is never the browser, because the daemon binds its endpoint before it connects.

### Unloaded Tabs

Chrome frees background tabs to save memory, and restores a session without loading most of its tabs. A freed tab answers every call from an empty document, so `evaluate` and `snapshot` would report success on nothing; a restored one answers no call at all until something loads it. Chrome 161+ marks both with `subtype: "unloaded"`, but only on the `tab` target, which carries no page id. `unloaded_pages` (`cdp.rs`) therefore pairs the nth tab at a URL with the nth page at that URL. `load_unloaded` (`pages.rs`) then sends `Page.reload` before the session is set up, which wakes both kinds without bringing the tab to the front; Chrome holds later calls until the new document commits. A tab with saved `TabEmulation` gets its session, and with it its mocks, blocked URLs and viewport, back before that reload, or the page's first requests would go out without them. Only a tab this daemon used before has any, and a freed tab answers the setup calls. `navigate <url>` waits only until the page answers, not until it has loaded, so an old page that never finishes can still be left.

### Moves Within a Document

`note_navigation` (`cdp.rs`) records whether the page moved by `Page.navigatedWithinDocument` or by a main-frame `Page.frameNavigated`, because a URL comparison cannot tell a `pushState` from a page load. A new document wins: whatever its scripts do to the URL next, the earlier page is gone. Only the main frame of the command's page counts, recognised by its ID, which is the target's (`resolve_page` records it). It becomes `same_document` in the IPC response, and the CLI prints `(same document)`.

### Logged Objects

With `Runtime` enabled, Chrome keeps every object a page logs alive for the session to inspect. The CLI reads what it needs from the event itself, so after each command, and before a heap snapshot, `release_console_objects` drops the `console` object group. It sends the release without waiting for the answer and only when something was logged. Without it a page that logs large objects leaks for as long as the daemon stays attached, and heap snapshots blame the page for it.

### Unreadable Profile Directory

Auto-connect has to read `DevToolsActivePort`, and the OS can refuse that while the browser's debugging server is up: macOS withholds another app's data from the app running the CLI until the user approves a privacy prompt, and security software can block it too. `read_devtools_active_port` (`browser.rs`) therefore treats `PermissionDenied` differently from a missing file. For the default profile it probes port 9222 and, when the chrome://inspect server answers, connects there and warns on stderr. A `--remote-debugging-port` server on 9222 is refused instead: Chrome 136+ ignores that flag on the default profile, so such a server is some other instance. For an explicit `--user-data-dir` it errors, because that usually names a throwaway instance and 9222 would reach the everyday browser. `--port` / `CHROME_PORT` connects by port directly and conflicts with `--ws-endpoint`.

`probe_port` tells the two kinds of local server apart with one `GET /json/version`. A `--remote-debugging-port` server answers 200 with a `webSocketDebuggerUrl` whose UUID it requires (404 without it), so that URL is used as-is. The chrome://inspect server answers 404, serves no `/json/*` at all, and accepts `/devtools/browser` with no UUID (or any UUID), verified on Chrome 154. The request is a raw `TcpStream` exchange rather than an HTTP crate, because those honour `HTTP(S)_PROXY` and would route loopback traffic through a proxy, and the body is read by `Content-Length` because Chrome keeps the connection open even when asked to close it. A chrome://inspect port URL carries no session UUID, so its daemon key survives a browser restart: the first command afterwards fails with a WebSocket error, the daemon exits, and the next command spawns a fresh one.

### Remote Endpoints (`wss://`)

`--ws-endpoint` is taken verbatim, so it can name a remote CDP browser over
`wss://`. TLS is rustls with
the OS trust store (`rustls-tls-native-roots`), so release builds need no
OpenSSL. tokio-tungstenite builds rustls with no crypto provider, and the
direct `rustls` dependency in `Cargo.toml` enables `ring`. rustls installs a
provider on first use only when exactly one of `ring` and `aws-lc-rs` is enabled
across the whole dependency tree. If a new dependency enables the other, the
first `wss://` connect panics; `wss_gets_as_far_as_a_tls_handshake` (`cdp.rs`)
catches that. tungstenite ignores `HTTP(S)_PROXY`, so a remote endpoint has to
be reachable directly.

A hosted CDP service may put an API key in the endpoint URL, so the CLI hands
the URL to the daemon it spawns in `CHROME_DEVTOOLS_DAEMON_WS_URL`, not in its
arguments: any local user can read a process's arguments, but only its owner
can read its environment. For the same reason, connection errors show the URL
without its query string and userinfo (`redact_endpoint` in `cdp.rs`). The
daemon still accepts the older
`__daemon__ <ws_url> <browser>` form, because a CLI that started before an
in-place upgrade spawns the new binary that way.

### Page Targeting

Every page gets a deterministic friendly name (e.g. `warm-squid`) derived from
Chrome's internal target ID. Commands should always use `--target <name>` to pin
to a specific page — page indices shift as tabs are opened/closed.

### Persistent Session

The daemon maintains a persistent CDP session on the active page that
continuously collects `Network.*` and `Runtime.*` events. `console` and
`network` commands drain whatever has accumulated since the last call.

### Output Formats

All commands default to human-readable text. `--json` and `--toon` (compact,
LLM-friendly) produce structured output. Mutually exclusive.

### Offline Commands

`inspect-heapsnapshot-node`, `compare-heapsnapshots`, and `kill-daemon` are
intercepted early in `run()` before any Chrome connection or daemon spawn.
`inspect-heapsnapshot-node` and `compare-heapsnapshots` parse local
`.heapsnapshot` files purely offline. Note that snapshot diffing matches nodes
by V8 heap object ID, which V8 forgets whenever a session on the page turns its
heap profiler off, as every session does when it detaches. `take-heapsnapshot`
therefore leaves the profiler on, and two snapshots diff meaningfully only if
the daemon's session stayed on that tab between them. A command for another
tab, the daemon exiting, or another client detaching from the tab renumbers
every object, and the renumbered ids overlap the old ones, so the
no-shared-ids warning cannot catch it.

`kill-daemon` drops the daemon's already-approved Chrome connection, so it's
guarded (`kill_daemon_decision` in `lib.rs`): interactive (TTY) callers get a
`[y/N]` confirmation prompt; non-interactive callers (agents, scripts) are
refused outright unless `--force` is passed. It must never be used as a
"retry" step for connection failures — see the timeout note above.

### Path Resolution

The daemon retains its startup CWD, so the CLI resolves all relative file-path
arguments (`--output`, `--file-path`) to absolute paths in `build_request`
before sending them to the daemon.

`fill`'s value is a path only when the selector lands on a file input, and only
the daemon can tell. So every request carries the CLI's working directory as
the top-level `cwd` (`None` when it can't be read), and the file-input branch
resolves the value against it. It is a top-level field rather than an arg
because a daemon from an older binary ignores unknown fields but rejects
unknown args, which would break every `fill` until that daemon exited.

## Build & Test

```bash
cargo build --release          # Binary: ./target/release/chrome-devtools
cargo test                      # Run all tests
cargo test commands::read_page  # Run tests for a specific module
```

## Coding Conventions

- Comments explain **why**, not what
- Each command is a pure async function taking `&mut CdpClient`, `session_id`,
  `OutputFormat`, and command-specific args
- Pure conversion/formatting logic is extracted into testable functions
- Tests live in `#[cfg(test)] mod tests` within the same file
- Error handling uses `anyhow::Result` with descriptive messages
- CDP calls go through `CdpClient::send_to_target()`
