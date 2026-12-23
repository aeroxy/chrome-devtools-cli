use anyhow::{anyhow, bail, Context, Result};
use serde_json::json;

use crate::cdp::CdpClient;
use crate::result::CommandResult;

/// The script that finds where to click or hover `selector`.
///
/// `allow_label` is true for clicks: a label activates its control, so its
/// lines are hit points too. A pointer move over a label does not hover the
/// control, so hover only accepts hits on the element or its descendants.
fn element_center_js(selector: &str, allow_label: bool) -> Result<String> {
    let escaped = serde_json::to_string(selector)?;
    let label_boxes = if allow_label {
        r#"
                // A label activates its control even when it sits beside a
                // clipped one, so its lines are candidates too. The hit check
                // below still decides whether the point reaches the control.
                for (const label of el.labels || []) {
                    const style = getComputedStyle(label);
                    if (style.display === 'none' || style.visibility === 'hidden') continue;
                    for (const r of label.getClientRects()) {
                        if (r.width > 0 && r.height > 0) out.push({node: label, rect: r});
                    }
                }
"#
    } else {
        ""
    };
    let label_logic = if allow_label {
        // HTML does not forward a label's activation from interactive content
        // inside it: a link there takes the click instead of toggling the
        // control. Rejecting the point lets the loop try another line of text.
        r#"const labelReachesControl = hit => {
                const label = hit.closest('label');
                if (!label || label.control !== el) return false;
                const interactive = hit.closest('a[href], button, input, select, textarea, [tabindex], [contenteditable], summary');
                // Only interactive content inside the label takes the click
                // away from its control. A focusable ancestor outside it, such
                // as a tabindex container, does not intercept the activation.
                return !interactive || interactive === label || !label.contains(interactive) || el.contains(interactive);
            };
            "#
    } else {
        ""
    };
    let reaches = if allow_label {
        "const reaches = hit => hit && (el.contains(hit) || labelReachesControl(hit));"
    } else {
        "const reaches = hit => hit && el.contains(hit);"
    };
    // Mouse events go to whatever is at the point, so an element off screen
    // or without a box would send the click elsewhere (a hidden button's
    // centre is the page's top-left corner) while reporting success.
    //
    // Scrolling doesn't settle that either: a fixed overlay or header can
    // cover the point, and a fixed element off screen stays there. So the
    // point must hit the element. A label counts as its control, since a
    // click on it activates the control (styled checkboxes hide theirs
    // behind it), and each line of a wrapped link is tried, because the
    // centre of its box can fall between the lines.
    //
    // An element with visibility:hidden takes no clicks itself, but what it
    // still shows does: a visible child, a ::before or ::after, its label.
    // So it is refused only once nothing it shows is at the point.
    Ok(format!(
        r#"(() => {{
            const el = document.querySelector({escaped});
            if (!el) return JSON.stringify({{error: "Element not found: " + {escaped}}});
            // A zero-size wrapper can still show an absolutely positioned
            // child. Anything inside `el` counts as a hit, so its bounds are
            // candidates too: don't refuse the wrapper before hit testing.
            const boxes = () => {{
                const out = [];
                const own = el.getBoundingClientRect();
                if (own.width > 0 && own.height > 0) out.push({{node: el, rect: own}});
                for (const r of el.getClientRects()) {{
                    if (r.width > 0 && r.height > 0) out.push({{node: el, rect: r}});
                }}
                for (const child of el.querySelectorAll('*')) {{
                    const style = getComputedStyle(child);
                    if (style.display === 'none' || style.visibility === 'hidden') continue;
                    const r = child.getBoundingClientRect();
                    if (r.width > 0 && r.height > 0) out.push({{node: child, rect: r}});
                }}
                {label_boxes}
                return out;
            }};
            let candidates = boxes();
            if (candidates.length === 0) {{
                return JSON.stringify({{error: "Element has no size, so it can't be clicked or hovered (hidden with display:none, collapsed, or empty): " + {escaped}}});
            }}
            let rect = candidates[0].rect;
            const cx = rect.x + rect.width / 2, cy = rect.y + rect.height / 2;
            if (cx < 0 || cy < 0 || cx >= innerWidth || cy >= innerHeight) {{
                candidates[0].node.scrollIntoView({{block: 'center', inline: 'center', behavior: 'instant'}});
                candidates = boxes();
                rect = candidates[0].rect;
            }}
            {label_logic}{reaches}
            for (const {{rect: r}} of candidates) {{
                const left = Math.max(0, r.left), right = Math.min(innerWidth, r.right);
                const top = Math.max(0, r.top), bottom = Math.min(innerHeight, r.bottom);
                if (right <= left || bottom <= top) continue;
                const x = (left + right) / 2, y = (top + bottom) / 2;
                if (reaches(document.elementFromPoint(x, y))) return JSON.stringify({{x, y}});
            }}
            if (getComputedStyle(el).visibility === 'hidden') {{
                return JSON.stringify({{error: "Element is hidden with visibility:hidden: " + {escaped}}});
            }}
            const cl = Math.max(0, rect.left), cr = Math.min(innerWidth, rect.right);
            const ct = Math.max(0, rect.top), cb = Math.min(innerHeight, rect.bottom);
            const x = Math.round(cr > cl ? (cl + cr) / 2 : rect.x + rect.width / 2);
            const y = Math.round(cb > ct ? (ct + cb) / 2 : rect.y + rect.height / 2);
            const top = document.elementFromPoint(x, y);
            if (!top) {{
                return JSON.stringify({{error: "Element is outside the visible page, and scrolling doesn't bring it in: " + {escaped}}});
            }}
            const name = top.tagName.toLowerCase() + (top.id ? '#' + top.id : '') +
                [...top.classList].slice(0, 2).map(c => '.' + c).join('');
            return JSON.stringify({{error: "Element is under <" + name + "> at (" + x + ", " + y +
                "), which would get the click or hover instead (click-at " + x + " " + y +
                " sends one there anyway): " + {escaped}}});
        }})()"#
    ))
}

async fn get_element_center(
    client: &mut CdpClient,
    session_id: &str,
    selector: &str,
    allow_label: bool,
) -> Result<(f64, f64)> {
    let expr = element_center_js(selector, allow_label)?;
    let result = client
        .send_to_target(
            session_id,
            "Runtime.evaluate",
            json!({"expression": expr, "returnByValue": true}),
        )
        .await?;

    if let Some(exception) = result.get("exceptionDetails") {
        let desc = crate::remote_object::describe_exception(exception);
        bail!("JavaScript error evaluating element position: {desc}");
    }

    let val_str = result["result"]["value"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Failed to evaluate element position"))?;

    let val: serde_json::Value = serde_json::from_str(val_str)?;
    if let Some(err) = val.get("error").and_then(|v| v.as_str()) {
        bail!("{err}");
    }

    let x = val["x"]
        .as_f64()
        .ok_or_else(|| anyhow::anyhow!("Missing x coordinate"))?;
    let y = val["y"]
        .as_f64()
        .ok_or_else(|| anyhow::anyhow!("Missing y coordinate"))?;
    Ok((x, y))
}

/// The mouse button `click` and `click-at` press.
#[derive(clap::ValueEnum, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
}

impl MouseButton {
    /// The name CDP and `--button` share.
    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Middle => "middle",
        }
    }

    /// From a daemon request's `button`, left when the CLI sent none.
    pub(crate) fn from_arg(value: Option<&serde_json::Value>) -> Result<Self> {
        let Some(value) = value else {
            return Ok(Self::Left);
        };
        value
            .as_str()
            .and_then(|name| clap::ValueEnum::from_str(name, false).ok())
            .ok_or_else(|| anyhow!("Unknown mouse button {value}: use left, right or middle"))
    }

    /// Its bit in `MouseEvent.buttons`, which says what is held down.
    fn held(self) -> u32 {
        match self {
            Self::Left => 1,
            Self::Right => 2,
            Self::Middle => 4,
        }
    }

    fn clicked(self) -> &'static str {
        match self {
            Self::Left => "Clicked",
            Self::Right => "Right-clicked",
            Self::Middle => "Middle-clicked",
        }
    }
}

async fn move_mouse(client: &mut CdpClient, session_id: &str, x: f64, y: f64) -> Result<()> {
    client
        .send_to_target(
            session_id,
            "Input.dispatchMouseEvent",
            json!({"type": "mouseMoved", "x": x, "y": y}),
        )
        .await?;
    Ok(())
}

/// Press `button` at a point, or let it go.
async fn press_mouse(
    client: &mut CdpClient,
    session_id: &str,
    (x, y): (f64, f64),
    button: MouseButton,
    down: bool,
) -> Result<()> {
    client
        .send_to_target(
            session_id,
            "Input.dispatchMouseEvent",
            json!({
                "type": if down { "mousePressed" } else { "mouseReleased" },
                "x": x,
                "y": y,
                "button": button.name(),
                "buttons": if down { button.held() } else { 0 },
                "clickCount": 1,
            }),
        )
        .await?;
    Ok(())
}

/// A dialog opened by a step that only gets the action ready (moving the
/// pointer, focusing a field) means the action itself was never sent. The
/// command fails, so a retry is safe, and says what opened the dialog.
fn before_action(error: anyhow::Error, what_happened: &'static str) -> anyhow::Error {
    if error.downcast_ref::<crate::cdp::DialogOpen>().is_some() {
        error.context(what_happened)
    } else {
        error
    }
}

/// Marks a dialog opened from the submit key's handler, so the command's
/// report does not claim the key was skipped when it was in fact pressed.
/// Anyhow keeps this marker in the error chain for the executor to read.
#[derive(Debug)]
pub(crate) struct SubmitKeyDialog;

impl std::fmt::Display for SubmitKeyDialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the submit key's handler opened the dialog")
    }
}

impl std::error::Error for SubmitKeyDialog {}

/// Mark a dialog that blocked a call made after the text was inserted as one
/// from the submit-key phase, so the report cannot claim the key was skipped.
fn mark_submit_key_dialog(error: anyhow::Error) -> anyhow::Error {
    if error.downcast_ref::<crate::cdp::DialogOpen>().is_some() {
        error.context(SubmitKeyDialog)
    } else {
        error
    }
}

/// A dialog that opened while reading the URL back, after the text was
/// inserted. The generic `type-text` dialog report cannot tell that phase from
/// an interruption during insertion, so report it here: the text (and a
/// submit key, if requested) already went through.
fn readback_dialog_result(
    text: &str,
    submit_key: Option<&str>,
    dialog: &crate::cdp::DialogOpen,
    dialog_next: &str,
) -> CommandResult {
    let key = submit_key.map(|k| format!(" + {k}")).unwrap_or_default();
    let article = if dialog.dialog_type.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    };
    let after = if submit_key.is_some() {
        " The text and submit key were already sent; the dialog interrupted the URL check, so \
         the key's outcome is unconfirmed — do not press it again."
    } else {
        " The text was inserted; the dialog interrupted the URL check."
    };
    CommandResult::output(format!(
        "Typed: {text}{key}, and the page opened {article} {} dialog: \"{}\".{after} {} If the \
         daemon could not attach to this tab, no later command can handle the dialog: ask the \
         human to close it.",
        dialog.dialog_type, dialog.message, dialog_next
    ))
}

/// Marks a dialog opened by `mousePressed` before `mouseReleased` was sent:
/// the press handler ran, but the page's click handler did not. The executor
/// uses this to report the press without claiming a completed click.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PressOnlyDialog {
    pub(crate) x: f64,
    pub(crate) y: f64,
}

impl std::fmt::Display for PressOnlyDialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the mouse press opened the dialog before the click finished")
    }
}

impl std::error::Error for PressOnlyDialog {}

