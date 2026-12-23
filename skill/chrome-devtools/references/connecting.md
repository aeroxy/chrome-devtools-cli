# Connections, Daemons and Approvals

In this file: enabling remote debugging, headless and throwaway profiles, one daemon per browser, the approval dialog, keeping a connection open, and what each connection error means.

## Enabling remote debugging

1. Open Chrome (or Edge)
2. Go to `chrome://inspect/#remote-debugging` (Edge: `edge://inspect/#remote-debugging`)
3. Enable the remote debugging server

This is a **persistent, in-browser toggle** — not a launch flag. Three things
follow from that, and they are what make it the right route for attaching to an
everyday browser:

- **It takes effect immediately.** The server starts on the already-running
  process; no restart, no relaunch, nothing to quit.
- **It survives restarts.** The choice is stored in the profile's `Local State`
  as `devtools.remote_debugging.user-enabled`, so every later launch serves a
  port with no flags. To check whether a profile has it on, read that key.
- **It is per-browser and per-profile.** Enabling it in Chrome does nothing for
  Edge, and vice versa — each has its own toggle and its own `Local State`.

The port is chosen by the browser and recorded in `<user-data-dir>/DevToolsActivePort`.
Read that file rather than assuming a number: it differs per browser and can
change between launches. Auto-connect does this for you, which is why no URL is
needed. A daemon is spawned on first invocation and reused across commands
(5-minute idle timeout by default, set by `DAEMON_IDLE_TIMEOUT_SECS`).

If the OS will not let the CLI read that file, remote debugging is usually still on. For the default profile the CLI then uses the chrome://inspect server on port 9222 instead and prints `Warning: cannot read ...DevToolsActivePort: Operation not permitted ...`. The warning is harmless: keep running the same commands. Pass `--port <n>` only when that fallback cannot connect, with the port shown at `chrome://inspect/#remote-debugging`; `--port` also works for a browser launched with `--remote-debugging-port`. See "Failure Handling: cannot read DevToolsActivePort" below for what to tell the user.

**Microsoft Edge** works the same — it is Chromium and speaks the same protocol.
Add `--browser edge` so auto-connect reads Edge's profile instead of Chrome's
(`--channel` still selects stable/beta/dev/canary, except that Edge ships no
Canary for Linux — `--browser edge --channel canary` is rejected there rather
than pointed at a directory that cannot exist). `--ws-endpoint` and
`--user-data-dir` already say where to connect, so `--browser` is not needed to
*reach* Edge — but pass it anyway when you are targeting Edge, because it is
also the label recorded for the daemon (`list-daemons`) and the browser named in
connection errors. Without it both say Chrome, the default, whatever the
endpoint points at. Everything below applies unchanged — only the profile
location differs.

**A remote CDP browser** is reached with `--ws-endpoint`, which takes `wss://`
as well as `ws://`.
Kitesurf, Cloudflare's experimental browser engine, has a playground that needs
no sign-in:

```bash
chrome-devtools --ws-endpoint wss://kitesurf.dev/devtools/browser list-pages
```

**Pass `--ws-endpoint` on every command of the session.** A command without it
auto-connects to the user's own browser instead, and with no `--target` it acts
on their first tab. `CHROME_WS_ENDPOINT` does the same job, but an exported
variable lasts only as long as its shell, and each of your tool calls may get a
fresh one. Each endpoint gets its own daemon. The connection is direct:
`HTTP(S)_PROXY` is not used. Two Kitesurf habits to plan around:

- **Tabs last only as long as the connection.** Every connection gets a fresh
  browser, and the daemon holds the connection, so tabs survive between commands
  until the daemon exits (5 minutes idle; `caffeinate` keeps it up). After that,
  `list-pages` shows a single `about:blank`.
- **`new-page <url>` stays on `about:blank`.** Kitesurf ignores the URL when it
  creates a tab, so navigate the tab that `new-page` printed:

  ```bash
  chrome-devtools --ws-endpoint wss://kitesurf.dev/devtools/browser new-page https://example.com
  # → Opened new page: https://example.com (target: quick-crab)
  chrome-devtools --ws-endpoint wss://kitesurf.dev/devtools/browser --target quick-crab navigate https://example.com
  ```

  Without `--target`, `navigate` acts on page 0, the blank tab every Kitesurf
  browser starts with.

The `--remote-debugging-port` launch flag is the *other* route, and it is for a
throwaway instance rather than your everyday browser — see the headless recipe
below. Two traps if you reach for it: it is ignored when that profile is already
running (the launch hands off to the existing process and no port file appears,
so quit first or use a different `--user-data-dir`), and a fresh Edge profile is
not the clean room it looks like — Edge's first-run import pulls open tabs and
extensions from your default browser, so a `mktemp -d` profile can come up
holding your real session.

