---
name: chrome-devtools
description: Use when the user asks to "take a screenshot of a website", "navigate to a URL", "fill a form in the browser", "interact with Chrome", or when a chrome automation task is needed.
user-invocable: true
---

# Chrome DevTools CLI

A CLI that talks directly to your running Chrome via the DevTools Protocol.

## Custom scripts (`scripts/`)

`scripts/` sits next to this `SKILL.md`, in the same folder. It ships empty and is where the user's reusable `run-script` and `adapter` files live, so they survive across sessions. (`examples/` holds the samples that ship with the skill; don't put the user's scripts there.)

Before writing a one-off script for a site, `ls scripts/` in this skill folder and reuse or extend what is there. Save a script that will be useful again as one file per site, named for the site (for example `discord.js`), and keep a short `scripts/README.md` listing what each one does. Leave throwaway scripts out of it.

The CLI resolves a relative file path against your current directory, not this skill folder, so pass the path to the file inside the folder that holds this `SKILL.md`, for example `chrome-devtools --target <name> adapter <skill-folder>/scripts/discord.js messages`. Always pin `--target`, because an adapter navigates the tab it runs in when the domain does not match.

## Prerequisites

The browser must have remote debugging enabled:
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

## Use the daemon that is already running

Each new connection to the user's own browser makes it ask the human to approve it, and the human is often away, so a command that opens one can hang until it times out. A running daemon already holds an approved connection, and `chrome-devtools caffeinate` keeps it open.

- Before your first command, and whenever you are unsure, run `chrome-devtools list-daemons`. It only reads local files and never connects to a browser.
- If a daemon for the browser you want is running, use the same connection flags as the command that started it: none, for the user's everyday browser. Do not add `--port`, `--ws-endpoint`, `--user-data-dir`, `--browser` or `--channel`, or set `CHROME_PORT`, `CHROME_WS_ENDPOINT`, `CHROME_USER_DATA_DIR`, `CHROME_BROWSER` or `CHROME_CHANNEL`, to reach a browser that already has a daemon, and keep them out of helper scripts. The port in the endpoint column is not a hint to pass `--port`.
- If a command hangs and then fails with "Timed out ... waiting for a human to approve" right after you changed connection flags or environment, the change asked for a new connection. Drop it and rerun once with the flags the daemon was started with, instead of waiting for the approval. When other daemons are running, the error lists them and names the flag or variable that pointed elsewhere.
- Connection flags are for reaching a different browser on purpose: a headless instance (`--user-data-dir`), a remote one (`--ws-endpoint`), Edge (`--browser edge`). Each of those gets its own daemon, and its own approval where the browser asks for one.

## ⚠️ Critical: How Page Targeting Works

**Targets are NOT arbitrary strings.** You cannot use `--target main`, `--target page1`, or any made-up name.

Targets are **friendly word-pair names** (like `warm-squid`, `pink-hen`) that the CLI derives from Chrome's internal target IDs. You **get them from command output** — never invent them.

Names are **stable for the lifetime of a tab** — navigating within the same tab keeps the same target name; closing and reopening the tab gives a new name.

### The Correct Workflow

**Step 1: Run `list-pages` to see what's open and get target names**
```bash
chrome-devtools list-pages
```

Output:
```text
[0] (warm-squid) Your Repositories — https://github.com/aeroxy
[1] (pink-hen) Gmail — https://mail.google.com
[2] (hazy-vole) Example — https://example.com
```

**Step 2: Use the friendly name from the output in subsequent commands**
```bash
chrome-devtools --target warm-squid navigate https://example.com
chrome-devtools --target pink-hen screenshot --output screenshot.png
```

**Alternative: Use `--page <index>` for numeric indexing (0-based)**
```bash
chrome-devtools --page 0 navigate https://example.com
```

**If both `--target` and `--page` are omitted, the command runs on page 0 (leftmost tab).** This is fine for single-tab workflows but should generally be avoided — always pin to a known page.

## Core Capabilities