fn mark_press_only_dialog(error: anyhow::Error, x: f64, y: f64) -> anyhow::Error {
    if error.downcast_ref::<crate::cdp::DialogOpen>().is_some() {
        error.context(PressOnlyDialog { x, y })
    } else {
        error
    }
}

/// Click an element identified by CSS selector.
pub async fn click(
    client: &mut CdpClient,
    session_id: &str,
    selector: &str,
    button: MouseButton,
) -> Result<CommandResult> {
    let initial_url = client.current_url(session_id).await?;
    // Native <option> elements don't always respond to mouse clicks, so an
    // option is selected from script instead. This check changes nothing: a
    // dialog that blocks it was not opened by the click, so it must fail the
    // command rather than count as one. The evaluation that selects repeats
    // it, because the page can disable the option or its select in between.
    let escaped = serde_json::to_string(selector)?;
    let option_check = format!(
        r#"const el = document.querySelector({escaped});
            if (!el) return 'not_found';
            if (el.tagName.toLowerCase() !== 'option') return 'not_option';
            if (el.disabled) return 'option_disabled';
            const select = el.closest('select');
            if (!select) return 'option_no_select';
            if (select.disabled) return 'select_disabled';
            if (select.multiple) return 'select_multiple';"#
    );
    let check_expr = format!("(() => {{ {option_check} return 'option'; }})()");
    let result = client
        .send_to_target(
            session_id,
            "Runtime.evaluate",
            json!({"expression": check_expr, "returnByValue": true}),
        )
        .await?;

    if let Some(exception) = result.get("exceptionDetails") {
        let desc = crate::remote_object::describe_exception(exception);
        bail!("JavaScript error during click handling: {desc}");
    }

    let res_val = result["result"]["value"].as_str().unwrap_or("error");
    match res_val {
        "option" if button != MouseButton::Left => bail!(
            "An <option> can only be selected, not {}: {selector}",
            button.clicked().to_lowercase()
        ),
        "option" => {
            // This evaluate is the click: a dialog from the change handler
            // means it worked.
            client.input_sent = true;
            let select_expr = format!(
                r#"(() => {{
                    {option_check}
                    select.value = el.value;
                    select.dispatchEvent(new Event('input', {{bubbles: true}}));
                    select.dispatchEvent(new Event('change', {{bubbles: true}}));
                    return 'selected';
                }})()"#
            );
            let result = client
                .send_to_target(
                    session_id,
                    "Runtime.evaluate",
                    json!({"expression": select_expr, "returnByValue": true}),
                )
                .await?;
            if let Some(exception) = result.get("exceptionDetails") {
                let desc = crate::remote_object::describe_exception(exception);
                bail!("JavaScript error while selecting the option: {desc}");
            }
            match result["result"]["value"].as_str().unwrap_or("error") {
                "selected" => {}
                refused => return Err(option_refusal(refused, selector)),
            }
            let new_url = client.current_url(session_id).await?;
            Ok(
                CommandResult::output(format!("Selected option: {selector}"))
                    .with_navigated_to_if_changed(new_url, initial_url),
            )
        }
        "not_option" => {
            // Snapshot the tabs before resolving the point: the hit test and
            // the pointer move are separate round trips, and a page update in
            // between could otherwise move the element off the stored point.
            let pages_before = page_ids_before(client).await?;
            let (x, y) = get_element_center(client, session_id, selector, true).await?;
            click_point(
                client,
                session_id,
                x,
                y,
                Some(initial_url),
                Some(selector),
                pages_before,
                button,
            )
            .await
        }
        refused => Err(option_refusal(refused, selector)),
    }
}

/// Why `click` didn't select an `<option>`, from the status its check returned.
fn option_refusal(status: &str, selector: &str) -> anyhow::Error {
    match status {
        "not_found" => anyhow!("Element not found: {selector}"),
        "option_disabled" => anyhow!("Cannot click disabled option: {selector}"),
        "option_no_select" => anyhow!("Option element is not inside a select: {selector}"),
        "select_disabled" => anyhow!("Cannot click option in disabled select: {selector}"),
        "select_multiple" => anyhow!("Manual clicking on <option> is not supported for <select multiple>. Use `evaluate` to update selection instead: {selector}"),
        _ => anyhow!("Unexpected response from page during click handling: {status}"),
    }
}

/// Why `fill` set nothing, from the status its check returned.
fn fill_refusal(status: &str, selector: &str, value: &str) -> anyhow::Error {
    match status {
        "not_found" => anyhow!("Element not found: {selector}"),
        "option_not_found" => anyhow!(
            "Could not find option with text or value '{value}' in select element: {selector}"
        ),
        // A different kind of element by the time it was filled.
        _ => anyhow!("The page changed the element before it could be filled: {selector}"),
    }
}

/// Wait briefly for a navigation that an action may have started, and for it
/// to load. Returns whether a new document committed in the main frame, which
/// is a navigation even when the URL stays the same (a reload, a form posting
/// back to its own page).
///
/// A script that sets `location.href` or submits a form only requests the
/// navigation; it starts after the script's task ends, so the request counts
/// as a start too, or the caller would read the old page's URL and race the
/// load.
/// The id of the page's main frame, so waits can ignore iframe navigations.
pub(crate) async fn main_frame_id(client: &mut CdpClient, session_id: &str) -> Result<String> {
    let frame_tree = client
        .send_to_target(session_id, "Page.getFrameTree", json!({}))
        .await?;
    frame_tree["frameTree"]["frame"]["id"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| {
            anyhow!(
                "Failed to determine main frame ID from Page.getFrameTree response: {frame_tree}"
            )
        })
}

/// A page that stopped answering or lost the connection during a follow-up
/// check must be reported, not turned into an ordinary "no navigation" and
/// followed by another full-budget page call. A plain no-event timeout stays
/// normal.
fn is_page_stall(error: &anyhow::Error) -> bool {
    error.downcast_ref::<crate::cdp::ConnectionLost>().is_some()
        || error
            .downcast_ref::<crate::cdp::PageUnresponsive>()
            .is_some()
}

/// Interpret a navigation check made after an action that has already run.
fn navigation_after_input(result: Result<bool>, action: &'static str) -> Result<bool> {
    match result {
        Ok(navigated) => Ok(navigated),
        Err(e) if is_page_stall(&e) => Err(e.context(format!(
            "The {action} already ran, but the navigation check could not finish"
        ))),
        Err(_) => Ok(false),
    }
}

/// Whether an event is this session's load completion. `Page.loadEventFired`
/// carries no frame or session ID in its params, so check the envelope's
/// session ID; `frameStoppedLoading` still has to name the main frame.
fn load_completion_matches(
    event: &serde_json::Value,
    session_id: &str,
    main_frame_id: &str,
) -> bool {
    event["sessionId"].as_str() == Some(session_id)
        && match event["method"].as_str() {
            Some("Page.loadEventFired") => true,
            Some("Page.frameStoppedLoading") => {
                event["params"]["frameId"].as_str() == Some(main_frame_id)
            }
            _ => false,
        }
}

/// Wait for this session's load completion. A stale session left attached by
/// a failed detach can otherwise end the wait with its own load event before
/// this tab commits.
async fn wait_for_load_in_session(
    client: &mut CdpClient,
    session_id: &str,
    main_frame_id: &str,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if let Some(idx) = client
            .events
            .iter()
            .position(|e| load_completion_matches(e, session_id, main_frame_id))
        {
            client.events.remove(idx);
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Ok(()); // an ordinary no-event timeout is not a failure
        }
        // No load event within the remaining budget is an ordinary timeout,
        // like the zero-remaining branch: let the caller's commit check decide.
        // Only real read errors (e.g. ConnectionLost) are failures.
        let Ok(text) = tokio::time::timeout(remaining, client.read_text()).await else {
            return Ok(());
        };
        let text = text?;
        let event: serde_json::Value = serde_json::from_str(&text)?;
        if event.get("method").is_some() {
            client.push_event(event);
        }
    }
}

/// Match a navigation-start event on the acting session. `wait_for_event_match`
/// sees only the method and params, so a stale session left attached by a
/// failed detach could end the wait with its own main-frame event.
fn start_event_matches<F>(
    event: &serde_json::Value,
    session_id: &str,
    methods: &[&str],
    mut matches: F,
) -> bool
where
    F: FnMut(&str, &serde_json::Value) -> bool,
{
    if event["sessionId"].as_str() != Some(session_id) {
        return false;
    }
    let Some(method) = event["method"].as_str() else {
        return false;
    };
    methods.contains(&method) && matches(method, &event["params"])
}

/// Wait for this session's navigation start. The returned index is where the
/// event sat in the buffer before it was consumed, or the buffer's length when
/// it arrived live: buffered load events before that index belong to the
/// previous document.
async fn wait_for_start_in_session<F>(
    client: &mut CdpClient,
    session_id: &str,
    methods: &[&str],
    timeout: std::time::Duration,
    matches: F,
) -> Result<(String, usize)>
where
    F: FnMut(&str, &serde_json::Value) -> bool,
{
    let mut matches = matches;
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Some(idx) = client
            .events
            .iter()
            .position(|e| start_event_matches(e, session_id, methods, &mut matches))
        {
            if let Some(event) = client.events.remove(idx) {
                let method = event["method"].as_str().unwrap().to_string();
                return Ok((method, idx));
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            bail!("Timeout waiting for any event {methods:?}");
        }
        let text = tokio::time::timeout(remaining, client.read_text())
            .await
            .map_err(|_| anyhow!("Timeout waiting for any event {methods:?}"))??;
        let event: serde_json::Value = serde_json::from_str(&text)?;
        if event.get("method").is_some() {
            if start_event_matches(&event, session_id, methods, &mut matches) {
                client.note_navigation(&event);
                let method = event["method"].as_str().unwrap().to_string();
                return Ok((method, client.events.len()));
            }
            client.push_event(event);
        }
    }
}

/// Drop this session's load completions and main-frame commits that predate the
/// matched start. The `getFrameTree` reply can follow events of the navigation
/// just started, so anything at or after `start_index` stays eligible while
/// earlier document events cannot end the wait or count as a new commit.
fn drop_loads_before_start(
    events: &mut std::collections::VecDeque<serde_json::Value>,
    session_id: &str,
    main_frame_id: &str,
    start_index: usize,
) {
    let mut index = 0;
    events.retain(|e| {
        let before_start = index < start_index
            && (load_completion_matches(e, session_id, main_frame_id)
                || is_main_frame_commit(e, session_id, main_frame_id));
        index += 1;
        !before_start
    });
}

