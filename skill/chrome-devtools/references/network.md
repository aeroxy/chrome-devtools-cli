# Console, Network, Blocking and Mocks

## Reading console messages and requests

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

## Blocking URLs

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

Rules and mocks set on a tab earlier also apply when the CLI loads an `[unloaded]` tab again. Ones that a command brings itself apply only after that load, as they would on a tab that was already open: `navigate --reload` afterwards if the page's own requests matter.

## Mocking responses (`mock-network`)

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

## Extension service workers

`sw-logs` collects what extension service workers log, `sw-network` the requests they make. Both work on the whole browser, so they take no `--target`, and both watch only while they run: trigger the work you want to see (reload the page, click the extension) during that window.

```bash
# Collect logs from ALL extension service workers (2s window)
chrome-devtools sw-logs --duration 2000

# Filter by extension ID (from sw-logs output)
chrome-devtools sw-logs --duration 2000 --extension-id abcdef123456

# Requests from ALL extension service workers (3s window by default)
chrome-devtools sw-network --duration 5000

# One extension, only fetches, with the headers sent and received
chrome-devtools sw-network --extension-id abcdef123456 --type fetch --request-headers --response-headers
```

- Only workers running when the command starts are watched. If it says `No extension service workers found`, the worker is asleep or the extension has none: do something that wakes it and run the command again.
- `network` never lists a worker's requests. Headers can carry credentials, as above.