## Headless Chrome (no login, no human approval)

When the flow under test doesn't need the user's cookies/credentials, spawn a
throwaway headless Chrome instead of attaching to the user's browser. Because
the instance is launched with remote debugging already enabled, **no consent
prompt ever appears** — the whole flow runs unattended.

```bash
PROFILE=$(mktemp -d)

# 1. Clear any daemon left over from a previous run of THIS profile. Not needed
#    for isolation — daemons are per-endpoint, so the user's browser is
#    unaffected either way — but a stale one here would hold a dead connection.
#    Best-effort: a scoped kill has to resolve this profile's endpoint, and on a
#    fresh $PROFILE there is none yet, so it exits non-zero and removes nothing.
#    `|| true` keeps that expected failure from aborting the script under `set -e`.
#    Do NOT reach for --all here: it would also stop the user's own daemons.
chrome-devtools --user-data-dir "$PROFILE" kill-daemon --force 2>/dev/null || true

# 2. Spawn headless Chrome with an isolated profile; port 0 = pick a free port.
#    --use-mock-keychain keeps it out of the macOS keychain. Without it, a build
#    the keychain doesn't know (Chrome for Testing, Chromium) asks the user for
#    their login password to read the "Safe Storage" encryption key.
"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
  --headless=new --remote-debugging-port=0 \
  --user-data-dir="$PROFILE" \
  --no-first-run --no-default-browser-check --use-mock-keychain \
  about:blank &
CHROME_PID=$!

# 3. Cleanup — a trap runs it on every exit path, not just success. The daemon
#    can no longer hijack commands aimed at another browser, but it does hold a
#    CDP connection and an idle timer, so stop it rather than leaking it.
cleanup() {
  # Scoped to this profile: a bare kill-daemon would resolve the user's default
  # Chrome profile and stop their daemon instead of this one. Best-effort for
  # the same reason as step 1 — if Chrome died before writing its port file
  # there is no endpoint to resolve, and a trap must not fail on that.
  chrome-devtools --user-data-dir "$PROFILE" kill-daemon --force 2>/dev/null || true
  kill "$CHROME_PID" 2>/dev/null
  # Chrome shuts down asynchronously, so deleting the profile right after
  # SIGTERM races its teardown and can leave it running against a directory
  # that no longer exists. Wait for the process to actually go — but bounded
  # (5s), then SIGKILL, so a Chrome that ignores SIGTERM can't hang the trap.
  for _ in $(seq 1 20); do
    kill -0 "$CHROME_PID" 2>/dev/null || break
    sleep 0.25
  done
  if kill -0 "$CHROME_PID" 2>/dev/null; then
    kill -9 "$CHROME_PID" 2>/dev/null
  fi
  wait "$CHROME_PID" 2>/dev/null
  rm -rf "$PROFILE"
}
trap cleanup EXIT

# 4. DevToolsActivePort is written only after the DevTools server is
#    actually listening, so the file's existence — not the process being
#    alive — is the readiness signal; connecting earlier races startup.
#    Bounded (30s) and watching the PID so a Chrome that crashes or never
#    starts fails the script instead of hanging it forever.
for _ in $(seq 1 60); do
  [ -f "$PROFILE/DevToolsActivePort" ] && break
  kill -0 "$CHROME_PID" 2>/dev/null || { echo "Chrome exited during startup" >&2; exit 1; }
  sleep 0.5
done
[ -f "$PROFILE/DevToolsActivePort" ] || { echo "Chrome not ready after 30s" >&2; exit 1; }

# 5. Every command needs --user-data-dir pointing at the headless profile;
#    the CLI auto-connects by reading its DevToolsActivePort
chrome-devtools --user-data-dir "$PROFILE" navigate https://example.com
chrome-devtools --user-data-dir "$PROFILE" evaluate 'document.title'
chrome-devtools --user-data-dir "$PROFILE" screenshot --output /tmp/shot.png
```

Linux path: `google-chrome` or `chromium` on `$PATH` replaces the macOS
`.app` binary path. For a headless Edge, swap the binary for
`/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge` (Linux:
`microsoft-edge`) — the flags are identical, and `--user-data-dir` already
points the CLI at the right profile, so `--browser edge` is optional for
*connecting* here. Pass it regardless: without it `list-daemons` labels the
daemon `chrome` and any connection error names Chrome, which is misleading when
you are debugging an Edge run.

**⚠️ A temp profile is not automatically a clean room in Edge.** Edge's
first-run import pulls open tabs *and* extensions from the default browser, and
`--no-first-run` does not reliably suppress it, so a `mktemp -d` profile can come
up holding a copy of the real browsing session — and the debug port then fronts a
signed-in profile. Before assuming isolation, confirm it: run `list-pages` and check that the tabs
are only the ones you opened. Until you have confirmed that, treat the port as
fronting the user's real, signed-in session.