pub(crate) async fn wait_for_navigation(client: &mut CdpClient, session_id: &str) -> Result<bool> {
    let main_frame_id = main_frame_id(client, session_id).await?;
    let in_main_frame = |m: &str, p: &serde_json::Value| {
        let main = p.get("frameId").and_then(|f| f.as_str()) == Some(&main_frame_id);
        // A navigation into a new tab or a download leaves this page alone.
        let same_tab = m != "Page.frameRequestedNavigation"
            || p["disposition"].as_str().is_none_or(|d| d == "currentTab");
        main && same_tab
    };

    let started = wait_for_start_in_session(
        client,
        session_id,
        &[
            "Page.frameStartedLoading",
            "Page.navigatedWithinDocument",
            "Page.frameRequestedNavigation",
        ],
        std::time::Duration::from_millis(500),
        &in_main_frame,
    )
    .await;
    let (mut method, mut start_index) = match started {
        Ok((method, index)) => (method, index),
        Err(e) if is_page_stall(&e) => return Err(e),
        Err(_) => return Ok(false),
    };
    if method == "Page.frameRequestedNavigation" {
        match wait_for_start_in_session(
            client,
            session_id,
            &["Page.frameStartedLoading", "Page.navigatedWithinDocument"],
            std::time::Duration::from_secs(5),
            &in_main_frame,
        )
        .await
        {
            Ok((m, index)) => {
                method = m;
                start_index = index;
            }
            Err(e) if is_page_stall(&e) => return Err(e),
            Err(_) => return Ok(false),
        }
    }
    // A fragment change and a reload can both be buffered. The first match
    // is not the whole story: a later main-frame commit means a new document,
    // which the URL comparison alone would miss when the URL is unchanged.
    // A start can also follow the fragment in the buffer without a commit
    // there yet; that reload is still loading, so its start keeps the wait
    // alive instead of ending it on the same-document match.
    let committed =
        main_frame_committed_from(&client.events, session_id, &main_frame_id, start_index);
    // The matched event can be a fragment change while a reload's start is
    // still buffered behind it. That start — not the fragment's index — is the
    // load-completion boundary: a load before it belongs to the old document.
    let buffered_start = main_frame_start_index(&client.events, session_id, &main_frame_id);
    let started_loading = method == "Page.frameStartedLoading" || buffered_start.is_some();
    if !started_loading && !committed {
        return Ok(false);
    }

    if started_loading {
        let boundary = buffered_start.map_or(start_index, |idx| idx.max(start_index));
        // `Page.loadEventFired` carries no frame ID. One buffered before this
        // start belongs to the previous document; one after it belongs to the
        // navigation being waited on, even if it arrived before the frame-tree
        // reply. The same applies to a main-frame `frameStoppedLoading` and an
        // earlier document's `Page.frameNavigated`.
        drop_loads_before_start(&mut client.events, session_id, &main_frame_id, boundary);
    } else {
        // Same-document match with a buffered commit at or after `start_index`:
        // drop any earlier stale commit so the final check stays bounded too.
        drop_loads_before_start(&mut client.events, session_id, &main_frame_id, start_index);
    }

    // A full navigation started on the main frame, so wait for it to finish
    // loading. A transport failure here is reported; an ordinary timeout just
    // leaves the commit check below to decide.
    wait_for_load_in_session(client, session_id, &main_frame_id).await?;
    // Loading can stop without a new document (a download, a 204 reply).
    Ok(main_frame_committed(
        &client.events,
        session_id,
        &main_frame_id,
    ))
}

/// Position of this page's most recent main-frame loading start in the buffer.
/// A reload can queue a same-document event before its start, so the start may
/// still be buffered when the first event match points at the fragment change.
/// Its position, not the fragment's, bounds the load wait.
fn main_frame_start_index(
    events: &std::collections::VecDeque<serde_json::Value>,
    session_id: &str,
    main_frame_id: &str,
) -> Option<usize> {
    events.iter().rposition(|e| {
        e["method"] == "Page.frameStartedLoading"
            && e["sessionId"].as_str() == Some(session_id)
            && e["params"]["frameId"].as_str() == Some(main_frame_id)
    })
}

/// Whether `event` is a main-frame document commit on `session_id`.
fn is_main_frame_commit(event: &serde_json::Value, session_id: &str, main_frame_id: &str) -> bool {
    event["method"] == "Page.frameNavigated"
        && event["sessionId"].as_str() == Some(session_id)
        && event["params"]["frame"]["id"].as_str() == Some(main_frame_id)
}

/// Whether a main-frame document commit is buffered at or after `from`.
fn main_frame_committed_from(
    events: &std::collections::VecDeque<serde_json::Value>,
    session_id: &str,
    main_frame_id: &str,
    from: usize,
) -> bool {
    events
        .iter()
        .skip(from)
        .any(|e| is_main_frame_commit(e, session_id, main_frame_id))
}

/// Whether a main-frame document commit is already buffered for this page.
fn main_frame_committed(
    events: &std::collections::VecDeque<serde_json::Value>,
    session_id: &str,
    main_frame_id: &str,
) -> bool {
    main_frame_committed_from(events, session_id, main_frame_id, 0)
}

/// IDs of the open tabs, to tell afterwards which ones an action opened.
async fn page_ids(client: &mut CdpClient) -> Result<std::collections::HashSet<String>> {
    Ok(client
        .get_page_targets()
        .await?
        .into_iter()
        .map(|t| t.target_id)
        .collect())
}

/// The inventory is only for notes: an ordinary failure must not stop an
/// action that was about to run. A lost connection is different — the daemon
/// has to retire that socket. `None` means no snapshot, not an empty page set
/// (which would mark every existing tab as new).
async fn page_ids_before(
    client: &mut CdpClient,
) -> Result<Option<std::collections::HashSet<String>>> {
    match page_ids(client).await {
        Ok(ids) => Ok(Some(ids)),
        Err(e) if e.downcast_ref::<crate::cdp::ConnectionLost>().is_some() => {
            Err(e.context("Could not list the open tabs before the input"))
        }
        Err(_) => Ok(None),
    }
}

