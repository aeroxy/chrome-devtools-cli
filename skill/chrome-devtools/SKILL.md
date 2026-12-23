---
name: chrome-devtools
description: Use when the user asks to "take a screenshot of a website", "navigate to a URL", "fill a form in the browser", "interact with Chrome", or when a chrome automation task is needed.
user-invocable: true
---

# Chrome DevTools CLI

A CLI that talks directly to your running Chrome via the DevTools Protocol. This file covers everyday use. Read the matching file in `references/` before a task it covers:

| Read | Before |
|------|--------|
| [connecting.md](references/connecting.md) | anything but the user's everyday Chrome (Edge, headless, a throwaway profile, a remote browser), or when a connection fails, needs approval again and again, or a page stops answering |
| [interaction.md](references/interaction.md) | filling forms, uploading files, right or middle clicks, sending keys, handling `alert`/`confirm`/`prompt` dialogs, running longer JavaScript |
| [network.md](references/network.md) | reading console messages or requests, blocking URLs, mocking responses, extension service workers |
| [cookies.md](references/cookies.md) | login problems ("logged out after reload", 401/403), reading, writing or copying cookies |
| [emulation.md](references/emulation.md) | viewport, mobile, geolocation, dark mode or print styles, showing clicks on the page |
| [css.md](references/css.md) | finding out why an element looks the way it does |
| [memory.md](references/memory.md) | memory leaks and heap snapshots |
| [webauthn.md](references/webauthn.md) | testing passkeys or security keys |
| [CUSTOM_SCRIPTING.md](CUSTOM_SCRIPTING.md) | writing a `run-script` file or an `adapter` |

`chrome-devtools <command> --help` lists every flag of a command.

## Custom scripts (`scripts/`)

`scripts/` sits next to this `SKILL.md`, in the same folder. It ships empty and is where the user's reusable `run-script` and `adapter` files live, so they survive across sessions. (`examples/` holds the samples that ship with the skill; don't put the user's scripts there.)

Before writing a one-off script for a site, `ls scripts/` in this skill folder and reuse or extend what is there. Save a script that will be useful again as one file per site, named for the site (for example `discord.js`), and keep a short `scripts/README.md` listing what each one does. Leave throwaway scripts out of it.

The CLI resolves a relative file path against your current directory, not this skill folder, so pass the path to the file inside the folder that holds this `SKILL.md`, for example `chrome-devtools --target <name> adapter <skill-folder>/scripts/discord.js messages`. Always pin `--target`, because an adapter navigates the tab it runs in when the domain does not match.

## Connecting

The browser must have remote debugging enabled, once, by the user: open `chrome://inspect/#remote-debugging` (Edge: `edge://inspect/#remote-debugging`) and turn the server on. It takes effect at once and survives restarts. After that the CLI finds the browser by itself; no flags are needed. The first command starts a background daemon that holds the connection, and later commands reuse it.

**Each new connection to the user's own browser can make it ask the human to approve it**, and the human is often away, so a command that opens one can hang until it times out. So:

- **Use the daemon that is already running.** Before your first command, and whenever you are unsure, run `chrome-devtools list-daemons`. It only reads local files and never connects to a browser. If a daemon for the browser you want is running, use the same connection flags as the command that started it: none, for the user's everyday browser.
- **Do not add connection flags to reach a browser that already has a daemon**: `--port`, `--ws-endpoint`, `--user-data-dir`, `--browser`, `--channel`, or their `CHROME_*` variables (`CHROME_PORT`, `CHROME_WS_ENDPOINT`, `CHROME_USER_DATA_DIR`, `CHROME_BROWSER`, `CHROME_CHANNEL`). Keep them out of helper scripts too. The port in `list-daemons`' endpoint column is not a hint to pass `--port`. These flags are for reaching a different browser on purpose, which gets its own daemon and, where the browser asks for one, its own approval.
- **If a command hangs, or fails with "Failed to connect to \<browser\>" or "Timed out ... waiting for a human to approve"**: if you just changed connection flags or environment, drop the change and rerun once with the flags the daemon was started with. Otherwise retry **once**, with `list-pages`, in case the human approved it just now. Don't repeat the command itself yet: a click or a submit may already have reached the page, so once you are connected, check whether it did. If it fails again, **stop**, tell the user that the browser named in the error (Chrome, or Microsoft Edge under `--browser edge`) is waiting for them to approve the connection, and wait for their answer. "\<browser\> refused the connection" most likely means they declined: don't retry, ask.
- **Never run `kill-daemon` to fix a connection.** It drops the approved connection, and the next one may need a fresh approval. It refuses to run non-interactively without `--force`; pass that only when the user asked you to kill the daemon.
- For a session with long pauses, the user can agree to `chrome-devtools caffeinate` in the background, which keeps the approved connection open. See [connecting.md](references/connecting.md) before starting it, and for every other connection problem.

## Page targeting