**One daemon per browser endpoint.** A daemon is identified by the endpoint it
is attached to.
On macOS and Linux, endpoints that name the same local browser, such as the chrome://inspect port with and without its session UUID, share one daemon: a command uses a running daemon for that browser before it starts a new one. On Windows only identical endpoints do.
`localhost` never counts as `127.0.0.1` here: it can resolve to `::1`, where a different browser may listen on the same port number, so a `ws://localhost:<port>` endpoint gets a daemon of its own, and its own approval. Write `127.0.0.1` when you spell out a local endpoint.
So the user's Chrome, the user's Edge, and each headless
instance each get their own — you can drive them concurrently, and a command
can never be answered by a daemon attached to a different browser. Two
consequences for the recipe above:

- Step 1 is not needed for isolation. It only clears a daemon left over from a
  *previous* run of this same profile.
- The EXIT trap must scope its kill to this profile:
  `chrome-devtools --user-data-dir "$PROFILE" kill-daemon --force`. A bare
  `kill-daemon` resolves the default Chrome profile and would stop the user's
  daemon instead of the headless one.

`list-daemons` shows every daemon with on-disk state — running ones and, on
Unix, stale entries whose process is gone — with PID, browser, endpoint and
uptime for each, and on
Unix `kill-daemon --all` clears every daemon regardless of endpoint — including
ones whose browser has already exited, which a scoped kill cannot reach because
it has no endpoint left to resolve.

On Windows neither form of `kill-daemon` stops anything: it prints that it is
unsupported and exits. Take the PID from `list-daemons` (its state column reads
`?` there, since liveness is not probed) and pass it to `taskkill /PID <pid>`,
or wait out the idle timeout.

Older versions ran a single daemon per user, bound to whichever browser the
first command resolved, and silently ignored later `--browser`/`--user-data-dir`
flags. If you are reading advice that says to `kill-daemon` when switching
browsers, it predates this.

## The approval dialog: "Failed to connect to \<browser\>" / a command hangs

Remote debugging requires a one-time **human approval dialog**, shown by the
browser you are connecting to. If a command hangs or fails with a
connection/timeout error, the most likely cause is that this dialog is open and
waiting for the human — not a bug you can fix by retrying.

Every message in this flow names the browser you targeted: Chrome by default,
Microsoft Edge under `--browser edge`. Read the name out of the error and use
that same name when you speak to the user — telling someone to go and check
Chrome when their dialog is sitting in Edge sends them to the wrong window.

**If a command hangs for a long time, or errors with "Failed to connect to
\<browser\>" or "Timed out ... connecting to \<browser\>"** — that is
`Failed to connect to Chrome` by default, `Failed to connect to Microsoft Edge`
under `--browser edge`:
1. Retry **at most once**, with `list-pages` (the human may have already approved
   it just now). A command that acts on the page may have reached it before the
   failure, so check before you repeat it.
2. If it fails again, **STOP.** Do not keep retrying — the human is very likely
   away from the keyboard and no amount of retrying will approve the dialog for
   them.
3. Tell the user directly that the browser named in the error is waiting for
   them to approve the remote-debugging connection dialog, and wait for their
   response.

**Never run `kill-daemon` as a way to "fix" a connection problem.** It does not
help — it destroys the daemon's already-approved connection (if one exists), and
the *next* attempt may need a fresh human approval, making things worse.
For this reason, `kill-daemon` refuses to run non-interactively without
`--force`. As an agent, only pass `--force` if the user has explicitly asked you
to kill the daemon for some other reason (e.g. it's stuck on unrelated JS
execution) — never as a reaction to a connection failure.

**"\<browser\> refused the connection ... (403 Forbidden)"** most likely means
someone declined the dialog. Don't retry: ask the user first.

**On Chrome 162+ one approval covers later connections too.** Chrome hands the
CLI a token with the approval, and the CLI sends it with the next connection, so
a daemon that timed out, crashed or was killed can be replaced without the
dialog. The token stops working 30 minutes after the last connection closed,
when Chrome quits, and when the user turns remote debugging off, which is also
how they withdraw an approval. It is kept in the user's home directory, readable
only by them, and only sent to that browser on this machine. Older versions, and
browsers that send no token, ask every time.

**If the user has to approve the dialog again after every pause of more than a
few minutes**, the daemon is exiting on its idle timeout (5 minutes without a
command, by default) and the next command opens a new connection. Suggest they
set `DAEMON_IDLE_TIMEOUT_SECS` (in seconds, e.g. `3600`) in the environment your
commands run in, and leave the choice to them: a longer timeout keeps the
approved connection usable for longer. A daemon reads it when it is spawned, so
the new value applies from the next daemon on; killing the running one to apply
it would cost the very approval you are trying to save. `0` does not mean
"never" — it falls back to the default. A computer sleep can drop the
connection whatever the timeout.