/// One stderr note per tab that appeared since `before`, so the caller learns
/// its name instead of carrying on in the old tab.
async fn opened_pages(
    client: &mut CdpClient,
    session_id: &str,
    before: Option<&std::collections::HashSet<String>>,
) -> Result<Vec<String>> {
    let Some(before) = before else {
        return Ok(Vec::new());
    };
    // The action already ran, so a lost connection is not an optional note:
    // the daemon has to retire the dead socket. An ordinary query failure
    // still just leaves the note out.
    let lost = |e: anyhow::Error| {
        Err(e).context("The input ran, but checking the tabs it opened lost the browser connection")
    };
    let targets = match client.send("Target.getTargets", json!({})).await {
        Ok(targets) => targets,
        Err(e) if e.downcast_ref::<crate::cdp::ConnectionLost>().is_some() => return lost(e),
        Err(_) => return Ok(Vec::new()),
    };
    let infos = targets["targetInfos"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let requested = action_requested_new_tab_urls(&client.events, session_id);
    let notes = new_tab_notes(infos, before, None, &requested);
    if notes.is_empty() {
        return Ok(notes);
    }
    // Which tab acted, asked only once there is a new one to place.
    let own = match client
        .send_to_target(session_id, "Target.getTargetInfo", json!({}))
        .await
    {
        Ok(info) => Some(info),
        Err(e) if e.downcast_ref::<crate::cdp::ConnectionLost>().is_some() => return lost(e),
        Err(_) => None,
    };
    let own_id = own
        .as_ref()
        .and_then(|info| info["targetInfo"]["targetId"].as_str());
    Ok(new_tab_notes(infos, before, own_id, &requested))
}

/// URLs of the new-tab navigation requests this page's frame made during the
/// action. A timer on the page can open a popup that also names the acting tab
/// as opener. A request only ties creation to the action for the tab it
/// navigated, which is identified by URL; a tab created without one (or with a
/// URL that no request names) keeps the neutral label.
fn action_requested_new_tab_urls(
    events: &std::collections::VecDeque<serde_json::Value>,
    session_id: &str,
) -> Vec<String> {
    events
        .iter()
        .filter(|e| {
            e["sessionId"].as_str() == Some(session_id)
                && e["method"] == "Page.frameRequestedNavigation"
                && matches!(
                    e["params"]["disposition"].as_str(),
                    Some("newWindow" | "newForegroundTab" | "newBackgroundTab")
                )
        })
        .filter_map(|e| e["params"]["url"].as_str().map(str::to_string))
        .collect()
}

/// Notes for the page targets in `infos` (`Target.getTargets`) missing from
/// `before`. Chrome names the opener of a tab even through `noopener`, but a
/// timer on the acting page can open one too. `[opened: …]` needs the opener,
/// one request for that URL and one new tab at it: two tabs from the same
/// opener must not both be credited to a single request. Everything else,
/// such as a tab a person opened meanwhile, is only `[new tab: …]`.
fn new_tab_notes(
    infos: &[serde_json::Value],
    before: &std::collections::HashSet<String>,
    acting: Option<&str>,
    requested_urls: &[String],
) -> Vec<String> {
    let new_tabs: Vec<_> = infos
        .iter()
        .filter(|t| t["type"] == "page")
        .filter(|t| {
            t["targetId"]
                .as_str()
                .is_some_and(|id| !before.contains(id))
        })
        .collect();
    new_tabs
        .iter()
        .filter_map(|t| {
            let id = t["targetId"].as_str()?;
            let url = t["url"].as_str().unwrap_or_default();
            // One request can place one tab. Two tabs at the same URL, or two
            // matching requests, leave the association ambiguous.
            let credited = requested_urls.iter().filter(|u| u.as_str() == url).count() == 1
                && new_tabs
                    .iter()
                    .filter(|other| other["url"].as_str().unwrap_or_default() == url)
                    .count()
                    == 1
                && t["openerId"].as_str().is_some_and(|o| Some(o) == acting);
            let label = if credited { "opened" } else { "new tab" };
            Some(format!(
                "[{label}: {} {url}]",
                crate::friendly::to_friendly(id)
            ))
        })
        .collect()
}

/// How many times to follow a selector that keeps shifting under the pointer.
const MAX_HIT_MOVES: usize = 3;

/// One recheck while settling a selector's hit point. Only `Stable` may be
/// pressed: a point confirmed before the last move may now hit something that
/// move uncovered.
#[derive(Debug, PartialEq)]
enum HitRecheck {
    Stable,
    Follow((f64, f64)),
    Unsettled,
}

/// Decide from a recheck whether the point is settled, needs another move, or
/// has exhausted the retry limit.
fn hit_recheck(current: (f64, f64), reported: (f64, f64), attempts_left: usize) -> HitRecheck {
    if reported == current {
        HitRecheck::Stable
    } else if attempts_left > 0 {
        HitRecheck::Follow(reported)
    } else {
        HitRecheck::Unsettled
    }
}

/// Click at absolute page coordinates (x, y). An explicit coordinate action:
/// no selector hit test or recheck; the caller owns the coordinates.
pub async fn click_at(
    client: &mut CdpClient,
    session_id: &str,
    x: f64,
    y: f64,
    button: MouseButton,
) -> Result<CommandResult> {
    let pages_before = page_ids_before(client).await?;
    click_point(client, session_id, x, y, None, None, pages_before, button).await
}

/// Dispatch a click at `x, y`. With a selector, moving the pointer can change
/// layout (`:hover`), so re-resolve the hit before pressing and follow the
/// element if it moved.
#[allow(clippy::too_many_arguments)]
async fn click_point(
    client: &mut CdpClient,
    session_id: &str,
    mut x: f64,
    mut y: f64,
    initial_url: Option<String>,
    selector: Option<&str>,
    pages_before: Option<std::collections::HashSet<String>>,
    button: MouseButton,
) -> Result<CommandResult> {
    let initial_url = match initial_url {
        Some(url) => url,
        None => client.current_url(session_id).await?,
    };
    // Everything Chrome sent before that reply has been read by now, so what
    // gets buffered from here on came after the action began.
    client.clear_events();
    let moved = |e| {
        before_action(
            e,
            "Moving the pointer there opened a dialog, so the click was not sent",
        )
    };
    move_mouse(client, session_id, x, y).await.map_err(moved)?;
    if let Some(selector) = selector {
        let mut attempts = MAX_HIT_MOVES;
        loop {
            let (new_x, new_y) = get_element_center(client, session_id, selector, true)
                .await
                .map_err(moved)?;
            match hit_recheck((x, y), (new_x, new_y), attempts) {
                HitRecheck::Stable => break,
                HitRecheck::Follow((nx, ny)) => {
                    x = nx;
                    y = ny;
                    move_mouse(client, session_id, x, y).await.map_err(moved)?;
                    attempts -= 1;
                }
                HitRecheck::Unsettled => bail!(
                    "The element kept moving under the pointer, so no click was sent: {selector}"
                ),
            }
        }
    }
    // The press starts the click: the page may act on it, as on a person's.
    client.input_sent = true;
    press_mouse(client, session_id, (x, y), button, true)
        .await
        // A dialog from the press handler means `mouseReleased` was never
        // sent: the click did not finish, though the press may have acted.
        .map_err(|e| mark_press_only_dialog(e, x, y))?;
    press_mouse(client, session_id, (x, y), button, false).await?;

    let new_document =
        navigation_after_input(wait_for_navigation(client, session_id).await, "click")?;

    let new_url = client.current_url(session_id).await?;
    let mut result = CommandResult::output(format!("{} at ({x}, {y})", button.clicked()))
        .with_navigation(new_url, initial_url, new_document);
    result.notes = opened_pages(client, session_id, pages_before.as_ref()).await?;
    Ok(result)
}

/// Hover over an element identified by CSS selector.
pub async fn hover(
    client: &mut CdpClient,
    session_id: &str,
    selector: &str,
) -> Result<CommandResult> {
    let initial_url = client.current_url(session_id).await?;
    let (x, y) = get_element_center(client, session_id, selector, false).await?;
    // Here moving the pointer is the action.
    client.input_sent = true;
    move_mouse(client, session_id, x, y).await?;
    let new_url = client.current_url(session_id).await?;
    Ok(CommandResult::output(format!("Hovered: {selector}"))
        .with_navigated_to_if_changed(new_url, initial_url))
}

/// Fill an input field identified by CSS selector with the given value.
///
/// On a file input, `value` names a local file instead, resolved against
/// `cwd`, the CLI's working directory (`None` if it couldn't be read).
pub async fn fill(
    client: &mut CdpClient,
    session_id: &str,
    selector: &str,
    value: &str,
    cwd: Option<&str>,
) -> Result<CommandResult> {
    let initial_url = client.current_url(session_id).await?;
    let escaped_sel = serde_json::to_string(selector)?;
    // Escape value for safely injecting into JS
    let escaped_val = serde_json::to_string(value)?;

    // What the element is, and for a select which option matches. This check
    // changes nothing: a dialog that blocks it was not opened by the fill, so
    // it must fail the command rather than count as one. The evaluation that
    // fills repeats it, because the page can change the element in between.
    let classify = format!(
        r#"const el = document.querySelector({escaped_sel});
            const tagName = el ? el.tagName.toLowerCase() : '';
            const type = el && el.type ? el.type.toLowerCase() : '';
            const option = tagName === 'select'
                ? [...el.options].find(o => o.value === {escaped_val} || o.text === {escaped_val})
                : undefined;
            const kind = !el ? 'not_found'
                : tagName === 'select' ? (option ? 'select' : 'option_not_found')
                : tagName === 'input' && (type === 'checkbox' || type === 'radio') ? 'checkbox'
                : tagName === 'textarea' ? 'textarea'
                : type === 'file' ? 'file_input'
                : 'text';"#
    );
    let check_expr = format!("(() => {{ {classify} return kind; }})()");
    let result = client
        .send_to_target(
            session_id,
            "Runtime.evaluate",
            json!({"expression": check_expr, "returnByValue": true}),
        )
        .await?;
    if let Some(exception) = result.get("exceptionDetails") {
        let desc = crate::remote_object::describe_exception(exception);
        bail!("JavaScript error during fill handling: {desc}");
    }

    let kind = result["result"]["value"].as_str().unwrap_or("error");
    match kind {
        "not_found" | "option_not_found" => return Err(fill_refusal(kind, selector, value)),
        "select" | "checkbox" | "textarea" => {
            // This evaluate is the fill: it sets the value and fires input and
            // change, so a dialog from their handlers means it worked.
            client.input_sent = true;
            let expected = serde_json::to_string(kind)?;
            let fill_expr = format!(
                r#"(() => {{
                    {classify}
                    if (kind !== {expected}) return kind;
                    if (kind === 'select') {{
                        el.value = option.value;
                    }} else if (kind === 'checkbox') {{
                        const isTrue = {escaped_val}.toLowerCase() === 'true';
                        if (el.checked === isTrue) return 'filled';
                        el.checked = isTrue;
                    }} else {{
                        el.value = {escaped_val};
                    }}
                    el.dispatchEvent(new Event('input', {{bubbles: true}}));
                    el.dispatchEvent(new Event('change', {{bubbles: true}}));
                    return 'filled';
                }})()"#
            );
            let result = client
                .send_to_target(
                    session_id,
                    "Runtime.evaluate",
                    json!({"expression": fill_expr, "returnByValue": true}),
                )
                .await?;
            if let Some(exception) = result.get("exceptionDetails") {
                let desc = crate::remote_object::describe_exception(exception);
                bail!("JavaScript error during fill handling: {desc}");
            }
            match result["result"]["value"].as_str().unwrap_or("error") {
                "filled" => {}
                refused => return Err(fill_refusal(refused, selector, value)),
            }
            let new_url = client.current_url(session_id).await?;
            return Ok(
                CommandResult::output(format!("Filled '{selector}' with: {value}"))
                    .with_navigated_to_if_changed(new_url, initial_url),
            );
        }
        "file_input" => {
            return set_file(client, session_id, selector, value, cwd, initial_url).await;
        }
        // Contenteditable and other text-like elements, typed into below.
        _ => {}
    }

    // Focusing and clearing the field only get it ready: a dialog a focus or
    // input handler opens means the value was never entered. The check is
    // repeated first, as for the kinds above: typing into what has become a
    // select would report a fill that set nothing.
    let prepare_expr = format!(
        r#"(() => {{
            {classify}
            if (kind !== 'text') return kind;
            el.focus();
            el.value = '';
            el.dispatchEvent(new Event('input', {{bubbles: true}}));
            return 'ready';
        }})()"#
    );
    let result = client
        .send_to_target(
            session_id,
            "Runtime.evaluate",
            json!({"expression": prepare_expr, "returnByValue": true}),
        )
        .await
        .map_err(|e| {
            before_action(
                e,
                "Focusing or clearing the field opened a dialog, so the value was not entered",
            )
        })?;
    if let Some(exception) = result.get("exceptionDetails") {
        let desc = crate::remote_object::describe_exception(exception);
        bail!("JavaScript error during fill handling: {desc}");
    }
    match result["result"]["value"].as_str().unwrap_or("error") {
        "ready" => {}
        refused => return Err(fill_refusal(refused, selector, value)),
    }

    client.input_sent = true;
    client
        .send_to_target(session_id, "Input.insertText", json!({"text": value}))
        .await?;

    let change_expr = format!(
        r#"(() => {{
            const el = document.querySelector({escaped_sel});
            if (el) {{
                el.dispatchEvent(new Event('input', {{bubbles: true}}));
                el.dispatchEvent(new Event('change', {{bubbles: true}}));
            }}
        }})()"#
    );
    client
        .send_to_target(
            session_id,
            "Runtime.evaluate",
            json!({"expression": change_expr, "returnByValue": true}),
        )
        .await?;

    let new_url = client.current_url(session_id).await?;
    Ok(
        CommandResult::output(format!("Filled '{selector}' with: {value}"))
            .with_navigated_to_if_changed(new_url, initial_url),
    )
}

/// What a file input holds when read back after its file was set.
enum ReadBack {
    /// A file, as the page sees it.
    File {
        name: String,
        size: u64,
        mime: String,
    },
    /// Nothing: the page emptied the input after Chrome fired `change`.
    Cleared,
    /// Unknown, because the read failed, for example when the page navigated.
    Unread(String),
}

/// A failed `DOM.setFileInputFiles` may have set the file before the reply was
/// lost. Keep `ConnectionLost` and `PageUnresponsive` typed so the daemon
/// retires the connection or stops on the stalled page, and tell the caller
/// the file may already be set; a dialog means the file is set, and an
/// ordinary refusal is just an error.
fn set_file_error(selector: &str, e: anyhow::Error) -> anyhow::Error {
    if e.downcast_ref::<crate::cdp::DialogOpen>().is_some() {
        return e;
    }
    if e.downcast_ref::<crate::cdp::ConnectionLost>().is_some() {
        return e.context(format!(
            "Can't set the file on '{selector}': the connection was lost, so the file may already be set"
        ));
    }
    if e.downcast_ref::<crate::cdp::PageUnresponsive>().is_some() {
        return e.context(format!(
            "Can't set the file on '{selector}': the page stopped answering, so the file may already be set"
        ));
    }
    anyhow!("Can't set the file on '{selector}': {e}")
}

/// A stalled renderer must not be asked to release the handle: that would
/// spend another full-budget page call on a page that already stopped
/// answering. Cleanup is deferred until the renderer answers again or the
/// session ends.
fn should_release_file_handle(set: &Result<serde_json::Value>) -> bool {
    !set.as_ref().err().is_some_and(is_page_stall)
}

/// Give the file `value` names to the file input `selector` matched.
///
/// Chrome opens the file itself, so there is no size cap and the bytes never
/// pass through the CLI, the daemon or page JavaScript, which can't read the disk.
async fn set_file(
    client: &mut CdpClient,
    session_id: &str,
    selector: &str,
    value: &str,
    cwd: Option<&str>,
    initial_url: String,
) -> Result<CommandResult> {
    let (path, size_on_disk) = upload_file(value, cwd)?;

    let escaped_sel = serde_json::to_string(selector)?;
    let handle = client
        .send_to_target(
            session_id,
            "Runtime.evaluate",
            json!({"expression": format!("document.querySelector({escaped_sel})")}),
        )
        .await?;
    // `fill`'s check just found the element, but a page script may have removed it since.
    let object_id = handle["result"]["objectId"]
        .as_str()
        .ok_or_else(|| anyhow!("Element not found: {selector}"))?
        .to_string();

    // Chrome fires `input` and `change` on the element itself. Dispatching them
    // again could make an upload widget start the upload twice. Chrome sets
    // the file before firing them, so a dialog their handlers open means the
    // file is set.
    client.input_sent = true;
    let set = client
        .send_to_target(
            session_id,
            "DOM.setFileInputFiles",
            json!({"files": [&path], "objectId": object_id}),
        )
        .await;
    let release_handle = should_release_file_handle(&set);
    let read_back = match set {
        Ok(_) => Ok(read_back_file(client, session_id, &object_id).await),
        Err(e) => Err(set_file_error(selector, e)),
    };
    // The daemon's session outlives this command, so an unreleased handle would
    // keep the element alive until the page navigates. Send the release
    // fire-and-forget: a change handler's dialog blocks a normal page call
    // before it is written, leaving the handle behind long after the dialog
    // closes. Chrome applies the write once the page answers again.
    if release_handle {
        let _ = client
            .send_raw_no_wait(
                Some(session_id),
                "Runtime.releaseObject",
                json!({"objectId": object_id}),
            )
            .await;
    }
    let read_back = read_back?;

    // From here nothing may fail the command: the file is set and Chrome has
    // fired `change`, so an error would invite a retry, and a retry would start
    // a second upload. A URL that can't be read reports no navigation.
    let report = CommandResult::output(file_set_report(selector, &read_back, &path, size_on_disk));
    Ok(match client.current_url(session_id).await {
        Ok(new_url) => report.with_navigated_to_if_changed(new_url, initial_url),
        Err(_) => report,
    })
}