Commands act on one tab, named by a friendly word pair such as `warm-squid` that the CLI derives from Chrome's own target id. **You get names from command output; never invent one** (`--target main` and `--target page1` are errors). A name stays the same while the tab lives, whatever it navigates to.

```bash
chrome-devtools list-pages
# [0] (warm-squid) Your Repositories — https://github.com/aeroxy
# [1] (pink-hen) Gmail — https://mail.google.com
# [2] (hazy-vole) Example — https://example.com [unloaded]

chrome-devtools --target warm-squid navigate https://example.com
chrome-devtools --target pink-hen screenshot --output screenshot.png
```

- Always pass `--target`. Without it (and without `--page <index>`) a command runs on page 0, the leftmost tab, and indices shift as tabs open and close.
- `[unloaded]` marks a tab whose page Chrome freed to save memory, or restored without opening yet (Chrome 161+ says so). Use it like any other: the CLI loads the page first and says `[loaded: …]` on stderr. It loads afresh, so text typed into it before may be gone. On an older version, if a tab looks empty or doesn't answer, `select-page <name>` loads it.

## Everyday workflow

```bash
# 1. Find the tab, or open one. new-page prints the NEW target name.
chrome-devtools list-pages
chrome-devtools new-page https://github.com               # Opened new page: https://github.com (target: icy-goat)
chrome-devtools new-page --background https://github.com  # leaves the user's own tab in front

# 2. Navigate, and wait for something that shows the page is ready
chrome-devtools --target icy-goat navigate https://example.com/login
chrome-devtools --target icy-goat wait-for "Sign in"      # default timeout 30000 ms

# 3. Read the structure, then act on it
chrome-devtools --target icy-goat snapshot
chrome-devtools --target icy-goat fill "#email" "me@example.com"
chrome-devtools --target icy-goat click "button[type=submit]"

# 4. Check the result
chrome-devtools --target icy-goat screenshot --output /tmp/after.png
chrome-devtools --target icy-goat console --type error
```

`wait-for` ignores differences in whitespace, so text that wraps or is split over several elements is found as you read it. Upper and lower case have to match what the page shows.

### What stderr tells you

stdout carries only the command's result (text, JSON, TOON, base64). Everything else goes to stderr, so parse stdout alone. The lines to act on:

- `[target:<name>]`: the tab the command ran on.
- `[navigated to: <url>]`: the page moved. This includes a click or key press that reloads the page or posts a form back to the same URL. With `(same document)` after it, only the URL changed (a `#hash` link, `pushState`, going back within an app): nothing was reloaded, so don't wait for a page load; wait for the content you expect instead.
- `[opened: <name> <url>]`: the click or key press opened a new tab (a `target=_blank` link, `window.open`). Use that name for the new tab; the command's own `[target:...]` is still the old one. `[new tab: <name> <url>]` is a tab that appeared while the command ran, without evidence that the action opened it.
- `[loaded: …]`: the tab was unloaded, and its page was loaded again before the command ran.
- `[page error] …`: the page threw an uncaught exception or called `console.error` while the command ran (first line of each, at most 10). The command itself did what it reports; `console --type error` shows the messages.
- `[warning] …`: for example a full-page screenshot past Chrome's 16384px limit, or a daemon from an older version still serving this browser (leave restarting it to the human).

## Reading a page

**`snapshot`** prints the accessibility tree: use it to understand structure and find what to click or fill, rather than `evaluate "document.querySelector(...)"`. It is an indented outline in document order, `[role] "name" #id` per node, plain text as `"text" #id`, names and text quoted as JSON strings:

```text
[RootWebArea] "Shop" #1
  [heading] "Welcome" #3
  [link] "Home" #5
  [paragraph] #8
    "Price: " #9
```

Wrapper nodes and text that only repeats its parent's name are left out. `--json` and `--toon` return Chrome's raw tree instead, many times larger; use them only for properties the outline leaves out.

**`read-page`** gives the main article as clean markdown with its title, byline and URL. Use it for content: articles, docs, summaries. Pages that aren't articles fall back to the full page.

**`screenshot`** saves the viewport, or with `--full-page` the whole scrollable page. Past 16384px in either direction Chrome repeats or corrupts content, and the CLI warns. `--max-width` and `--max-height` scale the image down to a cap in image pixels; pass both when both dimensions need one.

**`evaluate "<js>"`** returns the value of an expression and awaits promises. Use it for values the other commands don't give you, not for clicking or for walking the DOM.

```bash
chrome-devtools --target warm-squid snapshot --output /tmp/ax-tree.txt
chrome-devtools --target warm-squid read-page --output /tmp/article.md
chrome-devtools --target warm-squid screenshot --full-page --max-height 8000 --output /tmp/full.png
chrome-devtools --target warm-squid evaluate "document.title"
```

Every command prints text by default. `--json` gives JSON and `--toon` a compact form with fewer tokens; they are mutually exclusive.

## Tools a page offers

