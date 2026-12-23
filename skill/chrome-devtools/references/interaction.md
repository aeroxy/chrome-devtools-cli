# Forms, Uploads, Keys and Dialogs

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

# Right or middle button (also on click-at; the default is left)
chrome-devtools --target warm-squid click ".row" --button right
chrome-devtools --target warm-squid click "a.article" --button middle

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

- **Right click** fires `contextmenu`, for pages with their own menu: take a `snapshot` or `screenshot` next to see it. Where the page has none, a visible browser may open Chrome's own menu, which no command can read or close (ask the human to close it).
- **Middle click** on a link opens it in a new tab, reported on stderr as `[opened: ...]` or `[new tab: ...]`.
- An `<option>` can only be left-clicked; the other buttons are refused.
- `wait-for` reads any run of whitespace as one space, on the page and in your text, so text that wraps or spans several elements is found as you read it. Upper and lower case have to match what the page shows.

## JavaScript and dialogs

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