/// The file to give a file input, as an absolute path, and its size on disk.
/// A relative `value` resolves against `cwd`, the CLI's working directory,
/// because the daemon keeps its own. The file is checked before Chrome sees it,
/// so a bad path fails with a message that names it.
fn upload_file(value: &str, cwd: Option<&str>) -> Result<(String, u64)> {
    let path = if std::path::Path::new(value).is_absolute() {
        value.to_string()
    } else {
        let cwd = cwd.ok_or_else(|| {
            anyhow!(
                "Can't resolve {value}: the CLI's working directory is unavailable; pass an absolute path"
            )
        })?;
        std::path::Path::new(cwd)
            .join(value)
            .to_string_lossy()
            .into_owned()
    };
    match std::fs::metadata(&path) {
        Ok(meta) if meta.is_file() => Ok((path, meta.len())),
        Ok(_) => bail!("Not a file: {path}"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!("File not found: {path}"),
        Err(e) => bail!("Can't access {path}: {e}"),
    }
}

/// What the input behind `object_id` holds now. A failed read is reported as
/// [`ReadBack::Unread`], never as an error, because the file is already set.
async fn read_back_file(client: &mut CdpClient, session_id: &str, object_id: &str) -> ReadBack {
    let result = match client
        .send_to_target(
            session_id,
            "Runtime.callFunctionOn",
            json!({
                "objectId": object_id,
                "functionDeclaration": "function () { const f = this.files[0]; return f && {name: f.name, size: f.size, type: f.type}; }",
                "returnByValue": true,
            }),
        )
        .await
    {
        Ok(result) => result,
        Err(e) => return ReadBack::Unread(e.to_string()),
    };
    if let Some(exception) = result.get("exceptionDetails") {
        let desc = crate::remote_object::describe_exception(exception);
        return ReadBack::Unread(desc.to_string());
    }
    let file = &result["result"]["value"];
    match (file["name"].as_str(), file["size"].as_u64()) {
        (Some(name), Some(size)) => ReadBack::File {
            name: name.to_string(),
            size,
            mime: file["type"].as_str().unwrap_or_default().to_string(),
        },
        // `undefined` comes back without a value: the input is empty.
        _ if file.is_null() => ReadBack::Cleared,
        _ => ReadBack::Unread(format!("unexpected value {file}")),
    }
}

/// `fill`'s report on a file input. It describes what the page now holds, read
/// back from `files`, rather than echoing the argument.
fn file_set_report(selector: &str, read_back: &ReadBack, path: &str, size_on_disk: u64) -> String {
    // With no file to describe from the page, name the one given, with its size on disk.
    let given = || {
        let name = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(path);
        format!(
            "Set file on '{selector}': {name} ({})",
            format_size(size_on_disk)
        )
    };
    let (name, size, mime) = match read_back {
        ReadBack::File { name, size, mime } => (name, *size, mime),
        // Upload widgets often empty the input once they have read the file.
        ReadBack::Cleared => return format!("{}; the page has since cleared the input", given()),
        ReadBack::Unread(reason) => {
            return format!(
                "{}; couldn't read back what the input holds: {reason}",
                given()
            )
        }
    };
    let details = if mime.is_empty() {
        format_size(size)
    } else {
        format!("{}, {mime}", format_size(size))
    };
    let mut report = format!("Set file on '{selector}': {name} ({details})");
    if size == 0 && size_on_disk > 0 {
        report.push_str(&format!(
            "\nChrome reports 0 bytes, but the file holds {}, so Chrome can't read it. On macOS, \
             give Chrome access to that folder in System Settings > Privacy & Security > \
             Files & Folders, or move the file out of Desktop, Documents and Downloads.",
            format_size(size_on_disk)
        ));
    }
    report
}

/// A byte count in decimal units: `5 B`, `5.3 MB`.
fn format_size(bytes: u64) -> String {
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64;
    for unit in ["kB", "MB", "GB"] {
        size /= 1000.0;
        // From 999.95 up, one decimal place would print "1000.0".
        if size < 999.95 {
            return format!("{size:.1} {unit}");
        }
    }
    format!("{:.1} TB", size / 1000.0)
}

/// Insert text at the current focus point, optionally pressing a submit key.
///
/// The daemon's own session survives the command, so its dialog can be handled
/// next. Direct callers use [`type_text_with_dialog_next`] to say theirs cannot.
pub async fn type_text(
    client: &mut CdpClient,
    session_id: &str,
    text: &str,
    submit_key: Option<&str>,
) -> Result<CommandResult> {
    type_text_with_dialog_next(
        client,
        session_id,
        text,
        submit_key,
        crate::commands::executor::HANDLE_DIALOG_NEXT,
    )
    .await
}

/// `type_text` with the recovery guidance for the mode running the command.
/// A dialog that interrupted the URL readback still means the text went in, so
/// this returns success in every mode; only the instruction differs.
pub(crate) async fn type_text_with_dialog_next(
    client: &mut CdpClient,
    session_id: &str,
    text: &str,
    submit_key: Option<&str>,
    dialog_next: &str,
) -> Result<CommandResult> {
    // Checked before typing: a bad key found afterwards would leave the text
    // typed, and a retry would type it twice.
    let submit = submit_key.map(parse_key_spec).transpose()?;
    let initial_url = client.current_url(session_id).await?;
    client.input_sent = true;
    client
        .send_to_target(session_id, "Input.insertText", json!({"text": text}))
        .await
        .map_err(|e| {
            before_action(
                e,
                "A dialog opened while the text was inserted, so the submit key was not sent",
            )
        })?;

    let mut new_document = false;
    if let Some(spec) = &submit {
        // Only navigations from the key press count.
        client.clear_events();
        dispatch_key(client, session_id, spec)
            .await
            .map_err(mark_submit_key_dialog)?;
        new_document = navigation_after_input(
            wait_for_navigation(client, session_id).await,
            "text and submit key",
        )?;
    }

    let new_url = match client.current_url(session_id).await {
        Ok(url) => url,
        Err(e) if e.downcast_ref::<crate::cdp::DialogOpen>().is_some() => {
            // The insertion (and the submit key, if any) succeeded; only the
            // URL readback was interrupted.
            let dialog = e.downcast_ref::<crate::cdp::DialogOpen>().unwrap();
            return Ok(readback_dialog_result(
                text,
                submit_key,
                dialog,
                dialog_next,
            ));
        }
        Err(e) => return Err(e),
    };
    Ok(CommandResult::output(format!(
        "Typed: {text}{}",
        submit_key.map(|k| format!(" + {k}")).unwrap_or_default()
    ))
    .with_navigation(new_url, initial_url, new_document))
}

/// Press a key or key combination (e.g. "Enter", "Ctrl+A").
pub async fn press_key(
    client: &mut CdpClient,
    session_id: &str,
    key: &str,
) -> Result<CommandResult> {
    let spec = parse_key_spec(key)?;
    let initial_url = client.current_url(session_id).await?;
    let pages_before = page_ids_before(client).await?;
    // Everything Chrome sent before that reply has been read by now, so what
    // gets buffered from here on came after the key press.
    client.clear_events();
    dispatch_key(client, session_id, &spec).await?;
    let new_document =
        navigation_after_input(wait_for_navigation(client, session_id).await, "key press")?;

    let new_url = client.current_url(session_id).await?;
    let mut result = CommandResult::output(format!("Pressed: {key}")).with_navigation(
        new_url,
        initial_url,
        new_document,
    );
    result.notes = opened_pages(client, session_id, pages_before.as_ref()).await?;
    Ok(result)
}

/// A parsed key or key combination, ready for `Input.dispatchKeyEvent`.
#[derive(Debug, PartialEq)]
struct KeySpec {
    key: String,
    code: String,
    key_code: i32,
    modifiers: i32,
    /// What the key types, for printable keys pressed without Ctrl, Alt or
    /// Meta; Chrome inserts nothing for a key event without it.
    text: Option<String>,
}

const ALT: i32 = 1;
const CTRL: i32 = 2;
const META: i32 = 4;
const SHIFT: i32 = 8;

/// Parse `Enter`, `Ctrl+S`, `Shift+Tab`, `a`, `F5`, `Ctrl++`.
///
/// Unknown names are errors rather than events with an empty key code, which
/// the page ignored while the command reported success.
fn parse_key_spec(spec: &str) -> Result<KeySpec> {
    let (mods, main) = if spec == "+" {
        ("", "+")
    } else if let Some(mods) = spec.strip_suffix("++") {
        (mods, "+")
    } else {
        spec.rsplit_once('+').unwrap_or(("", spec))
    };
    if main.is_empty() {
        bail!("No key after the modifiers in '{spec}' (e.g. Ctrl+A)");
    }

    let mut modifiers = 0;
    for part in mods
        .split('+')
        .filter(|p| !mods.is_empty() || !p.is_empty())
    {
        modifiers |= match part.to_lowercase().as_str() {
            "alt" | "option" => ALT,
            "ctrl" | "control" => CTRL,
            "meta" | "cmd" | "command" => META,
            "shift" => SHIFT,
            _ => bail!("Unknown modifier '{part}' in '{spec}'. Use Alt, Ctrl, Meta or Shift."),
        };
    }

    let (key, code, key_code) = match named_key(main) {
        Some(named) => named,
        None => match single_char_key(main, modifiers) {
            Some(k) => k,
            None => bail!(
                "Unknown key '{main}' in '{spec}'. Use a key name (Enter, Tab, Escape, \
                 Backspace, Delete, Space, ArrowUp, Home, PageDown, Insert, F1-F12) or a single \
                 character."
            ),
        },
    };
    let printable = key.chars().count() == 1;
    let text = (printable && modifiers & (CTRL | ALT | META) == 0).then(|| key.clone());
    Ok(KeySpec {
        key,
        code,
        key_code,
        modifiers,
        text,
    })
}

fn named_key(name: &str) -> Option<(String, String, i32)> {
    let (key, code, key_code) = match name.to_lowercase().as_str() {
        "enter" | "return" => ("Enter", "Enter", 13),
        "tab" => ("Tab", "Tab", 9),
        "escape" | "esc" => ("Escape", "Escape", 27),
        "backspace" => ("Backspace", "Backspace", 8),
        "delete" | "del" => ("Delete", "Delete", 46),
        "insert" => ("Insert", "Insert", 45),
        "space" => (" ", "Space", 32),
        "arrowup" | "up" => ("ArrowUp", "ArrowUp", 38),
        "arrowdown" | "down" => ("ArrowDown", "ArrowDown", 40),
        "arrowleft" | "left" => ("ArrowLeft", "ArrowLeft", 37),
        "arrowright" | "right" => ("ArrowRight", "ArrowRight", 39),
        "home" => ("Home", "Home", 36),
        "end" => ("End", "End", 35),
        "pageup" => ("PageUp", "PageUp", 33),
        "pagedown" => ("PageDown", "PageDown", 34),
        lower => {
            let n: i32 = lower.strip_prefix('f')?.parse().ok()?;
            if !(1..=12).contains(&n) {
                return None;
            }
            let f = format!("F{n}");
            return Some((f.clone(), f, 111 + n));
        }
    };
    Some((key.to_string(), code.to_string(), key_code))
}

/// Letters, digits and US-layout punctuation, with the code and Windows key
/// code Chrome expects for each.
fn single_char_key(s: &str, modifiers: i32) -> Option<(String, String, i32)> {
    let mut chars = s.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    let shift = modifiers & SHIFT != 0;
    if c.is_ascii_alphabetic() {
        let upper = c.to_ascii_uppercase();
        // Chrome hands the page this key as given, and a keyboard gives a
        // shortcut's letter in lowercase unless Shift is held: pages check
        // `e.ctrlKey && e.key === 'a'`. A bare letter types as written.
        let key = if shift {
            upper
        } else if modifiers & (CTRL | ALT | META) != 0 {
            c.to_ascii_lowercase()
        } else {
            c
        };
        return Some((key.to_string(), format!("Key{upper}"), upper as i32));
    }
    // Shift+1 types "!" on a US layout, and the page reads that as the key.
    const UNSHIFTED: &str = "1234567890-=,./;'[]\\`";
    const SHIFTED: &str = "!@#$%^&*()_+<>?:\"{}|~";
    let c = match UNSHIFTED.find(c) {
        Some(i) if shift => SHIFTED.as_bytes()[i] as char,
        _ => c,
    };
    if c.is_ascii_digit() {
        return Some((c.to_string(), format!("Digit{c}"), c as i32));
    }
    let (code, key_code) = match c {
        ' ' => ("Space", 32),
        '-' | '_' => ("Minus", 189),
        '=' | '+' => ("Equal", 187),
        ',' | '<' => ("Comma", 188),
        '.' | '>' => ("Period", 190),
        '/' | '?' => ("Slash", 191),
        ';' | ':' => ("Semicolon", 186),
        '\'' | '"' => ("Quote", 222),
        '[' | '{' => ("BracketLeft", 219),
        ']' | '}' => ("BracketRight", 221),
        '\\' | '|' => ("Backslash", 220),
        '`' | '~' => ("Backquote", 192),
        ')' => ("Digit0", 48),
        '!' => ("Digit1", 49),
        '@' => ("Digit2", 50),
        '#' => ("Digit3", 51),
        '$' => ("Digit4", 52),
        '%' => ("Digit5", 53),
        '^' => ("Digit6", 54),
        '&' => ("Digit7", 55),
        '*' => ("Digit8", 56),
        '(' => ("Digit9", 57),
        _ => return None,
    };
    Some((c.to_string(), code.to_string(), key_code))
}

async fn dispatch_key(client: &mut CdpClient, session_id: &str, spec: &KeySpec) -> Result<()> {
    client.input_sent = true;
    let mut down = json!({
        "type": "keyDown",
        "key": spec.key,
        "code": spec.code,
        "windowsVirtualKeyCode": spec.key_code,
        "modifiers": spec.modifiers,
    });
    if let Some(text) = &spec.text {
        down["text"] = json!(text);
    }
    client
        .send_to_target(session_id, "Input.dispatchKeyEvent", down)
        .await?;
    // keyDown reached the page. The keyUp is a separate call: a dialog the
    // keyDown opened can be queued before it, and the pre-write guard then
    // clears input_sent. The key was still delivered, so keep the flag.
    client.input_sent = true;
    let up = client
        .send_to_target(
            session_id,
            "Input.dispatchKeyEvent",
            json!({
                "type": "keyUp",
                "key": spec.key,
                "code": spec.code,
                "windowsVirtualKeyCode": spec.key_code,
                "modifiers": spec.modifiers,
            }),
        )
        .await;
    if up.is_err() {
        client.input_sent = true;
    }
    up?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The action has already run, so a typed failure from the follow-up page
    /// call must be reported with that context instead of spending another
    /// full page-call budget on `current_url`.
    #[test]
    fn a_stalled_navigation_check_after_an_input_is_propagated() {
        let stalled = navigation_after_input(
            Err(anyhow::anyhow!(crate::cdp::PageUnresponsive(
                "no answer".into()
            ))),
            "click",
        );
        let err = stalled.unwrap_err();
        assert!(err.downcast_ref::<crate::cdp::PageUnresponsive>().is_some());
        assert!(err.to_string().contains("click already ran"));

        let lost = navigation_after_input(
            Err(anyhow::anyhow!(crate::cdp::ConnectionLost("closed".into()))),
            "key press",
        );
        let err = lost.unwrap_err();
        assert!(err.downcast_ref::<crate::cdp::ConnectionLost>().is_some());
        assert!(err.to_string().contains("key press already ran"));

        assert!(navigation_after_input(Ok(true), "click").unwrap());
        assert!(!navigation_after_input(Ok(false), "click").unwrap());
        // A plain no-event timeout is still an ordinary miss.
        assert!(!navigation_after_input(
            Err(anyhow::anyhow!("Timeout waiting for any event")),
            "click"
        )
        .unwrap());
    }

    /// Only the acting session's load event may complete the navigation wait.
    #[test]
    fn load_completion_is_scoped_to_the_acting_session() {
        let load = |session, method: &str, frame| {
            serde_json::json!({"sessionId": session, "method": method,
                "params": {"frameId": frame}})
        };
        assert!(load_completion_matches(
            &load("s2", "Page.loadEventFired", "OTHER"),
            "s2",
            "MAIN"
        ));
        assert!(load_completion_matches(
            &load("s2", "Page.frameStoppedLoading", "MAIN"),
            "s2",
            "MAIN"
        ));
        // The stale session's event cannot end this wait.
        assert!(!load_completion_matches(
            &load("s1", "Page.loadEventFired", "MAIN"),
            "s2",
            "MAIN"
        ));
        // A different frame's stop is not this navigation's completion.
        assert!(!load_completion_matches(
            &load("s2", "Page.frameStoppedLoading", "OTHER"),
            "s2",
            "MAIN"
        ));
    }

    /// A stale session's start event must not end the navigation wait.
    #[test]
    fn navigation_start_is_scoped_to_the_acting_session() {
        let start = |session| {
            serde_json::json!({"sessionId": session, "method": "Page.frameStartedLoading",
                "params": {"frameId": "MAIN"}})
        };
        let in_main_frame = |m: &str, p: &serde_json::Value| {
            m == "Page.frameStartedLoading" && p["frameId"].as_str() == Some("MAIN")
        };
        let methods = ["Page.frameStartedLoading"];
        assert!(start_event_matches(
            &start("s2"),
            "s2",
            &methods,
            &in_main_frame
        ));
        assert!(!start_event_matches(
            &start("s1"),
            "s2",
            &methods,
            &in_main_frame
        ));
        let other_frame = serde_json::json!({"sessionId": "s2",
            "method": "Page.frameStartedLoading", "params": {"frameId": "CHILD"}});
        assert!(!start_event_matches(
            &other_frame,
            "s2",
            &methods,
            &in_main_frame
        ));
    }

    /// A load buffered after the start belongs to this navigation even though
    /// it arrived before the frame-tree reply.
    #[test]
    fn a_buffered_load_after_the_start_is_kept() {
        let load =
            |session| serde_json::json!({"sessionId": session, "method": "Page.loadEventFired"});
        let mut events = std::collections::VecDeque::from([
            load("s1"), // previous document
            serde_json::json!({"sessionId": "s1", "method": "Page.frameNavigated"}),
            load("s1"), // this navigation, buffered before getFrameTree replied
            load("s2"), // another session's load, ignored by the session-filtered wait
        ]);
        // The start was at index 1 before it was consumed.
        drop_loads_before_start(&mut events, "s1", "MAIN", 1);
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["method"], "Page.frameNavigated");
        assert_eq!(events[1]["method"], "Page.loadEventFired");
        assert_eq!(events[2]["sessionId"], "s2");
    }

    /// A dialog from mousePressed is marked so the report cannot claim a
    /// completed click; an ordinary failure is left alone.
    #[test]
    fn a_press_dialog_is_marked_for_the_report() {
        let dialog = anyhow::anyhow!(crate::cdp::DialogOpen {
            dialog_type: "confirm".into(),
            message: "Delete?".into(),
        });
        let marked = mark_press_only_dialog(dialog, 5.0, 10.0);
        let press = marked.downcast_ref::<PressOnlyDialog>().unwrap();
        assert_eq!((press.x, press.y), (5.0, 10.0));
        assert!(marked.downcast_ref::<crate::cdp::DialogOpen>().is_some());

        let plain = mark_press_only_dialog(anyhow::anyhow!("other failure"), 5.0, 10.0);
        assert!(plain.downcast_ref::<PressOnlyDialog>().is_none());
    }

    /// A lost connection keeps its type so the daemon retires the connection.
    #[test]
    fn a_lost_connection_while_setting_a_file_keeps_its_type() {
        let lost = set_file_error(
            "#f",
            anyhow::anyhow!(crate::cdp::ConnectionLost("closed".into())),
        );
        assert!(lost.downcast_ref::<crate::cdp::ConnectionLost>().is_some());
        assert!(lost.to_string().contains("may already be set"));
        let stalled = set_file_error(
            "#f",
            anyhow::anyhow!(crate::cdp::PageUnresponsive("no answer".into())),
        );
        assert!(stalled
            .downcast_ref::<crate::cdp::PageUnresponsive>()
            .is_some());
        assert!(stalled.to_string().contains("may already be set"));
        let refused = set_file_error("#f", anyhow::anyhow!("CDP error"));
        assert!(refused
            .downcast_ref::<crate::cdp::ConnectionLost>()
            .is_none());
        assert!(refused.to_string().contains("Can't set the file on '#f'"));
    }

    /// A stalled page is not spent another full-budget page call releasing the
    /// handle; a dialog, an ordinary refusal and success still release it.
    #[test]
    fn a_stalled_file_set_defers_the_handle_release() {
        let stalled: Result<serde_json::Value> = Err(anyhow::anyhow!(
            crate::cdp::PageUnresponsive("no answer".into())
        ));
        assert!(!should_release_file_handle(&stalled));
        let lost: Result<serde_json::Value> =
            Err(anyhow::anyhow!(crate::cdp::ConnectionLost("closed".into())));
        assert!(!should_release_file_handle(&lost));
        let dialog: Result<serde_json::Value> = Err(anyhow::anyhow!(crate::cdp::DialogOpen {
            dialog_type: "alert".into(),
            message: "changed".into(),
        }));
        assert!(should_release_file_handle(&dialog));
        let refused: Result<serde_json::Value> = Err(anyhow::anyhow!("CDP error"));
        assert!(should_release_file_handle(&refused));
        assert!(should_release_file_handle(&Ok(serde_json::json!({}))));
    }

    /// A dialog opened by the change handler is recorded before the file-set
    /// returns, so a normal release would be refused before it is written and
    /// the handle would outlive the dialog in the persistent session.
    #[tokio::test]
    async fn a_change_handler_dialog_still_writes_the_handle_release() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "hello").unwrap();
        let file = file.to_str().unwrap().to_string();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let browser = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let mut calls = Vec::new();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let call: serde_json::Value = serde_json::from_str(&text).unwrap();
                let method = call["method"].as_str().unwrap_or_default().to_string();
                calls.push(method.clone());
                match method.as_str() {
                    "Runtime.evaluate" => {
                        let reply = json!({"id": call["id"], "sessionId": call["sessionId"],
                            "result": {"result": {"type": "object", "objectId": "O1"}}});
                        if ws.send(Message::Text(reply.to_string())).await.is_err() {
                            break;
                        }
                    }
                    "DOM.setFileInputFiles" => {
                        let dialog = json!({"method": "Page.javascriptDialogOpening",
                            "sessionId": call["sessionId"],
                            "params": {"type": "alert", "message": "file changed"}});
                        if ws.send(Message::Text(dialog.to_string())).await.is_err() {
                            break;
                        }
                        // No reply: the page is paused until the dialog closes.
                    }
                    // The release is fire-and-forget; no reply is expected.
                    _ => {}
                }
            }
            calls
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}"), "Chrome")
            .await
            .unwrap();
        let error = match set_file(
            &mut client,
            "S1",
            "#f",
            &file,
            None,
            "https://a.test/".into(),
        )
        .await
        {
            Ok(_) => panic!("the dialog must fail the file set"),
            Err(e) => e,
        };
        assert!(
            error.downcast_ref::<crate::cdp::DialogOpen>().is_some(),
            "{error:#}"
        );
        drop(client);
        let calls = browser.await.unwrap();
        assert!(
            calls.iter().any(|m| m == "Runtime.releaseObject"),
            "the release must be written even with the dialog open: {calls:?}"
        );
    }

    /// A dialog after insertion belongs to the URL readback, not the insertion
    /// or the submit key.
    #[test]
    fn a_readback_dialog_does_not_claim_the_submit_key_was_skipped() {
        let dialog = crate::cdp::DialogOpen {
            dialog_type: "alert".into(),
            message: "later".into(),
        };
        let none = readback_dialog_result(
            "hi",
            None,
            &dialog,
            crate::commands::executor::HANDLE_DIALOG_NEXT,
        )
        .output;
        assert!(none.contains("text was inserted"));
        assert!(none.contains("URL check"));
        assert!(!none.contains("did not run"));
        assert!(!none.contains("before the submit key"));
        assert!(none.contains("run `evaluate --dialog-action"));

        let with_key = readback_dialog_result(
            "hi",
            Some("Enter"),
            &dialog,
            crate::commands::executor::HANDLE_DIALOG_NEXT,
        )
        .output;
        assert!(with_key.contains("text and submit key were already sent"));
        assert!(with_key.contains("URL check"));
        assert!(!with_key.contains("did not run"));
    }

    /// The readback is a success in every mode: the text already went in. Only
    /// the recovery instruction changes when the session ends with the command.
    #[test]
    fn a_readback_dialog_in_direct_mode_says_no_later_command_can_handle_it() {
        let dialog = crate::cdp::DialogOpen {
            dialog_type: "alert".into(),
            message: "later".into(),
        };
        let direct = readback_dialog_result(
            "hi",
            None,
            &dialog,
            crate::commands::executor::DIRECT_DIALOG_NEXT,
        )
        .output;
        assert!(direct.starts_with("Typed: hi,"));
        assert!(direct.contains("no later command can handle the dialog"));
        assert!(!direct.contains("--dialog-action"));
    }

    #[test]
    fn key_specs_parse_before_anything_is_sent() {
        let enter = parse_key_spec("Enter").unwrap();
        assert_eq!(
            (enter.key.as_str(), enter.code.as_str(), enter.key_code),
            ("Enter", "Enter", 13)
        );
        assert_eq!(enter.text, None);

        let save = parse_key_spec("Ctrl+S").unwrap();
        assert_eq!(
            (save.code.as_str(), save.key_code, save.modifiers),
            ("KeyS", 83, CTRL)
        );
        assert_eq!(save.text, None, "a shortcut types nothing");

        let shift_tab = parse_key_spec("shift+tab").unwrap();
        assert_eq!(
            (shift_tab.key.as_str(), shift_tab.modifiers),
            ("Tab", SHIFT)
        );

        let a = parse_key_spec("a").unwrap();
        assert_eq!(a.text.as_deref(), Some("a"));
        assert_eq!(parse_key_spec("Shift+a").unwrap().key, "A");
        assert_eq!(parse_key_spec("7").unwrap().code, "Digit7");
        assert_eq!(parse_key_spec("F12").unwrap().key_code, 123);
        let plus = parse_key_spec("Ctrl++").unwrap();
        assert_eq!((plus.key.as_str(), plus.modifiers), ("+", CTRL));
        assert_eq!(parse_key_spec("+").unwrap().code, "Equal");
        let bang = parse_key_spec("!").unwrap();
        assert_eq!(
            (bang.code.as_str(), bang.text.as_deref()),
            ("Digit1", Some("!"))
        );
        assert_eq!(parse_key_spec("(").unwrap().key_code, 57);

        let shift_1 = parse_key_spec("Shift+1").unwrap();
        assert_eq!(
            (
                shift_1.key.as_str(),
                shift_1.code.as_str(),
                shift_1.key_code,
                shift_1.text.as_deref(),
                shift_1.modifiers
            ),
            ("!", "Digit1", 49, Some("!"), SHIFT)
        );
        let shift_slash = parse_key_spec("Shift+/").unwrap();
        assert_eq!(
            (
                shift_slash.key.as_str(),
                shift_slash.code.as_str(),
                shift_slash.text.as_deref()
            ),
            ("?", "Slash", Some("?"))
        );
        assert_eq!(parse_key_spec("Shift+!").unwrap().key, "!");
        assert_eq!(parse_key_spec("Ctrl+Shift+=").unwrap().key, "+");
    }

    /// The letter of a shortcut reaches the page as a keyboard sends it.
    #[test]
    fn letter_shortcuts_send_the_key_a_keyboard_would() {
        for (spec, key, text) in [
            ("Ctrl+A", "a", None),
            ("ctrl+a", "a", None),
            ("Meta+V", "v", None),
            ("Alt+F", "f", None),
            ("Ctrl+Shift+A", "A", None),
            ("Ctrl+Shift+a", "A", None),
            ("Shift+a", "A", Some("A")),
            ("A", "A", Some("A")),
            ("a", "a", Some("a")),
        ] {
            let parsed = parse_key_spec(spec).unwrap();
            let expected_code = format!("Key{}", key.to_ascii_uppercase());
            assert_eq!(
                (
                    parsed.key.as_str(),
                    parsed.code.as_str(),
                    parsed.text.as_deref()
                ),
                (key, expected_code.as_str(), text),
                "{spec}"
            );
        }
    }

    #[test]
    fn bad_key_specs_are_errors() {
        for (spec, expected) in [
            ("Ener", "Unknown key 'Ener'"),
            ("Foo+Enter", "Unknown modifier 'Foo'"),
            ("Ctrl+", "No key after the modifiers"),
            ("F13", "Unknown key 'F13'"),
            ("é", "Unknown key"),
        ] {
            let err = parse_key_spec(spec).unwrap_err().to_string();
            assert!(err.contains(expected), "{spec}: {err}");
        }
    }

    #[test]
    fn test_upload_file_resolves_a_relative_value_against_the_cli_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.txt"), "world").unwrap();
        let cli_dir = dir.path().join("d");
        std::fs::create_dir(&cli_dir).unwrap();
        assert_eq!(
            upload_file("../b.txt", cli_dir.to_str()).unwrap(),
            (cli_dir.join("../b.txt").to_str().unwrap().to_string(), 5)
        );
    }

    #[test]
    fn test_upload_file_takes_an_absolute_value_as_given() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "hello").unwrap();
        let path = file.to_str().unwrap();
        // Even when the CLI's directory couldn't be read.
        assert_eq!(upload_file(path, None).unwrap(), (path.to_string(), 5));
    }

    #[test]
    fn test_upload_file_names_the_absolute_path_in_errors() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("d")).unwrap();
        let cli_dir = dir.path().to_str();
        let missing = dir.path().join("missing.txt");
        let err = upload_file("missing.txt", cli_dir).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("File not found: {}", missing.to_str().unwrap())
        );

        let d = dir.path().join("d");
        let err = upload_file("d", cli_dir).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!("Not a file: {}", d.to_str().unwrap())
        );
    }

    #[test]
    fn test_upload_file_without_a_resolved_path_asks_for_an_absolute_one() {
        let err = upload_file("clip.mp4", None).unwrap_err();
        assert_eq!(
            err.to_string(),
            "Can't resolve clip.mp4: the CLI's working directory is unavailable; pass an absolute path"
        );
    }

    fn held(name: &str, size: u64, mime: &str) -> ReadBack {
        ReadBack::File {
            name: name.into(),
            size,
            mime: mime.into(),
        }
    }

    #[test]
    fn test_file_set_report_describes_what_the_page_holds() {
        assert_eq!(
            file_set_report("#one", &held("a.txt", 5, "text/plain"), "/x/a.txt", 5),
            "Set file on '#one': a.txt (5 B, text/plain)"
        );
        assert_eq!(
            file_set_report(
                r#"input[type="file"]"#,
                &held("clip.mp4", 5_300_000, "video/mp4"),
                "/x/clip.mp4",
                5_300_000
            ),
            r#"Set file on 'input[type="file"]': clip.mp4 (5.3 MB, video/mp4)"#
        );
        // Chrome gives no type for an extension it doesn't know.
        assert_eq!(
            file_set_report("#one", &held("data.qqq", 5, ""), "/x/data.qqq", 5),
            "Set file on '#one': data.qqq (5 B)"
        );
    }

    #[test]
    fn test_file_set_report_when_the_page_cleared_the_input() {
        assert_eq!(
            file_set_report("#one", &ReadBack::Cleared, "/x/d/../b.txt", 5),
            "Set file on '#one': b.txt (5 B); the page has since cleared the input"
        );
    }

    /// A failed read shows nothing about the page, so it must not claim the
    /// page cleared the input.
    #[test]
    fn test_file_set_report_when_the_input_could_not_be_read_back() {
        let unread = ReadBack::Unread("Cannot find context with specified id".into());
        assert_eq!(
            file_set_report("#one", &unread, "/x/clip.mp4", 5_300_000),
            "Set file on '#one': clip.mp4 (5.3 MB); couldn't read back what the input holds: \
             Cannot find context with specified id"
        );
    }

    #[test]
    fn test_file_set_report_hints_when_chrome_cannot_read_the_file() {
        let report = file_set_report(
            "#one",
            &held("clip.mp4", 0, "video/mp4"),
            "/x/clip.mp4",
            5_300_000,
        );
        assert!(
            report.starts_with(
                "Set file on '#one': clip.mp4 (0 B, video/mp4)\n\
                 Chrome reports 0 bytes, but the file holds 5.3 MB, so Chrome can't read it."
            ),
            "{report}"
        );
        // A file that really is empty gets no hint.
        assert_eq!(
            file_set_report(
                "#one",
                &held("empty.txt", 0, "text/plain"),
                "/x/empty.txt",
                0
            ),
            "Set file on '#one': empty.txt (0 B, text/plain)"
        );
    }

    /// An opener ID alone is not proof the action opened the tab: a timer on
    /// the same page could have. A navigation request for that tab's URL from
    /// the action is needed as well.
    #[test]
    fn new_tabs_need_action_evidence_as_well_as_the_opener() {
        let before: std::collections::HashSet<String> = ["A".to_string(), "B".to_string()].into();
        let infos = [
            json!({"targetId": "A", "type": "page", "url": "https://a.test/"}),
            json!({"targetId": "C", "type": "page", "url": "https://a.test/pop", "openerId": "A"}),
            json!({"targetId": "D", "type": "page", "url": "about:blank"}),
            json!({"targetId": "E", "type": "page", "url": "https://b.test/", "openerId": "B"}),
            json!({"targetId": "F", "type": "service_worker", "url": "https://a.test/sw.js", "openerId": "A"}),
        ];
        let name = crate::friendly::to_friendly;
        // No request from the action: no tab is credited.
        assert_eq!(
            new_tab_notes(&infos, &before, Some("A"), &[]),
            [
                format!("[new tab: {} https://a.test/pop]", name("C")),
                format!("[new tab: {} about:blank]", name("D")),
                format!("[new tab: {} https://b.test/]", name("E")),
            ]
        );
        let requested = vec!["https://a.test/pop".to_string()];
        assert_eq!(
            new_tab_notes(&infos, &before, Some("A"), &requested),
            [
                format!("[opened: {} https://a.test/pop]", name("C")),
                format!("[new tab: {} about:blank]", name("D")),
                format!("[new tab: {} https://b.test/]", name("E")),
            ]
        );
        // Without knowing which tab acted, no tab is credited to the action.
        let unplaced = new_tab_notes(&infos, &before, None, &requested);
        assert_eq!(unplaced.len(), 3);
        assert!(
            unplaced.iter().all(|n| n.starts_with("[new tab: ")),
            "{unplaced:?}"
        );
    }

    /// One request cannot speak for two tabs that share an opener.
    #[test]
    fn one_request_does_not_open_every_same_opener_tab() {
        let before: std::collections::HashSet<String> = ["A".to_string()].into();
        let infos = [
            json!({"targetId": "C", "type": "page", "url": "https://a.test/pop", "openerId": "A"}),
            json!({"targetId": "D", "type": "page", "url": "https://timer.test/", "openerId": "A"}),
        ];
        let name = crate::friendly::to_friendly;
        let requested = vec!["https://a.test/pop".to_string()];
        assert_eq!(
            new_tab_notes(&infos, &before, Some("A"), &requested),
            [
                format!("[opened: {} https://a.test/pop]", name("C")),
                format!("[new tab: {} https://timer.test/]", name("D")),
            ]
        );
        // Two tabs at the requested URL: the request cannot pick one.
        let ambiguous = [
            infos[0].clone(),
            json!({
                "targetId": "E", "type": "page", "url": "https://a.test/pop", "openerId": "A"
            }),
        ];
        assert!(new_tab_notes(&ambiguous, &before, Some("A"), &requested)
            .iter()
            .all(|n| n.starts_with("[new tab: ")));
    }

    /// The evidence is a new-window navigation request from this page's frame,
    /// not one for the current tab or from another session. Its URL is what
    /// ties it to a particular new tab.
    #[test]
    fn a_new_tab_request_from_the_action_is_recognised() {
        let request = |session, disposition, url| {
            json!({"sessionId": session, "method": "Page.frameRequestedNavigation",
                   "params": {"disposition": disposition, "url": url}})
        };
        let events: std::collections::VecDeque<_> = [
            request("s2", "newWindow", "https://other.test/"),
            request("s1", "currentTab", "https://a.test/"),
            request("s1", "newBackgroundTab", "https://a.test/pop"),
        ]
        .into();
        assert_eq!(
            action_requested_new_tab_urls(&events, "s1"),
            ["https://a.test/pop"]
        );
        assert!(action_requested_new_tab_urls(&events, "s3").is_empty());
        let none: std::collections::VecDeque<_> =
            [request("s1", "sameDocument", "https://a.test/")].into();
        assert!(action_requested_new_tab_urls(&none, "s1").is_empty());
    }

    /// A visibility:hidden element takes no clicks itself, but a visible
    /// child or its label still does, so the element is refused as hidden
    /// only after the hit test found nothing of it at the point.
    #[test]
    fn a_hidden_element_is_hit_tested_before_it_is_refused() {
        let js = element_center_js("#toggle", true).unwrap();
        let hit_test = js.find("elementFromPoint").unwrap();
        let refusal = js
            .find("getComputedStyle(el).visibility === 'hidden'")
            .unwrap();
        assert!(hit_test < refusal, "{js}");
    }

    /// A wrapper with no box can still show a positioned child, which is a
    /// valid hit because anything inside the selected element counts.
    #[test]
    fn a_zero_size_wrapper_gets_its_descendants_hit_tested() {
        let js = element_center_js("#wrapper", true).unwrap();
        let descendants = js.find("querySelectorAll('*')").unwrap();
        let refusal = js.find("has no size").unwrap();
        assert!(descendants < refusal, "{js}");
    }

    /// A sibling label can be the only visible part of a styled control, so it
    /// must be hit tested before the element is called obstructed.
    #[test]
    fn an_associated_label_is_a_hit_test_candidate() {
        let js = element_center_js("#toggle", true).unwrap();
        let labels = js.find("el.labels").unwrap();
        let hit_test = js.find("elementFromPoint").unwrap();
        assert!(labels < hit_test, "{js}");
        // The label's box is only a candidate; the hit still has to reach the
        // control through a label, so an obstructed label does not pass.
        assert!(js.contains("labelReachesControl(hit)"), "{js}");
        assert!(js.contains("label.control !== el"), "{js}");
        // Inserted snippets are format arguments, not format text: their
        // braces must not stay doubled in the emitted JavaScript.
        assert!(js.contains("out.push({node: label, rect: r})"), "{js}");
        assert!(!js.contains("{{") && !js.contains("}}"), "{js}");

        // Hover cannot activate a control through its label, so it gets
        // neither the label's boxes nor the label's hit-test fallback.
        let hover = element_center_js("#toggle", false).unwrap();
        assert!(!hover.contains("el.labels"), "{hover}");
        assert!(
            hover.contains("const reaches = hit => hit && el.contains(hit);"),
            "{hover}"
        );
    }

    /// A link inside a label keeps the click: HTML does not forward the label's
    /// activation from interactive descendants, so that point must be refused
    /// and the loop tries another line of the label.
    #[test]
    fn a_label_hit_on_interactive_content_is_rejected() {
        let js = element_center_js("#toggle", true).unwrap();
        assert!(
            js.contains("a[href], button, input, select, textarea"),
            "{js}"
        );
        assert!(js.contains("el.contains(interactive)"), "{js}");
        // Only interactive content inside the label intercepts the click; a
        // focusable ancestor of the label does not.
        assert!(js.contains("!label.contains(interactive)"), "{js}");
        let reaches = js.find("labelReachesControl").unwrap();
        let hit_test = js.find("elementFromPoint(x, y)").unwrap();
        assert!(reaches < hit_test, "{js}");
    }

    /// A focusable container around a hidden control and its plain-text label
    /// must not make the label's hit point look like interactive content.
    #[test]
    fn a_focusable_ancestor_outside_the_label_does_not_reject_the_hit() {
        let js = element_center_js("#toggle", true).unwrap();
        assert!(
            js.contains("hit.closest('a[href], button, input, select, textarea"),
            "{js}"
        );
        assert!(
            js.contains("!label.contains(interactive) || el.contains(interactive)"),
            "{js}"
        );
    }

    /// Every pointer move gets a recheck. A point confirmed before the last
    /// move is not enough, and a selector that never settles is not pressed.
    #[test]
    fn a_selector_click_waits_for_a_stable_hit_point() {
        assert_eq!(
            hit_recheck((10.0, 10.0), (20.0, 20.0), MAX_HIT_MOVES),
            HitRecheck::Follow((20.0, 20.0))
        );
        // The second move can shift it again; the old code pressed here.
        assert_eq!(
            hit_recheck((20.0, 20.0), (30.0, 30.0), MAX_HIT_MOVES - 1),
            HitRecheck::Follow((30.0, 30.0))
        );
        assert_eq!(
            hit_recheck((30.0, 30.0), (30.0, 30.0), MAX_HIT_MOVES - 2),
            HitRecheck::Stable
        );
        assert_eq!(
            hit_recheck((30.0, 30.0), (40.0, 40.0), 0),
            HitRecheck::Unsettled
        );
    }

    /// A fragment event can be buffered ahead of the commit of a reload that
    /// keeps the URL. The commit, not the first match, decides.
    #[test]
    fn a_buffered_commit_is_seen_behind_a_same_document_event() {
        let commit = |session, frame| {
            json!({"sessionId": session, "method": "Page.frameNavigated",
                   "params": {"frame": {"id": frame}}})
        };
        let events: std::collections::VecDeque<_> = [
            json!({"sessionId": "s1", "method": "Page.navigatedWithinDocument",
                   "params": {"frameId": "MAIN"}}),
            commit("s1", "MAIN"),
        ]
        .into();
        assert!(main_frame_committed(&events, "s1", "MAIN"));
        assert!(!main_frame_committed(&events, "s1", "OTHER"));
        let child_only: std::collections::VecDeque<_> = [commit("s1", "CHILD")].into();
        assert!(!main_frame_committed(&child_only, "s1", "MAIN"));
    }

    /// A same-document match can be buffered ahead of a main-frame reload's
    /// start. The start is still pending for this session, so the wait must
    /// not end on the fragment alone. Stale events from other sessions and
    /// frames do not count.
    #[test]
    fn a_buffered_reload_start_keeps_the_wait_alive() {
        let started = |session, frame| {
            json!({"sessionId": session, "method": "Page.frameStartedLoading",
                   "params": {"frameId": frame}})
        };
        let events: std::collections::VecDeque<_> = [
            json!({"sessionId": "s1", "method": "Page.navigatedWithinDocument",
                   "params": {"frameId": "MAIN"}}),
            started("s1", "MAIN"),
            started("s1", "CHILD"),
            started("s2", "MAIN"),
        ]
        .into();
        assert_eq!(main_frame_start_index(&events, "s1", "MAIN"), Some(1));
        assert_eq!(main_frame_start_index(&events, "s1", "OTHER"), None);
        assert_eq!(main_frame_start_index(&events, "s3", "MAIN"), None);
        let fragment_only: std::collections::VecDeque<_> = [
            json!({"sessionId": "s1", "method": "Page.navigatedWithinDocument",
                    "params": {"frameId": "MAIN"}}),
        ]
        .into();
        assert_eq!(main_frame_start_index(&fragment_only, "s1", "MAIN"), None);
    }

    /// A fragment matched first, the old document's load, then a reload start:
    /// the reload's position — not the fragment's — bounds the load wait, so
    /// the old completion cannot end it. The reload's own load stays eligible.
    #[test]
    fn a_reload_start_bounds_the_load_wait_after_a_fragment() {
        let load = || json!({"sessionId": "s1", "method": "Page.loadEventFired"});
        let mut events: std::collections::VecDeque<_> = [
            load(), // old document, buffered after the fragment was consumed
            json!({"sessionId": "s1", "method": "Page.frameStartedLoading",
                   "params": {"frameId": "MAIN"}}),
        ]
        .into();
        let boundary = main_frame_start_index(&events, "s1", "MAIN").unwrap();
        assert_eq!(boundary, 1);
        drop_loads_before_start(&mut events, "s1", "MAIN", boundary);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["method"], "Page.frameStartedLoading");
        // A completion buffered after the start is still accepted.
        events.push_back(load());
        assert!(load_completion_matches(&events[1], "s1", "MAIN"));
    }

    /// Both load-completion methods before the start belong to the old
    /// document; neither may end the new navigation's wait.
    #[test]
    fn both_completion_methods_before_the_start_are_dropped() {
        let mut events: std::collections::VecDeque<_> = [
            json!({"sessionId": "s1", "method": "Page.loadEventFired"}),
            json!({"sessionId": "s1", "method": "Page.frameStoppedLoading",
                   "params": {"frameId": "MAIN"}}),
            json!({"sessionId": "s1", "method": "Page.frameStoppedLoading",
                   "params": {"frameId": "CHILD"}}),
            json!({"sessionId": "s1", "method": "Page.frameStartedLoading",
                   "params": {"frameId": "MAIN"}}),
            json!({"sessionId": "s1", "method": "Page.loadEventFired"}),
        ]
        .into();
        drop_loads_before_start(&mut events, "s1", "MAIN", 3);
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["params"]["frameId"], "CHILD");
        assert_eq!(events[1]["method"], "Page.frameStartedLoading");
        assert_eq!(events[2]["method"], "Page.loadEventFired");
    }

    /// A main-frame commit buffered before the selected navigation's start
    /// belongs to an earlier document and must not count as a commit for the
    /// new navigation when it stops without committing (e.g. a 204 reply).
    #[test]
    fn a_stale_commit_before_the_start_is_dropped() {
        let commit = |frame| {
            json!({"sessionId": "s1", "method": "Page.frameNavigated",
                   "params": {"frame": {"id": frame}}})
        };
        let mut events: std::collections::VecDeque<_> = [
            commit("MAIN"), // earlier document
            json!({"sessionId": "s1", "method": "Page.frameStartedLoading",
                   "params": {"frameId": "MAIN"}}),
            commit("CHILD"),
        ]
        .into();
        drop_loads_before_start(&mut events, "s1", "MAIN", 1);
        assert!(!main_frame_committed(&events, "s1", "MAIN"));
        // A commit at or after the start is kept.
        events.push_back(commit("MAIN"));
        assert!(main_frame_committed(&events, "s1", "MAIN"));
    }

    #[test]
    fn test_format_size_uses_decimal_units() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(999), "999 B");
        assert_eq!(format_size(1000), "1.0 kB");
        assert_eq!(format_size(5_300_000), "5.3 MB");
        assert_eq!(format_size(999_960), "1.0 MB");
        assert_eq!(format_size(1_500_000_000), "1.5 GB");
    }
}