Some pages expose tools to agents. `list-3p-tools` lists the page's WebMCP tools (`document.modelContext`) when the browser has WebMCP (Chrome with `--enable-features=WebMCP`, or Kitesurf), and the legacy `window.__dtmcp` ones when it doesn't. `execute-3p-tool "<tool-name>" '<json-params>'` runs one; it prefers the WebMCP tool of that name and otherwise tries `window.__dtmcp`, so it can run a legacy tool the listing left out. Tools registered in a cross-origin iframe are not listed.

## Gotchas

- **React/Vue forms**: `fill` sets the value without key events, so a framework's state may not change. Focus the field with `click`, then use `type-text`.
- **`console` and `network` drain**: each call returns what arrived since the last one and then forgets it. Run them right after the action you care about, or pass `--duration <ms>` to collect live.
- **A covered element**: `click` and `hover` fail and name what is in the way (a cookie banner, a modal). Dismiss that and retry the selector; don't click the coordinates from the error, which belong to the covering element.
- **An open dialog blocks its page.** Commands on it fail at once with "A javascript dialog is open"; handle it with `evaluate --dialog-action accept "true"` (or `dismiss`, or the text to answer a prompt with).
- **A command that failed may still have acted.** Before repeating one that changes the page (a submit, a fill), check whether it took effect.
- **Cookies**: use `cookies`, `set-cookie` and `delete-cookie`, not `document.cookie`, which can't see HttpOnly ones. Their values are credentials: don't print them without a reason.

## Command reference

Page commands take `--target <name>`, left out here for brevity. `[...]` is optional, `...` repeatable.

```bash
# Tabs and navigation
list-pages
new-page <url> [--background] [--viewport WxH] [--mobile]
select-page [<name>]                    # bring to front
close-page [<name>]
navigate <url> [--viewport WxH] [--mobile] [--device-scale-factor N] [--geolocation lat,lon] [--extra-headers '<json>']
navigate --back | --forward | --reload  # an entry an iframe's navigation made moves only that iframe
wait-for "<text>" [--timeout <ms>]

# Reading
snapshot [--output <path>]
read-page [--output <path>]
screenshot [--output <path>] [--full-page] [--max-width N] [--max-height N]
evaluate "<js>" [--dialog-action accept|dismiss|<text>] [--track-navigation] [--output <path>]
css-styles "<selector>" [--computed <prop>,...] [--ua-rules]

# Acting
click "<selector>" [--button left|right|middle]
click-at <x> <y> [--button left|right|middle]
hover "<selector>"
fill "<selector>" "<value>"             # on a file input, the value is a local path
type-text "<text>" [--submit-key <key>]
press-key <key>                         # Enter, Tab, Control+A, Shift+Tab, ...

# Console, network, cookies
console [--duration <ms>] [--type <level>]...
network [--duration <ms>] [--type <resource>]... [--request-headers] [--response-headers]
mock-network                            # list mocks with hit counts
mock-network "<url-glob>" [--status N] [--header "Name: value"]... [--body "<text>" | --body-file <path>] [--resource-type <type>]
mock-network "<url-glob>" --abort [--resource-type <type>]
remove-network-mock ["<url-glob>"]
cookies [--url <url>]... [--name <name>]... [--header]
set-cookie --name <n> --value <v> [--domain <d>] [--path /] [--expires <secs|RFC 3339>] [--http-only] [--secure] [--same-site Strict|Lax|None]
set-cookie --from-json <file|-> [--domain <host>]
delete-cookie --name <n> [--domain <d>] [--path <p>]

# Extension service workers (browser-wide, no --target)
sw-logs [--duration <ms>] [--extension-id <id>]
sw-network [--duration <ms>] [--extension-id <id>] [--type <resource>]... [--request-headers] [--response-headers]

# Emulation, kept per tab
emulate                                 # show what is set
emulate [--viewport WxH] [--mobile] [--geolocation lat,lon] [--media print|screen] [--media-feature <name>=<value>]...
emulate [--block-url "<pattern>"]... [--unblock-url "<pattern>"]... [--show-clicks | --hide-clicks]
emulate --clear-viewport | --clear-geolocation | --clear-media | --clear-blocks | --clear-all
configure-webauthn [--protocol ctap2|u2f] [--transport internal|usb|nfc|ble|hybrid] [--has-resident-key true|false] [--has-user-verification true|false] [--is-user-verified true|false]
configure-webauthn --remove

# Memory
take-heapsnapshot --output <path.heapsnapshot>
compare-heapsnapshots --base <path> --current <path> [--class-index N]   # offline
inspect-heapsnapshot-node --file-path <path> --node-id <id>              # offline

# Scripts and page tools
run-script <file> [--arg key=value]... [--output <path>] [--track-navigation] [-- <args>...]
adapter <file> <function> [--arg key=value]... [--output <path>] [--track-navigation] [-- <args>...]
list-3p-tools
execute-3p-tool "<tool-name>" '<json-params>'

# Daemon
list-daemons                            # reads local files only
caffeinate                              # keep the approved connection open; runs until it is lost
kill-daemon [--force]                   # only when the user asks
```