**To keep an approved connection open for the rest of a session** (the user
asks for it, or agrees when you suggest it), run `chrome-devtools caffeinate`
in the background, with the same connection flags as the command that started the daemon (none for the user's everyday browser). While it runs, every command for that browser reuses its daemon (on Windows, every command with the same flags): never start a second `caffeinate` for the same browser, and never add connection flags to get a connection of your own.
It never returns while the connection is fine: it checks
it every 10 seconds, which also stops the running daemon from timing out, with
no restart needed. It exits only when the connection is lost, with an error
that says "Lost the connection to <browser>" (exit code 9, or 6 if the daemon
had already exited). When that happens, tell the user the connection is gone
and that the next command may need their approval again. Do not restart
`caffeinate` in a loop, and never use it to retry a failed connection: it
does not reconnect, and each new connection can ask the user to approve it. A
computer sleep can still drop the connection.

## "got no answer from the page" / "did not answer"

No command waits forever on a connected browser any more:

- **`<method> got no answer from the page within Ns, though the browser answers`**: the browser is fine but this tab isn't. An unseen JavaScript dialog (see [interaction.md](interaction.md)) is one possible cause, but the same text also covers an endless loop or a hung renderer — don't infer a dialog from the message alone. Only page-scoped `Runtime.*` calls request a stop for the running JavaScript when they time out; calls such as `DOM.getDocument` do not, so a stuck script there is not freed by the timeout. Setup calls give up after 10s; other calls after 180s (`CHROME_CDP_TIMEOUT_SECS`, read when the daemon starts, raises that for long scripts). Don't retry in a loop: check for a dialog, ask the human to close it if one is open, or `close-page` the tab. Other tabs keep working. Before repeating a command that changes the page (a click that submits a form, a fill), check whether it already took effect: the page may have run it before its CDP reply stalled. If the CLI explicitly says it did not send the action, you can retry after resolving the cause.
- **`The browser did not answer a check within 15s; the connection is treated as lost`**, or **`Writing to the browser did not finish within 180s`** (after a laptop sleep, a dropped network, a remote browser that went away): the daemon exits as for any lost connection. Reconnect with a read-only command such as `list-pages`, using the same browser/profile or `--ws-endpoint` selection flags as the failed command (a plain `list-pages` can reach a different local browser); the browser may ask the human to approve the new connection, and then the approval steps above apply. Before repeating a command that changes the page (a click that submits a form, a fill), check whether it already took effect: the browser may have run it before the connection dropped.

## "daemon unavailable (The daemon exited while starting ...), running directly"

The background daemon could not start, and the warning quotes what it said: usually a temp directory it can't write to, or one whose path is too long for a Unix socket (set a shorter `TMPDIR`). The command still ran, over a connection of its own that ended with it. Every further command opens another one, which the browser may ask the human to approve, and nothing is kept between them (console and network events, emulation, mocks). So fix the cause it names before you go on.

## Cannot read DevToolsActivePort / "Operation not permitted"

This means the CLI was not allowed into the browser's profile directory. It does **not** mean remote debugging is off, so do not tell the user to enable it.

- **Default profile:** the CLI has already tried the chrome://inspect server on port 9222, and the warning means it connected there. If the command succeeded, carry on with the same commands and ignore the warning; do not add `--port 9222` to silence it. It cannot tell Chrome's chrome://inspect server from Edge's, so if the pages you see are not the ones you expected (under `--browser edge`, say), ask the user for the right port.
- **Fallback cannot connect, or the error came from an explicit `--user-data-dir`:** ask the user for the port shown at `chrome://inspect/#remote-debugging` (Edge: `edge://inspect/#remote-debugging`) and pass it as `--port <n>` on every command. If the error says the browser on 9222 was launched with `--remote-debugging-port`, that port belongs to a separate instance, not the user's everyday browser. Use the same `--port` for `caffeinate`.
- **On macOS** the usual cause is that the app you are running in (the terminal or IDE) has not been allowed to access data from other apps. Tell the user macOS may be showing a privacy prompt for it, and that approving it fixes the problem at the source.
- **After a browser restart**, the first command over a port connection to a chrome://inspect server can fail with a WebSocket error while the old daemon exits. On macOS and Linux, commands that auto-connect to the same port share that daemon, so they can see the same failure once. Rerun it once. The next attempt connects afresh and needs a new approval (quitting Chrome ends the earlier one), so the approval-dialog steps above apply.