- **Navigation**: `navigate`, `navigate --back`, `navigate --forward`, `navigate --reload`
- **Page management**: `list-pages`, `new-page` (`--background` keeps the user's tab in front), `close-page`, `select-page`
- **Extraction**: `screenshot`, `snapshot` (accessibility tree), `evaluate` (JavaScript), `read-page` (page content as markdown), `run-script` (run local JS file), `adapter` (run site adapter)
- **Interaction**: `click`, `fill`, `type-text`, `press-key`, `hover`, `click-at`
- **Emulation**: `emulate` (viewport, mobile, geolocation, CSS media type/features such as dark mode, URL blocking)
- **Inspection**: `console` (logs), `network` (requests), `cookies` (the page's cookies, HttpOnly included; `set-cookie` and `delete-cookie` write them), `sw-logs` (extension service workers), `css-styles` (the CSS cascade for one element)
- **Passkeys**: `configure-webauthn` (virtual WebAuthn authenticator)
- **Third-party tools**: `list-3p-tools`, `execute-3p-tool` (WebMCP tools from `document.modelContext`, else the legacy `window.__dtmcp`)
- **Synchronization**: `wait-for` (wait for text on page)
- **Daemon control**: `kill-daemon`

## Standard Patterns

### Pattern 1: Navigate and Interact

`navigate` and `new-page` print the target name at the end — capture it to pin subsequent commands.

```bash
# 1. List pages to find target
chrome-devtools list-pages

# 2. Navigate (target name shown at end of output)
chrome-devtools --target warm-squid navigate https://example.com
# stdout: Navigated to https://example.com
# stderr: [navigated to: https://example.com]
# stderr: [target:warm-squid]

# 3. Pin all subsequent commands to this page
chrome-devtools --target warm-squid screenshot --output page.png
chrome-devtools --target warm-squid evaluate "document.title"

# 4. Open a new tab — capture the NEW target name from output
chrome-devtools new-page https://github.com
# stdout: Opened new page: https://github.com (target: icy-goat)
# stderr: [target:icy-goat]  ← new tab, new target
chrome-devtools --target icy-goat snapshot

# 5. In the user's own browser, open it without taking focus from their tab
chrome-devtools new-page --background https://github.com
```

**Note**: The `[navigated to: ...]` and `[target:...]` lines go to **stderr**, not stdout. The stdout contains only the main command output ("Navigated to …", "Opened new page: …"). Other stderr lines to act on:

- `[navigated to: <url>]` also appears when a click or key press reloads the page or posts a form back to the same URL, and when `evaluate --track-navigation` sets `location.href`.
- `[opened: <name> <url>]`: a click or key press opened a new tab (a `target=_blank` link, `window.open`). Use that name for the new tab; the command's own `[target:...]` is still the old one. `[new tab: <name> <url>]` is a tab that appeared while the command ran without evidence the action opened it — one the human opened, or a timer on this page opened it even though it names this page as opener.
- `[page error] …`: the page threw an uncaught exception or called `console.error` while the command ran (first line of each, at most 10). The command itself did what it reports; `console --type error` shows the retained messages, but the buffer cuts each string argument at 10,000 characters and cannot recover the discarded text.
- `[warning] …`: for example a full-page screenshot past Chrome's 16384px limit, or a daemon from an older version still serving this browser (leave restarting it to the human).

### Pattern 2: Emulation (Viewport, Geolocation & CSS Media)
Overrides are per-tab: each page keeps its own viewport/geolocation/CSS media/URL-blocks, persisting across navigation within that tab and isolated from other tabs (until cleared, the tab closes, or the daemon exits). `emulate` with no flags shows the active tab's state.

```bash
# Set viewport and geolocation
chrome-devtools --target warm-squid emulate --viewport 1920x1080 --geolocation 40.71,-74.00

# Emulate mobile device
chrome-devtools --target warm-squid emulate --viewport 375x812 --mobile --device-scale-factor 3

# Navigate with emulation (emulation applied before URL loads)
chrome-devtools --target warm-squid navigate https://example.com --viewport 375x812 --mobile

# Open new tab with emulation
chrome-devtools new-page https://example.com --viewport 375x812

# CSS media: dark mode, reduced motion, print styles, forced colors
chrome-devtools --target warm-squid emulate --media-feature prefers-color-scheme=dark
# Output: Media emulation set (prefers-color-scheme=dark)
chrome-devtools --target warm-squid emulate --media-feature prefers-reduced-motion=reduce --media print
# Output: Media emulation set (print; prefers-color-scheme=dark; prefers-reduced-motion=reduce)

# Show current overrides (the viewport, geolocation and media set above)
chrome-devtools --target warm-squid emulate
# Output: Viewport: 375x812 (scale: 1, mobile: true)
#         Geolocation: 40.71, -74 (acc: 100m)
#         Media: print; prefers-color-scheme=dark; prefers-reduced-motion=reduce
# After --clear-all, the same command prints: No emulation overrides active.

# Clear emulation overrides
chrome-devtools --target warm-squid emulate --clear-all        # clears everything
chrome-devtools --target warm-squid emulate --clear-viewport   # clears viewport only
chrome-devtools --target warm-squid emulate --clear-geolocation
chrome-devtools --target warm-squid emulate --clear-media      # media type and all features
```

`--media-feature name=value` adds to the features already set (setting one again replaces its value); clear them all with `--clear-media`. Supported: `prefers-color-scheme` (light, dark), `prefers-reduced-motion` and `prefers-reduced-transparency` (reduce, no-preference), `prefers-contrast` (more, less, custom, no-preference), `forced-colors` (active, none), `color-gamut` (srgb, p3, rec2020). Anything else is rejected before any override is applied, because Chrome would silently ignore it.

CSS media needs the daemon's session for the tab, as network mocks do: without the daemon, or when it could not attach to the tab, `--media` and `--media-feature` fail, because the override would end with the command. When it could not attach, the tab's media override isn't applied but the daemon still keeps it for the tab: `emulate` shows it as `saved for this tab, not applied`, and `--clear-media` clears it.

### Pattern 3: URL Blocking (Network Debugging)
Block URL patterns using simple `*` wildcards: `*.png` (all PNG files), `cdn.example.com/*` (a domain path), `*analytics*` (any URL containing "analytics"). Patterns persist in the daemon until cleared.

> **Scope:** blocking applies to **subresources** the page loads (images, scripts, fetch/XHR, stylesheets, CDN, trackers). It does **not** block the top-level navigation document itself — e.g. `--block-url "*example.com*"` then `navigate https://example.com` still loads the page, but any `example.com` subresources are blocked. This is a Chrome `Network.setBlockedURLs` limitation, not a CLI bug.

```bash
# Add block patterns
chrome-devtools --target warm-squid emulate --block-url "*.png"
chrome-devtools --target warm-squid emulate --block-url "*.ico" --block-url "*.svg"

# Block while navigating (inline)
chrome-devtools --target warm-squid --block-url "*.png" navigate https://example.com

# Show current blocks
chrome-devtools --target warm-squid emulate
# Output: Blocked URLs:
#           *.png
#           *.ico
#           *.svg

# Remove a specific pattern from the blocklist
chrome-devtools --target warm-squid emulate --unblock-url "*.png"
# (Note: --unblock-url REMOVES that pattern from the blocklist. There is no separate "allowlist".)

# Clear all blocks
chrome-devtools --target warm-squid emulate --clear-blocks
chrome-devtools --target warm-squid emulate --clear-all
```

### Pattern 4: Form Interaction

Two ways to fill inputs — choose based on what the site expects:

- `fill` sets the value directly via `element.value = ...`. Fast, no key events. Works for text inputs, textareas, `<select>`, checkboxes, radio buttons, and file inputs (below). **Often breaks React/Vue apps** because these frameworks rely on real input events.
- `type-text` inserts the text into the focused element the way typing commits it: the page gets `beforeinput` and `input` events (which frameworks listen for), but no per-key `keydown`/`keyup`. **Use this when `fill` seems to "not work"** on interactive frameworks. For a page that reacts to individual keys, use `press-key`.

**File inputs (`<input type="file">`):** `fill` reads the value as a local file path, relative to the directory you run the CLI from, and gives that file to the input as if a person had picked it in the file dialog, without opening the dialog. The page then handles it as it would a picked file: an upload widget starts uploading on `change`, while a plain form sends it only when submitted.
- Hidden inputs work. Upload widgets usually hide the real input behind a styled button, so target `input[type="file"]` rather than the button.
- Chrome fires `input` and `change` itself, so the widget reacts as it would to a real pick. One file per call, even on a `multiple` input.
- The output reads back what the page now holds: `Set file on 'input[type="file"]': clip.mp4 (5.3 MB, video/mp4)`. If it ends with `the page has since cleared the input` (the widget has already taken the file) or `couldn't read back what the input holds`, the file was still set. **Don't run it again**, or the upload may start twice.
- Chrome, not the CLI, opens the file. If the output says `Chrome reports 0 bytes`, Chrome isn't allowed to read the file's folder, which on macOS happens under Desktop, Documents and Downloads. Ask the human to allow it, or move the file elsewhere.
- `ctx.fill` in `run-script`/`adapter` can't do this, because page scripts can't read the disk. Run the CLI's `fill` first, on the page the script runs on, then the script. A script whose `@url` (or an adapter whose `@domain`) doesn't match the current page navigates first, which drops the file, so `navigate` there before you `fill`.

```bash
# Click an element by CSS selector. It is scrolled into view first. If something
# else covers its centre (a cookie banner, a modal, a sticky header), click and
# hover fail and name the obstruction instead of acting on it. Resolve that
# obstruction (dismiss the banner/modal, or scroll it away), then retry the
# selector. Do not retry with the coordinates from the error: they point at the
# covering element, so a click there would activate that element instead.
chrome-devtools --target warm-squid click "button.submit"

# Click at viewport-relative coordinates (0,0 is top-left of the visible viewport).
# Use this only for an intentional click on the element at those coordinates.
chrome-devtools --target warm-squid click-at 100 200

# Fill a text input (fast, no key events)
chrome-devtools --target warm-squid fill "input.search" "search query"

# Upload a file: on a file input the value is a local path (relative to where you run the CLI)
chrome-devtools --target warm-squid fill 'input[type="file"]' ./clip.mp4

# Type text as real input events (use for React/Vue/form-validation sites)
chrome-devtools --target warm-squid type-text "search query" --submit-key Enter

# Press a key or key combo. Examples: Enter, Tab, Escape, ArrowDown,
# Control+A, Meta+C, Shift+Tab, Backspace, Space, F5. A single character
# (a, 7, /) types it, and Shift shifts it as on a US keyboard (Shift+1
# types !). An unknown key or modifier is an error, checked before
# anything is typed, so `type-text ... --submit-key Ener` types nothing.
chrome-devtools --target warm-squid press-key Enter
chrome-devtools --target warm-squid press-key Control+A

# Hover over an element
chrome-devtools --target warm-squid hover ".menu-item"

# Values that start with "-" are fine: fill '#q' -5, click-at -5 10, --geolocation -33.86,151.2

# Wait for text to appear (default timeout: 30 seconds = 30000 ms)
chrome-devtools --target warm-squid wait-for "Results" --timeout 10000
```

### Pattern 5: Console & Network Inspection

The daemon maintains a persistent session for the current page that continuously collects network and console events across commands.

`console` and `network` **return accumulated events and clear the buffer** (drain). A second call immediately after returns empty unless new events arrived. Use this for inspecting what happened; use `--duration` for live monitoring.

```bash
# Navigate (generates network + console events)
chrome-devtools --target warm-squid navigate https://example.com

# Headers (> lines sent, < lines received): inspect them before draining — this
# drains the network buffer too, so reload or generate fresh requests to see
# them again. It is an alternative to the first plain `network` drain below,
# not a second look at the same events.
chrome-devtools --target warm-squid network --request-headers --response-headers

# Drain any new network requests since that header drain (instant, non-blocking)
chrome-devtools --target warm-squid network

# Drain console messages
chrome-devtools --target warm-squid console

# Filter by console type: log, warning, error, info, debug, exception
chrome-devtools --target warm-squid console --type error --type warning

# Filter network by resource type (case-insensitive): Document, Script, Stylesheet,
# Image, Font, XHR, Fetch, Manifest, Media, Other
chrome-devtools --target warm-squid network --type Fetch --type XHR

# Live monitoring: blocks for N milliseconds, collecting events during that window
chrome-devtools --target warm-squid console --duration 5000
chrome-devtools --target warm-squid network --duration 3000

# Drain instantly (default): returns whatever has accumulated so far
chrome-devtools --target warm-squid console --duration 0
```

**Valid `--type` values for `network`** (any case): `Document`, `Script`, `Stylesheet`, `Image`, `Media`, `Font`, `Manifest`, `XHR`, `Fetch`, `Other`. WebSocket connections are not listed by `network`.

**Headers** (`--request-headers`, `--response-headers`) are what went over the wire when Chrome reports that, so `Cookie` and `Set-Cookie` are included; for a response from the cache or a service worker you get the page's view, which leaves those two out. Each redirect hop shows its own, so a login's 302 shows the `Set-Cookie` it answered with; a chain whose first request an earlier drain took shows the page's view throughout. A header sent more than once prints one line per value. They can carry credentials (`Cookie`, `Authorization`, `Set-Cookie`): ask for them only when you need them.

### Pattern 6: JavaScript Evaluation

`evaluate` runs a JavaScript expression and returns the result. It automatically `await`s promises and serializes the return value (objects become JSON, primitives come back as plain text).

```bash
# Get the page title
chrome-devtools --target warm-squid evaluate "document.title"

# Await a promise automatically
chrome-devtools --target warm-squid evaluate "fetch('/api/user').then(r => r.json())"

# Get a value as JSON (forces JSON serialization)
chrome-devtools --target warm-squid --json evaluate "performance.navigation"

# Handle a JS dialog (alert, confirm, prompt). While one is open the page answers
# nothing else, so without --dialog-action a command on that page fails at once
# with "A javascript dialog is open (...)".
chrome-devtools --target warm-squid evaluate "alert('hi')" --dialog-action accept
chrome-devtools --target warm-squid evaluate "confirm('sure?')" --dialog-action dismiss
chrome-devtools --target warm-squid evaluate "prompt('name')" --dialog-action "my-answer"
# Valid --dialog-action values: "accept", "dismiss", or any prompt-text string.

# A dialog that is already open: handle it first, then evaluate
chrome-devtools --target warm-squid evaluate --dialog-action dismiss "true"
# Each ordinary CDP call has its own time budget: 180 seconds by default, set
# with CHROME_CDP_TIMEOUT_SECS, and a liveness check can stretch a call a little
# beyond it. That is a per-call budget, not a promise that the whole command
# ends at 180s. A page that keeps opening dialogs can't hold a call forever: the
# call fails with "... ran past its Ns limit, so this dialog is left open", and
# a newly seen dialog stays open. A page that opens them in a loop needs
# `close-page`.

# Save JS output to a file
chrome-devtools --target warm-squid evaluate "JSON.stringify(performance.timing)" -o /tmp/perf.json
```

**Avoid `evaluate` for DOM traversal.** Use `snapshot` to read page structure and `click`/`fill` to interact.

**Dialogs opened by an action.** When a `click`, `press-key`, `fill`, `hover` or `type-text` makes the page open a dialog, the command succeeds and says so: `Clicked, and the page opened a confirm dialog: "Delete?"`. **Don't repeat the action.** Handle the dialog next with `evaluate --dialog-action accept|dismiss|<text> true`. Steps after the dialog opened did not run. For `type-text`, if Enter may have opened the dialog, the `--submit-key` outcome is unconfirmed — don't press it again; say it did not run only when the dialog interrupted text insertion before the key was sent. If the CLI warned that it ran without the daemon, or the report says the daemon could not attach to the tab, no later command can handle the dialog: ask the human to close it, or `close-page` the tab.

A dialog that opens while the command is only getting ready fails it instead, because the action never happened: `Moving the pointer there opened a dialog, so the click was not sent` (a mouseover handler) or `Focusing or clearing the field opened a dialog, so the value was not entered` (`fill`). Handle the dialog, then run the command again. A `fill` clears the field and fires an `input` event before it types, so check the field, and anything its handlers do (a search, an autosave), before retrying.

If a command instead fails with `got no answer from the page` and mentions a dialog this daemon did not see, treat an unseen dialog as one possible cause, not a conclusion from the message alone: an endless loop or a hung renderer gets the same text. Such a dialog would have opened before the daemon attached to the tab (or under an earlier session), so the CLI cannot handle it — ask the human to close it, or `close-page` the tab, if one really is open.

### Pattern 7: Output Formats
All commands default to human-readable text output. Use `--json` or `--toon` (compact, LLM-friendly) for structured output.

```bash
chrome-devtools list-pages                    # human-readable table (default)
chrome-devtools list-pages --json             # JSON
chrome-devtools list-pages --toon             # TOON (compact)

chrome-devtools --target warm-squid console --toon
chrome-devtools --target warm-squid network --toon --type Fetch
```

`--json` and `--toon` are mutually exclusive.

### Pattern 8: Snapshot (Accessibility Tree)
Use snapshot instead of `evaluate document.querySelector(...)` for understanding page structure.

```bash
chrome-devtools --target warm-squid snapshot
chrome-devtools --target warm-squid snapshot --output /tmp/ax-tree.txt
```

The text output is the compact one: an indented outline in document order, `[role] "name" #id` per node, with plain text as `"text" #id`. Names and text are quoted as JSON strings, so a quote, backslash or line break inside one is escaped (`\"`, `\\`, `\n`) and every row is one node: a `<br>` reads `[LineBreak] "\n" #12`. Wrapper nodes, line fragments and text that only repeats its parent's name are left out:

```
[RootWebArea] "Shop" #1
  [heading] "Welcome" #3
  [link] "Home" #5
  [paragraph] #8
    "Price: " #9
```

`--json` and `--toon` return Chrome's raw accessibility tree instead, many times larger; use them only for properties the outline leaves out.

### Pattern 9: Screenshots
`--max-width`/`--max-height` are in image pixels, so they hold on HiDPI screens and at any browser zoom too. A `--full-page` capture past 16384px in either direction warns on stderr, because Chrome repeats or corrupts content beyond that. Use `--max-width` for a wide capture and `--max-height` for a tall one, or both when both dimensions exceed the limit: the smaller required ratio wins and both dimensions scale down together. `--max-height` alone *does* reduce the width of a very tall capture, but it does not guarantee a width limit — a wide, short capture may still exceed one. Pass both flags when both dimensions need explicit caps.

```bash
# Default: viewport-only PNG
chrome-devtools --target warm-squid screenshot --output page.png

# Full scrollable page (can be very tall)
chrome-devtools --target warm-squid screenshot --full-page --output full-page.png

# Save to a specific path
chrome-devtools --target warm-squid screenshot --output /tmp/whatever.jpg
```

### Pattern 10: Extension Service Worker Logs
Browser-level command — no `--target` needed.

```bash
# Collect logs from ALL extension service workers (2s window)
chrome-devtools sw-logs --duration 2000

# Filter by extension ID (from sw-logs output)
chrome-devtools sw-logs --duration 2000 --extension-id abcdef123456
```

### Pattern 11: Third-party Developer Tools
For pages that expose tools to agents. When the browser has WebMCP (Chrome with
`--enable-features=WebMCP`, or Kitesurf), `list-3p-tools` lists the page's
WebMCP tools (`document.modelContext.getTools()`) and nothing else, so a page
that only sets the legacy `window.__dtmcp` global lists nothing there. Without
WebMCP it lists `window.__dtmcp`'s tools. `execute-3p-tool` runs the WebMCP
tool of that name if there is one, and otherwise looks in `window.__dtmcp`, so
it can still run a legacy tool that the listing left out. WebMCP reports the
tools of the page's own origin, same-origin iframes included; tools registered
in a cross-origin iframe are not listed. Pass params as a JSON object.

```bash
chrome-devtools --target warm-squid list-3p-tools
chrome-devtools --target warm-squid execute-3p-tool "<tool-name>" '<json-params>'
```

### Pattern 12: Reading Page Content as Markdown
Extract the main article content of a page as clean markdown. Uses Readability to identify the article body and converts it to LLM-friendly markdown with metadata (title, byline, excerpt, URL). Non-article pages (SPAs, dashboards) fall back to converting the full page.

```bash
# Read the current page as markdown (title prepended as H1)
chrome-devtools --target warm-squid read-page

# Save to a file
chrome-devtools --target warm-squid read-page --output /tmp/article.md

# JSON output includes metadata fields (title, byline, excerpt, site_name, url)
chrome-devtools --target warm-squid read-page --json
```

**When to use `read-page` vs `snapshot`:**
- `read-page` — you want the page's textual content as readable markdown (articles, docs, wiki pages). Best for summarization, extraction, or feeding content to an LLM.
- `snapshot` — you need the full accessibility tree with element IDs, roles, and interactive elements. Best for understanding page structure and finding elements to click/fill.

### Pattern 13: Local JS Scripting (run-script)

Evaluate a local JavaScript file inside the page context. Dynamic arguments can be passed as raw positional values at the end of the command or via `-a/--arg` keys, and are automatically typed and injected into the execution context as `ctx.args`. Supports comment-based `@url` auto-navigation.

See the dedicated [Custom Scripting Guide](./CUSTOM_SCRIPTING.md) for full documentation on script creation, argument parsing, and auto-navigation.

```bash
# Run a script with trailing positional arguments (auto-navigates if @url is present)
chrome-devtools --target warm-squid run-script skill/chrome-devtools/examples/search_hn.js -- "Rust"
```

### Pattern 14: Custom Domain-Aware Adapters (adapter)

Run site-specific adapter actions. If the browser is not currently on a matching domain (as defined by `@domain` comments in the JSDoc header), the CLI auto-navigates to that domain first.

See the dedicated [Custom Scripting Guide](./CUSTOM_SCRIPTING.md) for full documentation on custom adapters, domain protection, and argument parsing.

```bash
# Run an adapter function with positional args (auto-navigates if target domain is mismatch)
chrome-devtools --target warm-squid adapter skill/chrome-devtools/examples/hn_adapter.js search -- "Rust"
```

### Pattern 15: Memory Leak Debugging (Heap Snapshots)

Find what an action leaves behind: snapshot the page at rest, after doing the
action N times, and after undoing it; compare per class; then ask one leaked
object what keeps it alive.

- **Never `cat`, `jq`, `grep` or read a `.heapsnapshot` file.** It is tens to
  hundreds of MB of flat number arrays. `compare-heapsnapshots` and
  `inspect-heapsnapshot-node` summarize it, offline (no Chrome connection), and
  page their output.
- **Take every snapshot of a series from one tab through one daemon, with no
  command for another tab in between.** The diff matches objects by V8 heap
  id, and V8 keeps the ids only while the daemon's session stays on the tab.
  A command for another tab moves that session, the daemon exits after 5 idle
  minutes (`caffeinate` in the background keeps it up), and another debugger
  leaving the tab, such as a closed DevTools window, resets the ids as well.
  The next snapshot then numbers every object afresh and the diff silently
  pairs unrelated objects: the CLI warns on stderr only when two snapshots
  share no ids at all.
- V8 collects garbage before it writes a snapshot, so whatever is in one is
  still reachable.

**1. Take three snapshots.** Repeat the action N times (10 here) so that a leak
grows by a recognizable multiple of N and stands out from background churn.

```bash
chrome-devtools --target warm-squid take-heapsnapshot --output /tmp/base.heapsnapshot
chrome-devtools --target warm-squid run-script /tmp/repeat.js -a n=10
chrome-devtools --target warm-squid take-heapsnapshot --output /tmp/target.heapsnapshot
# Undo what the action leaves in place (close a panel it opened, go back to the
# starting view). repeat.js below closes each dialog itself, so here there is
# nothing to undo and the third snapshot is simply a later one.
chrome-devtools --target warm-squid take-heapsnapshot --output /tmp/final.heapsnapshot
```

`/tmp/repeat.js` drives the action with the `ctx` helpers from
[CUSTOM_SCRIPTING.md](./CUSTOM_SCRIPTING.md); the selectors are the page's own:

```javascript
const n = ctx.args.n ?? 10;
for (let i = 0; i < n; i++) {
  await ctx.click('#open-dialog');
  await ctx.waitForSelector('.dialog', 5000);
  await ctx.click('.dialog .close');
  await ctx.wait(300);
}
return `repeated ${n} times`;
```

**2. Compare base → target, then base → final.**

```bash
chrome-devtools compare-heapsnapshots --base /tmp/base.heapsnapshot --current /tmp/target.heapsnapshot
# Classes with changes, largest sizeDelta first: showing 1-3 of 3
# idx,className,location,addedCount,removedCount,countDelta,addedSize,removedSize,sizeDelta
# 0,Detached <div>,,10,0,10,880,0,880
# 1,Detached <button>,,10,0,10,720,0,720
# 2,(compiled code),,3,0,3,360,0,360

chrome-devtools compare-heapsnapshots --base /tmp/base.heapsnapshot --current /tmp/final.heapsnapshot
# Classes with changes, largest sizeDelta first: showing 1-2 of 2
# idx,className,location,addedCount,removedCount,countDelta,addedSize,removedSize,sizeDelta
# 0,Detached <div>,,10,0,10,880,0,880
# 1,Detached <button>,,10,0,10,720,0,720
```

Treat a class whose `countDelta` is about a multiple of N in base → target and
does not drop in base → final as a leak candidate, not proof: a cache that fills
with ten views and then reuses them gives similar diffs. Here every open/close
left one dialog `<div>` and its `<button>` retained, while the `(compiled code)`
growth was gone by the final snapshot (a later one, since the script already
closed each dialog). Run another batch to see whether the counts keep growing,
then inspect the retaining path to decide whether the references are unintended.
Classes are grouped as in the DevTools
Memory panel: `Detached <div>` is DOM no longer in the document, `Function`
holds every closure and `system / Context` the variables they capture,
`{a, b, c}` groups plain objects by their properties, and `(string)`,
`(array)`, `(compiled code)`, `(object shape)` and `(system)` are by type.
As in DevTools, objects are also split by where their constructor is
defined, so two classes that share a name get separate rows: `location` gives
it as `scriptId:line:column`, line and column counted from 1 (V8 stores them
from 0), and is empty when the snapshot records none. Rows are paged: the
header gives the total and the `--offset` for the next page, `--limit` sets
the page size (default 50), and names longer than `--max-name-length`
characters (default 100) end in `…`.

**3. List the retained objects of a class** by its `idx`, largest change
first. `+` objects entered the class and are in the `--current` file; `-`
objects left it and are in `--base`. `alsoIn` names the other file when it
has the same id too: the object entered or left this class (a node that got
detached, say) rather than being allocated or freed. `~` objects
stayed in the class and changed size, from `previousSize` to `selfSize`: they
account for the part of `sizeDelta` that no `+` or `-` row explains. Inspect
each object in the file that has it under this class (`--current` for `~`).

```bash
chrome-devtools compare-heapsnapshots --base /tmp/base.heapsnapshot --current /tmp/final.heapsnapshot --class-index 0 --limit 3
# idx:0,className:Detached <div>,location:,addedCount:10,removedCount:0,countDelta:10,addedSize:880,removedSize:0,sizeDelta:880
#
# Objects, largest size change first: showing 1-3 of 10; next page: --offset 3
# + = entered this class, - = left it, ~ = stayed in it and changed size from previousSize; alsoIn = the other capture has this id too, so the object entered or left this class rather than being allocated or freed.
# op,nodeId,selfSize,previousSize,alsoIn
# +,101,88,,-
# +,103,88,,-
# +,105,88,,-
```

**4. Ask one of them what keeps it alive.** `inspect-heapsnapshot-node` prints
the node, its direct retainers (closest to the root first; weak edges excluded,
because they do not keep anything alive) and a retaining path from the root.
Distances and the path prefer the page's roots (`Window`, the DOM), as
DevTools measures distance: the path is the shortest from them, and from V8's
GC roots only when no page root reaches the node, so a shorter route through
V8 internals does not hide the one the page owns.

```bash
chrome-devtools inspect-heapsnapshot-node --file-path /tmp/final.heapsnapshot --node-id 105
# nodeId,nodeName,className,type,detachedness,selfSize,distance
# 105,"Detached <div class=""dialog"" role=""dialog"">",Detached <div>,native,detached,88,5
#
# Retainers, closest to the root first (weak edges excluded): showing 1-1 of 1
# edgeName,edgeType,nodeId,nodeName,type,selfSize,distance
# 2,element,11,(object elements),array,0,4
#
# Retaining path: shortest from the page's roots, else from the GC roots (5 edges, weak edges skipped):
# edgeName,edgeType,nodeId,nodeName,type,selfSize
# 4,shortcut,5,system / NativeContext / https://app.example,hidden,1240
# global_object,internal,7,Window (global*) / https://app.example,object,40544
# openDialogs,property,9,Array,object,32
# elements,internal,11,(object elements),array,0
# 2,element,105,"Detached <div class=""dialog"" role=""dialog"">",native,88
```

Read the path from the bottom up to the first edge the application owns: here
`window.openDialogs` keeps every closed dialog. That edge is where the fix
goes. `Retaining path: none found.` means the analysis found nothing holding
the node from the roots: usually it is garbage, but that is no guarantee, since
an incomplete snapshot or a link the analysis skips can hide a holder.
A step through a WeakMap entry holds its value only while both the key and the
WeakMap are alive, so the path goes through whichever is farther from the root
and is followed by a line naming the other (`Step 5 is conditional: …`); the
entry lets go of the value once either is gone. `--json` gives the same data
as objects (`retainers.items`, `retainingPath`, with `conditionalOn` on such a
step).

**Before changing code, tell the user what holds the objects and ask.** Common
causes are event listeners never removed, closures capturing large objects,
globals, and caches that only grow. Detached DOM in particular is sometimes an
intentional cache (for example of a navigation view), so ask before nulling a
reference to it.

### Pattern 16: Headless Chrome (No Login, No Human Approval)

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

### Pattern 17: CSS Debugging (css-styles)

`css-styles <selector>` answers "why does this element look like this?" for the
first element matching the selector, in one call. Prefer it to
`evaluate getComputedStyle(...)`: it shows which rule set each value and which
declarations lost.

```bash
chrome-devtools --target warm-squid css-styles '#go'
# (trimmed)
# Element: button#go.btn.primary
# Computed:
#   display: inline-block;
#   width: 38.5156px;
#   height: 51px;
#   background: rgb(10, 132, 255) none repeat scroll 0% 0% / auto padding-box border-box;
#   color: rgb(255, 255, 255);
#   padding: 16px 8px;
#   ...
# Rules (normal precedence order, highest first):
#   element.style {
#     [overridden] color: yellow;
#   }
#   .card .btn.primary (test.html:16) {
#     background: var(--brand, red); /* #0a84ff */
#     color: white !important;
#   }
#   .btn (test.html:15) {
#     [overridden] background: white;
#     padding: calc(var(--gap) * 2) var(--gap); /* calc(8px * 2) 8px */
#   }
# Inherited from body:
#   body (test.html:9) {
#     [overridden] color: var(--fg); /* #222 */
#   }
# (4 user-agent rule(s) hidden; --ua-rules shows them)

chrome-devtools --target warm-squid css-styles '.nav a' --computed z-index,position   # extra computed values
chrome-devtools --target warm-squid css-styles 'button' --ua-rules                    # include browser defaults
```

- **Computed** lists `display`, `width`, `height`, and what the shown rules set; a shorthand shows as one value when Chrome can write one.
- **Rules** are in normal precedence order, highest first. An `!important` declaration can beat one in a rule above it (`color: white !important` beats `element.style` here), so the tags, not the order, say what applies. Each has `file:line` (an inline `<style>` gives the document's line) and its enclosing `@media`/`@layer`/`@supports`/`@container`/nesting as wrapping blocks. `[overridden]` marks a declaration that applies nowhere; `[invalid]` and `[disabled]` mark ones that never could. `/* ... */` after a `var()` value is what it resolves to on that element (or, under "Inherited from", on that ancestor). An empty comment in it, written `/**\/` there, keeps apart tokens that would otherwise read as one, as Chrome does: `var(--size)px` with `--size: 20` resolves to `20/**\/px`, the number 20 and then `px`, which is no length.
- **Inherited from** lists properties that inherit, and any other property the element sets to `inherit` (`width: inherit` shows the parent's `width`). A user-agent rule on the element itself (common on `button`, `input`) can block inheritance even while hidden; the computed value is the final word.
- Not covered: pseudo-elements (`::before`), `@keyframes`, elements inside iframes or shadow roots. Use `--json`/`--toon` for structured output.

### Pattern 18: Passkeys and Security Keys (configure-webauthn)

Add a virtual authenticator **before** the page calls `navigator.credentials`,
and make sure the tab is in front: Chrome rejects WebAuthn from a background tab
with `NotAllowedError` (`configure-webauthn` warns when the tab is hidden).

```bash
chrome-devtools select-page warm-squid
chrome-devtools --target warm-squid configure-webauthn
# Added a virtual authenticator.
# Virtual authenticator: protocol=ctap2, transport=internal, hasResidentKey=true, hasUserVerification=true, isUserVerified=true
# No credentials.

# ... drive the page's "create passkey" / "sign in with passkey" buttons ...

chrome-devtools --target warm-squid configure-webauthn                         # show it and its credentials
# Credentials (1):
# - credentialId=oBjq...FJs, rpId=localhost, discoverable=true, signCount=2, userName=alice
chrome-devtools --target warm-squid configure-webauthn --is-user-verified false # next verification fails; credentials kept
chrome-devtools --target warm-squid configure-webauthn --protocol u2f --transport usb   # replaces it: credentials deleted
chrome-devtools --target warm-squid configure-webauthn --remove
```

- Omitted flags keep their current values, except on a switch to `u2f`: `u2f` has neither resident keys nor user verification, so switching to it turns both off even when omitted. Defaults: `ctap2`, `internal` (a platform authenticator like Touch ID), resident keys and user verification on. `--has-resident-key true` or `--has-user-verification true` fails on a `u2f` authenticator, also one set up earlier: add `--protocol ctap2` to switch.
- The authenticator lives on the daemon's session for the tab (Chrome removes it when the session that added it detaches), so it lasts across commands on that tab until `--remove`, the tab closes, or the daemon exits.
- **Working on another tab drops its credentials.** When the CLI comes back to the tab, it re-creates the authenticator with the same options but empty. Finish a register-then-sign-in flow on one tab.
- `credentialId` is shown as the page sees it (`PublicKeyCredential.id`). Private keys are never printed.

### Pattern 19: Network Mocks (mock-network)
Answer a tab's requests from the CLI instead of the server, to test error states, empty lists or an API that doesn't exist yet, without touching the backend. Patterns are URL globs: `*` matches any characters, `?` one.

```bash
# JSON for every request under /api/ (later mocks win over earlier ones)
chrome-devtools --target warm-squid mock-network '*/api/*' --body '{"items":[]}' \
    --header 'Content-Type: application/json'

# A server error, a body from a file, a failed request
chrome-devtools --target warm-squid mock-network '*/api/save' --status 500 --body 'oops'
chrome-devtools --target warm-squid mock-network '*/config.json' --body-file ./fixtures/config.json
chrome-devtools --target warm-squid mock-network '*.png' --abort --resource-type Image

# Mocks apply to requests made from now on: reload so the page's own requests use them
chrome-devtools --target warm-squid navigate --reload

chrome-devtools --target warm-squid mock-network                    # list mocks with hit counts
chrome-devtools --target warm-squid remove-network-mock '*/api/*'   # remove all mocks with this glob, whatever their resource type
chrome-devtools --target warm-squid remove-network-mock             # remove all on the tab
```

- A mock that shows `0 hit(s)` never matched: check the pattern against the URLs `network` lists.
- Body text that starts with a dash goes attached, as in `--body=-1`: `--body -1` is an error, so `--body` can't take the next flag (`--abort`) as its text.
- `--body-file` must be a regular file of at most 64 MiB. The daemon reads it, and would wait on a pipe or a device (`<(...)`, `/dev/stdin`), so those fail: save the body to a file first.
- Mocks belong to the tab and to the daemon: they stop applying while the CLI works on another tab, come back when it returns, and end when the daemon exits. A daemon with mocks stays up while the page keeps making requests; run `caffeinate` in the background to keep it for longer quiet spells.
- Mocks catch the tab's own requests, but not those a cross-site iframe makes from its own process (its fetches, scripts, images): those reach the network, and the mock's hit count doesn't grow.
- Cross-origin `fetch` needs CORS headers in the mock, e.g. `--header 'Access-Control-Allow-Origin: *'`.
- `--resource-type XHR` and `--resource-type Fetch` each match both `fetch()` and XMLHttpRequest: Chrome doesn't tell them apart when it intercepts.
- The HTTP cache is off while any mock is set, so cached responses can't bypass it. Service workers can still answer requests before they reach a mock.

### Pattern 20: Cookie and Login Debugging
For "logged out after reload", "redirected to the login page", or a request that fails with 401/403:

```bash
# The cookies Chrome stores for the page's URL, HttpOnly and partitioned ones
# included: names, domains, paths, expiry and flags, values hidden
chrome-devtools --target warm-squid cookies
chrome-devtools --target warm-squid cookies --url https://example.com/api/

# With values, for a tool that needs the session (a tunnel client, curl):
# one Cookie header (for one URL: the page's or a single --url), or every field as JSON
chrome-devtools --target warm-squid cookies --header
chrome-devtools --target warm-squid cookies --name sid --header
chrome-devtools --target warm-squid --json cookies

# Watch what the reload sends and gets back: redirect hops are listed with their 3xx
# status, and the header flags show the Cookie each request carried and the
# Set-Cookie each response answered with
chrome-devtools --target warm-squid navigate --reload
chrome-devtools --target warm-squid network --type Document --type Fetch --type XHR --request-headers --response-headers

# Write cookies, HttpOnly ones included. Back up first: set-cookie replaces a
# cookie with the same name, domain and path, and delete-cookie can't be undone.
# The backup holds every value, so it goes in a directory only you can read.
# Change nothing unless this prints "backed up": a failed export leaves an empty file
backup_dir=$(mktemp -d) && chrome-devtools --target warm-squid --json cookies > "$backup_dir/cookies.json" && echo "backed up"
chrome-devtools --target warm-squid set-cookie --name sid --value abc --http-only --secure      # the page's host only
chrome-devtools --target warm-squid set-cookie --name sid --value abc --domain .example.com    # example.com and its subdomains
chrome-devtools --target warm-squid set-cookie --name theme --value dark --expires 2027-01-01T00:00:00Z --same-site lax
chrome-devtools --target warm-squid delete-cookie --name sid                                   # the ones `cookies --name sid` lists
# Restore, and delete the backup only once that worked
chrome-devtools --target warm-squid set-cookie --from-json "$backup_dir/cookies.json" && rm -r "$backup_dir"

# Copy a session to another site: each cookie moves to the new host and keeps its scope
chrome-devtools --target warm-squid --json cookies | chrome-devtools --target warm-squid set-cookie --from-json - --domain staging.example.com
```

- **Use `cookies`, `set-cookie` and `delete-cookie`, not `document.cookie`**: page JavaScript can't see or write HttpOnly cookies (the session cookie is usually one), and deleting them from JS fails silently. These commands go over the daemon's approved connection, so the browser asks for no new approval; don't open your own DevTools connection for them.
- **The leading dot decides the scope**, as `cookies` prints it: `--domain .example.com` covers example.com and its subdomains, `--domain example.com` that host only (unlike `Set-Cookie: Domain=`). Without `--domain`, a cookie is for the page's host only. Every report spells out which hosts a cookie reaches; read it. When `delete-cookie --domain` matches nothing, its note lists the domains that cookie name does have.
- **A backup holds every value**: keep it in a private directory (`mktemp -d`, as above), delete it when done, and never commit it.
- Cookies belong to the browser profile, not the tab: writing through one tab changes what every tab on that site sends. `--target` picks only the page whose host is the default.
- `set-cookie` skips an expired cookie with a note, since Chrome would delete it rather than set it. If Chrome refuses a cookie, the command exits non-zero naming it; the others it listed stay set.
- **Values are credentials.** The default table shows only their lengths. Print them (`--header`, `--json`, `--toon`) only when a tool needs them, and don't echo them back to the user or into files without a reason.
- Partitioned cookies come back only for the site the page is on, whatever `--url` says. A cross-site iframe's cookies show up from the embedding tab with `--url` set to the iframe's origin; a cookie partitioned under another site needs a tab on that site, so its absence doesn't prove Chrome has none. That includes one `set-cookie --from-json --domain` just moved to a new site: check it from a tab there.
- It looks cookies up by URL, so it lists a `SameSite` cookie that a cross-site request to that URL wouldn't carry. What one request actually sent is in `network --request-headers`.
- Check each suspect cookie's `domain` and `path` (does it cover the failing URL?), `secure` (Chrome normally requires HTTPS, but matches Secure cookies on `http://localhost`), `sameSite` (`Strict`/`Lax` cookies are not sent on many cross-site requests) and `expires`; the request headers in `network --request-headers` show which cookies were actually sent.
- `network --request-headers --response-headers` shows which cookies a request actually carried and which `Set-Cookie` headers came back, but not why Chrome rejected a cookie. When that's the question, ask the human to look at the Application and Network panels in DevTools.
- For a clean, logged-out session, use a throwaway profile (Pattern 16) rather than deleting the user's cookies. To seed a login there, copy the cookies over with `--json cookies` from the user's browser and `set-cookie --from-json` into the throwaway one, and only when the user asks for it.

## Complete Command Reference

### Navigation
```bash
chrome-devtools list-pages
chrome-devtools navigate <url> [--viewport WxH] [--mobile] [--device-scale-factor N] [--geolocation lat,lon]
chrome-devtools navigate <url> --extra-headers '{"Authorization":"Bearer ..."}'
chrome-devtools navigate --back      # an entry an iframe's navigation made moves only that iframe
chrome-devtools navigate --forward
chrome-devtools navigate --reload
chrome-devtools new-page <url> [--viewport WxH] [--mobile] [--background]
chrome-devtools close-page [index_or_target_name]
chrome-devtools select-page [index_or_target_name]
```

### Inspection
```bash
chrome-devtools --target <name> screenshot [--output <path>] [--full-page]
chrome-devtools --target <name> snapshot
chrome-devtools --target <name> read-page [--output <path>]
chrome-devtools --target <name> evaluate "<js-expression>" [--dialog-action accept|dismiss|text]
chrome-devtools --target <name> network [--duration <ms>] [--type <resource>] [--request-headers] [--response-headers]
chrome-devtools --target <name> cookies [--url <url>]... [--name <name>]... [--header]   # values only with --header/--json/--toon
chrome-devtools --target <name> set-cookie --name <n> --value <v> [--domain <d>] [--path /] [--expires <secs|RFC 3339>] [--http-only] [--secure] [--same-site Strict|Lax|None]
chrome-devtools --target <name> set-cookie --from-json <file|-> [--domain <host>]   # what --json cookies printed
chrome-devtools --target <name> delete-cookie --name <n> [--domain <d>] [--path <p>]
chrome-devtools --target <name> console [--duration <ms>] [--type <level>]
chrome-devtools --target <name> css-styles "<css-selector>" [--computed <prop>,...] [--ua-rules]
chrome-devtools sw-logs [--duration <ms>] [--extension-id <id>]
```

### Network Mocks
```bash
chrome-devtools --target <name> mock-network "<url-glob>" [--status N] [--header "Name: value" ...]
    [--body "<text>" | --body-file <path>] [--resource-type <type>]
chrome-devtools --target <name> mock-network "<url-glob>" --abort [--resource-type <type>]
chrome-devtools --target <name> mock-network                       # list, with hit counts
chrome-devtools --target <name> remove-network-mock ["<url-glob>"]  # all with this glob, or all on the tab
```

### Memory (heap snapshots)
```bash
chrome-devtools --target <name> take-heapsnapshot --output <path.heapsnapshot>
chrome-devtools compare-heapsnapshots --base <path> --current <path> [--class-index N]   # offline
chrome-devtools inspect-heapsnapshot-node --file-path <path> --node-id <id>              # offline: retainers + path
# both: [--limit N (default 50)] [--offset N] [--max-name-length N (default 100)]
```

### Interaction
```bash
chrome-devtools --target <name> click "<css-selector>"
chrome-devtools --target <name> click-at <x> <y>
chrome-devtools --target <name> fill "<css-selector>" "<value>"
chrome-devtools --target <name> fill 'input[type="file"]' <path>   # file input: value is a local path, one file per call
chrome-devtools --target <name> type-text "<text>" [--submit-key <key>]
chrome-devtools --target <name> press-key <key>
chrome-devtools --target <name> hover "<css-selector>"
chrome-devtools --target <name> wait-for "<text>" [--timeout <ms>]   # default 30000
```

### Emulation
```bash
chrome-devtools --target <name> emulate [--viewport WxH] [--mobile] [--geolocation lat,lon]
chrome-devtools --target <name> emulate                                  # show current state
chrome-devtools --target <name> emulate --block-url "<pattern>" [--block-url ...]
chrome-devtools --target <name> emulate --unblock-url "<pattern>"          # remove from blocklist
chrome-devtools --target <name> emulate --clear-blocks
chrome-devtools --target <name> emulate --clear-viewport
chrome-devtools --target <name> emulate --clear-geolocation
chrome-devtools --target <name> emulate --media print|screen
chrome-devtools --target <name> emulate --media-feature <name>=<value> [--media-feature ...]   # e.g. prefers-color-scheme=dark
chrome-devtools --target <name> emulate --clear-media
chrome-devtools --target <name> emulate --clear-all                      # clears everything
```

### WebAuthn
```bash
chrome-devtools --target <name> configure-webauthn [--protocol ctap2|u2f] [--transport internal|usb|nfc|ble|hybrid]
    [--has-resident-key true|false] [--has-user-verification true|false] [--is-user-verified true|false]
chrome-devtools --target <name> configure-webauthn            # add with defaults, or show the current one
chrome-devtools --target <name> configure-webauthn --remove
```

### Third-party Tools
```bash
chrome-devtools --target <name> list-3p-tools
chrome-devtools --target <name> execute-3p-tool <name> '<json-params>'
```

### Custom Scripting & Adapters
```bash
chrome-devtools --target <name> run-script <file-path> [--arg key=value] [--output <path>] [--track-navigation]
chrome-devtools --target <name> adapter <file-path> <function-name> [--arg key=value] [--output <path>] [--track-navigation]
```

### Daemon
```bash
chrome-devtools kill-daemon            # refuses when run non-interactively (agents) unless --force
chrome-devtools kill-daemon --force    # kills unconditionally
```

## Failure Handling: "Failed to connect to \<browser\>" / a command hangs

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
1. Retry **at most once** (the human may have already approved it just now).
2. If it fails again, **STOP.** Do not keep retrying — the human is very likely
   away from the keyboard and no amount of retrying will approve the dialog for
   them.
3. Tell the user directly that the browser named in the error is waiting for
   them to approve the remote-debugging connection dialog, and wait for their
   response.

**Never run `kill-daemon` as a way to "fix" a connection problem.** It does not
help — it destroys the daemon's already-approved connection (if one exists) and
guarantees the *next* attempt needs a fresh human approval, making things worse.
For this reason, `kill-daemon` refuses to run non-interactively without
`--force`. As an agent, only pass `--force` if the user has explicitly asked you
to kill the daemon for some other reason (e.g. it's stuck on unrelated JS
execution) — never as a reaction to a connection failure.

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

## Failure Handling: "got no answer from the page" / "did not answer"

No command waits forever on a connected browser any more:

- **`<method> got no answer from the page within Ns, though the browser answers`**: the browser is fine but this tab isn't. An unseen JavaScript dialog (see Pattern 6) is one possible cause, but the same text also covers an endless loop or a hung renderer — don't infer a dialog from the message alone. Only page-scoped `Runtime.*` calls request a stop for the running JavaScript when they time out; calls such as `DOM.getDocument` do not, so a stuck script there is not freed by the timeout. Setup calls give up after 10s; other calls after 180s (`CHROME_CDP_TIMEOUT_SECS`, read when the daemon starts, raises that for long scripts). Don't retry in a loop: check for a dialog, ask the human to close it if one is open, or `close-page` the tab. Other tabs keep working. Before repeating a command that changes the page (a click that submits a form, a fill), check whether it already took effect: the page may have run it before its CDP reply stalled. If the CLI explicitly says it did not send the action, you can retry after resolving the cause.
- **`The browser did not answer a check within 15s; the connection is treated as lost`**, or **`Writing to the browser did not finish within 180s`** (after a laptop sleep, a dropped network, a remote browser that went away): the daemon exits as for any lost connection. Reconnect with a read-only command such as `list-pages`, using the same browser/profile or `--ws-endpoint` selection flags as the failed command (a plain `list-pages` can reach a different local browser); the browser may ask the human to approve the new connection, and then the approval steps above apply. Before repeating a command that changes the page (a click that submits a form, a fill), check whether it already took effect: the browser may have run it before the connection dropped.

## Failure Handling: cannot read DevToolsActivePort / "Operation not permitted"

This means the CLI was not allowed into the browser's profile directory. It does **not** mean remote debugging is off, so do not tell the user to enable it.

- **Default profile:** the CLI has already tried the chrome://inspect server on port 9222, and the warning means it connected there. If the command succeeded, carry on with the same commands and ignore the warning; do not add `--port 9222` to silence it. It cannot tell Chrome's chrome://inspect server from Edge's, so if the pages you see are not the ones you expected (under `--browser edge`, say), ask the user for the right port.
- **Fallback cannot connect, or the error came from an explicit `--user-data-dir`:** ask the user for the port shown at `chrome://inspect/#remote-debugging` (Edge: `edge://inspect/#remote-debugging`) and pass it as `--port <n>` on every command. If the error says the browser on 9222 was launched with `--remote-debugging-port`, that port belongs to a separate instance, not the user's everyday browser. Use the same `--port` for `caffeinate`.
- **On macOS** the usual cause is that the app you are running in (the terminal or IDE) has not been allowed to access data from other apps. Tell the user macOS may be showing a privacy prompt for it, and that approving it fixes the problem at the source.
- **After a browser restart**, the first command over a port connection to a chrome://inspect server can fail with a WebSocket error while the old daemon exits. On macOS and Linux, commands that auto-connect to the same port share that daemon, so they can see the same failure once. Rerun it once. The next attempt connects afresh and needs a new approval, so the approval-dialog steps above apply.

## Critical Gotchas

### ✗ WRONG: Using invented target names
```bash
chrome-devtools --target main navigate https://example.com        # ❌ WRONG
chrome-devtools --target page1 screenshot                         # ❌ WRONG
chrome-devtools --target "my-page" evaluate "..."                 # ❌ WRONG
```

### ✓ CORRECT: Get target from command output
```bash
chrome-devtools list-pages                                        # ✓ First: list pages
# [0] (warm-squid) Example — https://example.com
chrome-devtools --target warm-squid navigate https://github.com   # ✓ Use the name from output
```

### ✗ WRONG: Running commands without first finding a target
```bash
chrome-devtools screenshot --output page.png                      # ❌ WRONG: unpredictable page
```

### ✓ CORRECT: Always identify the page first
```bash
chrome-devtools list-pages                                        # ✓ First
chrome-devtools --target warm-squid screenshot --output page.png  # ✓ Pinned to known page
```

### ✗ WRONG: Using evaluate for DOM traversal or interaction
```bash
chrome-devtools --target warm-squid evaluate "document.querySelector('...').click()"   # ❌ WRONG
```

### ✓ CORRECT: Use snapshot for structure, click/fill for interaction
```bash
chrome-devtools --target warm-squid snapshot                      # ✓ Read structure
chrome-devtools --target warm-squid click "button.submit"         # ✓ Interact
```

### ✗ WRONG: Expecting `fill` to update React/Vue forms
```bash
chrome-devtools --target warm-squid fill "input" "value"          # ❌ value set, but framework state unchanged
```

### ✓ CORRECT: Use `type-text` for stateful frameworks
```bash
chrome-devtools --target warm-squid type-text "value"             # ✓ real key events → framework state updates
```

### ✗ WRONG: Expecting `console`/`network` to remember events after drain
```bash
chrome-devtools --target warm-squid console
# [error] foo
# [warning] bar
chrome-devtools --target warm-squid console
# No console messages collected.  ← the buffer was drained on the first call
```

### ✓ CORRECT: Each drain is a fresh window
Run `console` / `network` right after the action that produces events, OR use `--duration` to collect for a window of time.

### ✗ WRONG: Retrying in a loop or running `kill-daemon` on connection failure
```bash
chrome-devtools list-pages   # hangs / fails: "Failed to connect to Chrome"
chrome-devtools kill-daemon --force   # ❌ WRONG: destroys the approved connection, makes it worse
chrome-devtools list-pages   # retry again, and again...  ❌ WRONG: human is likely away
```

### ✓ CORRECT: Retry once, then stop and ask the human
```bash
chrome-devtools list-pages   # hangs / fails: "Failed to connect to Chrome"
chrome-devtools list-pages   # ✓ one retry, in case the human just approved it
# still failing → STOP retrying, tell the user Chrome needs approval, and wait
```

These examples run the default browser, so the error says Chrome. Under
`--browser edge` the flow is identical and the name is Microsoft Edge — name
whichever browser the error names when you report back.

## Output Format Summary

| Flag | Description |
|------|-------------|
| *(none)* | Human-readable text (default) |
| `--json` | Pretty-printed JSON |
| `--toon` | TOON — compact tabular format (fewer tokens for LLM agents) |

`--json` and `--toon` are mutually exclusive.

## Stdout vs Stderr

- **stdout** contains the primary command output (table, text, JSON, TOON).
- **stderr** contains informational lines (`[target:...]`, `[navigated to: ...]`) and errors.

When parsing command output programmatically, read only stdout to get the main result.
