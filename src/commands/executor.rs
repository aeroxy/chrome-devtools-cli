use anyhow::{anyhow, bail, Result};
use serde_json::json;

use crate::cdp::CdpClient;
use crate::commands;
use crate::commands::input::MouseButton;
use crate::friendly;
use crate::protocol::DaemonRequest;
use crate::result::CommandResult;

/// Known arguments for each command. Used to detect and report unknown arguments.
pub fn known_args(cmd: &str) -> &'static [&'static str] {
    match cmd {
        "list-pages" => &[],
        "new-page" => &[
            "url",
            "viewport",
            "device_scale_factor",
            "mobile",
            "geolocation",
            "accuracy",
            "extra_headers",
            "background",
        ],
        "close-page" => &["id_or_index"],
        "select-page" => &["id_or_index"],
        "navigate" => &[
            "url",
            "back",
            "forward",
            "reload",
            "extra_headers",
            "viewport",
            "device_scale_factor",
            "mobile",
            "geolocation",
            "accuracy",
            "clear_all",
            "output",
        ],
        "screenshot" => &[
            "output",
            "format",
            "full_page",
            "quality",
            "max_width",
            "max_height",
        ],
        "evaluate" => &["expression", "dialog_action", "output", "track_navigation"],
        "click" => &["selector", "button"],
        "click-at" => &["x", "y", "button"],
        "fill" => &["selector", "value"],
        "type-text" => &["text", "submit_key"],
        "press-key" => &["key"],
        "hover" => &["selector"],
        "snapshot" => &["output"],
        "read-page" => &["output"],
        "take-heapsnapshot" => &["output"],
        "inspect-heapsnapshot-node" => {
            &["file_path", "node_id", "limit", "offset", "max_name_length"]
        }
        "compare-heapsnapshots" => &[
            "base",
            "current",
            "class_index",
            "limit",
            "offset",
            "max_name_length",
        ],
        "emulate" => &[
            "viewport",
            "device_scale_factor",
            "mobile",
            "geolocation",
            "accuracy",
            "clear_viewport",
            "clear_geolocation",
            "clear_all",
            "clear_blocks",
            "media",
            "media_feature",
            "clear_media",
            "show_clicks",
            "hide_clicks",
        ],
        "css-styles" => &["selector", "computed", "ua_rules"],
        "mock-network" => &[
            "pattern",
            "status",
            "headers",
            "body",
            "body_file",
            "abort",
            "resource_type",
        ],
        "remove-network-mock" => &["pattern"],
        "configure-webauthn" => &[
            "protocol",
            "transport",
            "has_resident_key",
            "has_user_verification",
            "is_user_verified",
            "remove",
        ],
        "wait-for" => &["text", "timeout"],
        "list-3p-tools" => &[],
        "execute-3p-tool" => &["name", "params"],
        "console" => &["duration", "type"],
        "network" => &["duration", "type", "request_headers", "response_headers"],
        "cookies" => &["urls", "names", "header"],
        "set-cookie" => &[
            "name",
            "value",
            "domain",
            "path",
            "expires",
            "http_only",
            "secure",
            "same_site",
            "from_json",
        ],
        "delete-cookie" => &["name", "domain", "path"],
        "sw-logs" => &["duration", "extension_id"],
        "sw-network" => &[
            "duration",
            "extension_id",
            "type",
            "request_headers",
            "response_headers",
        ],
        "run-script" => &[
            "file_path",
            "script_args",
            "raw_args",
            "output",
            "track_navigation",
        ],
        "adapter" => &[
            "file_path",
            "function_name",
            "script_args",
            "raw_args",
            "output",
            "track_navigation",
        ],
        "kill-daemon" => &["force", "all"],
        "list-daemons" => &[],
        "caffeinate" => &[],
        _ => &[],
    }
}

/// Check for unknown arguments and return an error message if any are found.
fn validate_args(cmd: &str, args: &serde_json::Value) -> Result<()> {
    let known = known_args(cmd);
    if let Some(obj) = args.as_object() {
        let unknown: Vec<&String> = obj
            .keys()
            .filter(|k| {
                let key = k.as_str();
                // dialog_action is handled globally for all page-level commands
                if key == "dialog_action" && !is_browser_level(cmd) {
                    return false;
                }
                !known.contains(&key)
            })
            .collect();
        if !unknown.is_empty() {
            let unknown_names: Vec<&str> = unknown.iter().map(|s| s.as_str()).collect();
            bail!(
                "Unknown argument(s) for '{}': {}. Expected: {}",
                cmd,
                unknown_names.join(", "),
                known.join(", ")
            );
        }
    }
    Ok(())
}

/// Whether a command operates at the browser level (no page session needed).
///
/// `inspect-heapsnapshot-node` is intentionally excluded: it is intercepted
/// offline in the CLI before any daemon connection is established, so the
/// daemon should never receive it. If it ever does, omitting it here lets it
/// fall through to `inner_execute`'s catch-all `bail!("Unknown command")`
/// rather than hitting the `_ => unreachable!()` arm in the browser-level
/// dispatch and panicking.
fn is_browser_level(cmd: &str) -> bool {
    matches!(
        cmd,
        "list-pages"
            | "new-page"
            | "sw-logs"
            | "sw-network"
            | "kill-daemon"
            | "list-daemons"
            | "caffeinate"
    )
}

/// A CDP refusal of the rule write itself proves Chrome never applied the new
/// list, so the prior one can be restored. A `Page.handleJavaScriptDialog`
/// error says nothing about the rule: the handler can read a successful
/// `Network.setBlockedURLs` reply before its own error, so restoring here
/// would claim a rollback Chrome never made. Dialogs, stalled pages and lost
/// sockets likewise leave the outcome unknown.
fn browser_refused_blocked_urls(error: &anyhow::Error) -> bool {
    error
        .to_string()
        .starts_with("CDP error in Network.setBlockedURLs:")
}

/// Execute a single command from a [`DaemonRequest`].
///
/// Handles target resolution, session attachment, dialog configuration,
/// and target ID enrichment on success.
pub async fn execute_command(client: &mut CdpClient, req: &DaemonRequest) -> Result<CommandResult> {
    let cmd = req.command.as_str();
    // No call of an earlier request is still waiting by now.
    client.forget_abandoned_calls();

    // Event-collecting commands drain the buffer via read_events_for,
    // so they can capture events that arrived between commands, and a
    // caffeinate ping leaves it as the next command would find it.
    // All other commands clear stale events to prevent memory buildup.
    if !matches!(
        cmd,
        "console" | "network" | "sw-logs" | "sw-network" | "caffeinate"
    ) {
        client.clear_events();
    }

    let args = &req.args;

    validate_args(cmd, args)?;

    if is_browser_level(cmd) {
        return match cmd {
            "list-pages" => commands::pages::list_pages(client, req.format()).await,
            "new-page" => {
                let url = args
                    .get("url")
                    .and_then(|v| v.as_str())
                    .ok_or(anyhow!("url required"))?;

                let viewport = args.get("viewport").and_then(|v| v.as_str());
                let geolocation = args.get("geolocation").and_then(|v| v.as_str());

                let params = commands::emulation::EmulateParams {
                    viewport: viewport.map(|s| s.to_string()),
                    device_scale_factor: args.get("device_scale_factor").and_then(|v| v.as_f64()),
                    mobile: args
                        .get("mobile")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    geolocation: geolocation.map(|s| s.to_string()),
                    accuracy: args.get("accuracy").and_then(|v| v.as_f64()),
                    clear_viewport: false,
                    clear_geolocation: false,
                    clear_all: false,
                    // Apply the global --block-url/--unblock-url flags to the new
                    // tab during its initial load, matching direct mode and the
                    // viewport/geolocation flags handled above.
                    block_url: req.block_url.clone(),
                    unblock_url: req.unblock_url.clone(),
                    clear_blocks: false,
                    ..Default::default()
                };
                params.validate()?;

                let params = if params.has_emulation() {
                    Some(params)
                } else {
                    None
                };

                commands::pages::new_page(
                    client,
                    url,
                    params,
                    args.get("extra_headers").and_then(|v| v.as_str()),
                    args.get("background")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                )
                .await
            }
            "sw-logs" => {
                let duration = args
                    .get("duration")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(3000);
                let extension_id = args.get("extension_id").and_then(|v| v.as_str());
                commands::sw_logs::collect_sw_logs(client, duration, extension_id, req.format())
                    .await
            }
            "sw-network" => {
                let flag = |name: &str| args[name].as_bool().unwrap_or(false);
                commands::sw_logs::collect_sw_network(
                    client,
                    args["duration"].as_u64().unwrap_or(3000),
                    args["extension_id"].as_str(),
                    &string_list(args.get("type")),
                    commands::network::Headers {
                        request: flag("request_headers"),
                        response: flag("response_headers"),
                    },
                    req.format(),
                )
                .await
            }
            "list-daemons" => Ok(CommandResult::output(
                "list-daemons is handled directly by the CLI, not the daemon.",
            )),
            "kill-daemon" => Ok(CommandResult::output(
                "kill-daemon is handled directly by the CLI, not the daemon.",
            )),
            // One check per request: the CLI side loops, so the daemon serves
            // other commands in between.
            // Bounded like every other call, so a connection that died
            // without closing ends caffeinate instead of hanging the daemon.
            "caffeinate" => client
                .check_alive()
                .await
                .map(|()| CommandResult::output("")),
            _ => unreachable!(),
        };
    }

    // Page-level: resolve and attach to target
    let (target_id_arg, page_idx_arg) = if cmd == "close-page" || cmd == "select-page" {
        match args.get("id_or_index") {
            Some(v) if v.is_string() => {
                let s = v.as_str().unwrap();
                if let Ok(idx) = s.parse::<usize>() {
                    (None, Some(idx))
                } else {
                    (Some(s), None)
                }
            }
            Some(v) if v.is_number() => {
                let idx = v.as_u64().ok_or_else(|| {
                    anyhow!("invalid numeric id_or_index: must be a non-negative integer")
                })?;
                let idx_usize = usize::try_from(idx).map_err(|_| anyhow!("index too large"))?;
                (None, Some(idx_usize))
            }
            _ => (req.target.as_deref(), req.page),
        }
    } else {
        (req.target.as_deref(), req.page)
    };

    // A dialog that opened while the daemon was idle is announced to whatever
    // reads next, often this lookup. It doesn't hold the lookup up, and it is
    // settled below, with this command's --dialog-action, only if it is on the
    // page this command resolves to.
    let target = client.resolve_page(target_id_arg, page_idx_arg).await?;
    let target_id = target.target_id.clone();

    // Special case for commands that target a page but don't need a session.
    if cmd == "close-page" || cmd == "select-page" {
        return match cmd {
            "close-page" => commands::pages::close_page(client, &target_id).await,
            "select-page" => commands::pages::select_page(client, &target_id).await,
            _ => unreachable!(),
        };
    }

    // An unloaded page answers nothing, setup calls included, or answers from
    // an empty stand-in document.
    if target.unloaded {
        let leaving = cmd == "navigate" && args["url"].is_string();
        commands::pages::load_unloaded(client, &target_id, leaving).await?;
    }

    // Maintain a persistent CDP session for continuous event collection
    // (Network + Console) across commands. Skip for close/select which don't need it.
    if cmd != "close-page" && cmd != "select-page" {
        if let Err(e) = client.ensure_persistent_session(&target_id).await {
            // A blocked page answers no session, so a second one would only
            // wait out the same timeout again; a lost connection must reach
            // the daemon, which exits on it.
            if crate::cdp::is_connection_or_page_failure(&e) {
                return Err(e);
            }
        }
    }

    // Merge the global --block-url/--unblock-url flags (from DaemonRequest
    // top-level fields) into the blocklist and apply them. This MUST run after
    // ensure_persistent_session: that call swaps `blocklist` to the resolved
    // target's per-tab list, so merging here lands the flags on the intended
    // tab. Merging earlier would mutate (and leak into) whichever tab was
    // active before the switch, and the swap would then discard the change.
    //
    // Skip "emulate": its handler applies these fields itself, ordered with
    // --clear-blocks (clear first, then add). Skip close/select: no session.
    // Browser-level commands returned early above, so --block-url with them is
    // intentionally a no-op (a per-tab rule has no target tab there).
    if cmd != "emulate"
        && cmd != "navigate"
        && cmd != "close-page"
        && cmd != "select-page"
        && (!req.block_url.is_empty() || !req.unblock_url.is_empty())
    {
        // `Network.enable` is a page call: an open dialog blocks it, so set
        // this command's action and settle the dialog before touching rules.
        // The action is cleared again below and set for the command itself
        // later, so an error here cannot leak into a later command.
        client.dialog_action = args
            .get("dialog_action")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let settled = if let Some(ref sid) = client.persistent_session.clone() {
            client.settle_open_dialog(sid).await
        } else {
            Ok(())
        };
        if let Err(e) = settled {
            client.dialog_action = None;
            return Err(e);
        }
        let previous = client.blocklist.clone();
        for p in &req.block_url {
            if !client.blocklist.contains(p) {
                client.blocklist.push(p.clone());
            }
        }
        client.blocklist.retain(|b| !req.unblock_url.contains(b));
        if let Err(e) = client.apply_network_rules_reported().await {
            // A failure before the rule write (a dialog that opened while
            // waiting for `Network.enable`, say) means the new list was never
            // applied, so restore the previous one. A CDP refusal at the write
            // proves the same. Once the write may have reached Chrome its
            // outcome is unknown: keep the new list rather than claim a
            // rollback the browser may not have made.
            if !e.write_attempted || browser_refused_blocked_urls(&e.error) {
                client.blocklist = previous;
            }
            client.dialog_action = None;
            return Err(e.error);
        }
        client.dialog_action = None;
    }

    // Prefer the persistent session so navigation, emulation, and event
    // collection all share one stable session per target. This is what makes
    // blocklist/emulation state actually govern the commands that run here
    // (e.g. `navigate` is subject to the blocklist; `emulate --clear-*` clears
    // overrides set by a previous `emulate`, since both run on the same session).
    // Fall back to a fresh per-command session only if the persistent session
    // isn't available for this target (e.g. its setup failed).
    let using_persistent = client.persistent_session.is_some()
        && client.persistent_target_id.as_deref() == Some(target_id.as_str());
    let session_id = if using_persistent {
        client.persistent_session.clone().unwrap()
    } else {
        // Degraded path: the persistent session is unavailable, so this fresh
        // session won't have the blocklist or emulation that
        // ensure_persistent_session normally applies. Re-apply them so
        // overrides still take effect.
        let sid = client.attach_to_target(&target_id).await?;
        if !client.blocklist.is_empty() {
            client.apply_network_rules_internal(&sid).await?;
        }
        client.apply_emulation_internal(&sid).await?;
        sid
    };

    client.dialog_action = args
        .get("dialog_action")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let console_mark = client.console_pushed;
    client.input_sent = false;
    // A dialog on a fresh one-off session is settled here; on the persistent
    // session it was already settled before the blocklist was applied.
    let result = match client.settle_open_dialog(&session_id).await {
        Ok(()) => {
            let result = inner_execute(client, &session_id, &target_id, req).await;
            // Only the session that saw a dialog open can handle it, and a
            // one-off session is detached below.
            let next = if using_persistent {
                HANDLE_DIALOG_NEXT
            } else {
                ONE_OFF_DIALOG_NEXT
            };
            result.or_else(|e| dialog_opened_by_input(cmd, client.input_sent, e, next))
        }
        Err(e) => Err(e),
    };

    // Clean up only sessions we created here — never detach the persistent one.
    let mut connection_lost_on_detach = false;
    if !using_persistent {
        client.forget_dialog(Some(&session_id));
        // A connection the command already lost is unusable: a detach written
        // to it can wait out another write or liveness budget before the
        // daemon gets the error that retires it.
        let lost = result
            .as_ref()
            .is_err_and(|e| e.downcast_ref::<crate::cdp::ConnectionLost>().is_some());
        if !lost {
            if let Err(e) = client.detach_from_target(&session_id).await {
                // The action already succeeded: keep its result, but tell the
                // daemon to retire the dead socket so the next command
                // reconnects instead of failing on a connection unrelated to it.
                connection_lost_on_detach =
                    e.downcast_ref::<crate::cdp::ConnectionLost>().is_some();
            }
        }
    }
    client.dialog_action = None;

    // Errors the page raised while this command ran, e.g. from a click
    // handler. `console` and `network` show messages themselves.
    let page_errors = if matches!(cmd, "console" | "network") {
        Vec::new()
    } else {
        client.page_errors_since(console_mark)
    };

    // V8 forgets heap object IDs when the profiler's session detaches. A
    // one-off session ends with this command, so a diff against an earlier
    // snapshot can pair unrelated objects without warning.
    let heap_ids_note = (!using_persistent && cmd == "take-heapsnapshot").then(|| {
        "Heap object IDs are scoped to the daemon's persistent session. This snapshot used a \
         one-off session, so its IDs may not match earlier snapshots."
            .to_string()
    });

    // Append target ID so the caller can pin subsequent commands to this page
    let name = friendly::to_friendly(&target_id);
    let mut notes = page_errors;
    if target.unloaded {
        notes.push(commands::pages::LOADED_NOTE.to_string());
    }
    notes.extend(heap_ids_note);
    match result {
        Ok(mut r) => {
            r.same_document = r
                .navigated_to
                .as_deref()
                .is_some_and(|url| client.moved_within_document(url));
            r.target_id = Some(name);
            r.notes.extend(notes);
            r.connection_lost = connection_lost_on_detach;
            Ok(r)
        }
        Err(e) => {
            // A page error that preceded the failure is still worth seeing on
            // stderr; `page_errors_since` left the event buffered for `console`.
            // Context keeps the typed error downcastable for the daemon.
            let e = if notes.is_empty() {
                e
            } else {
                e.context(format!(
                    "Page errors while this command ran:\n{}",
                    notes.join("\n")
                ))
            };
            if connection_lost_on_detach {
                Err(e.context(crate::cdp::ConnectionLost(
                    "The connection was lost while detaching the command's session".into(),
                )))
            } else {
                Err(e)
            }
        }
    }
}

/// What to do about a dialog an input opened, when the daemon ran it on its
/// own session for the tab: that session saw the dialog open, and only such a
/// session can handle it.
pub(crate) const HANDLE_DIALOG_NEXT: &str = "The page is paused until the dialog is handled: \
     run `evaluate --dialog-action accept|dismiss|<prompt text> true` on this page next.";

/// The same without the daemon: the session that saw the dialog open ends
/// with the command, and Chrome tells no later session about the dialog.
pub(crate) const DIRECT_DIALOG_NEXT: &str = "This ran without the daemon, so no later command \
     can handle the dialog: a person has to close it, or `close-page` closes the tab.";

/// The same when the daemon could not attach its own session to the tab: the
/// one-off session it ran the input on is detached when the command ends.
const ONE_OFF_DIALOG_NEXT: &str = "The daemon could not attach to this tab, so the command ran \
     on a session of its own that has ended, and no later command can handle the dialog: a \
     person has to close it, or `close-page` closes the tab.";

/// An input action that opens a dialog did what it was asked: the page reacted
/// with a dialog, and the action's reply can't come back until it closes.
/// Reporting that as a failure invites a retry, which would click twice. A
/// dialog that turned up before the action was sent is an ordinary failure.
/// `next` says what to do about the dialog, which depends on who ran it.
pub(crate) fn dialog_opened_by_input(
    cmd: &str,
    input_sent: bool,
    error: anyhow::Error,
    next: &str,
) -> Result<CommandResult> {
    if !input_sent {
        return Err(error);
    }
    // A dialog from `mousePressed` stopped the click before `mouseReleased`
    // was sent: the press may have acted, but the click handler did not run.
    let press_only = error
        .downcast_ref::<crate::commands::input::PressOnlyDialog>()
        .copied();
    let verb = if let Some(press) = press_only {
        format!("Pressed at ({}, {})", press.x, press.y)
    } else {
        match cmd {
            "click" | "click-at" => "Clicked".to_string(),
            "hover" => "Hovered".to_string(),
            "fill" => "Filled".to_string(),
            "type-text" => "Typed".to_string(),
            "press-key" => "Pressed the key".to_string(),
            _ => return Err(error),
        }
    };
    let Some(dialog) = error.downcast_ref::<crate::cdp::DialogOpen>() else {
        return Err(error);
    };
    let article = if dialog.dialog_type.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an"
    } else {
        "a"
    };
    // The submit key's own handler can open the dialog, in which case the key
    // was pressed: telling the caller it was skipped invites a second press.
    let after = if press_only.is_some() {
        " The press reached the page but the click did not finish; do not click again, since the \
         press handler may already have run."
    } else if cmd == "type-text" {
        if error
            .downcast_ref::<crate::commands::input::SubmitKeyDialog>()
            .is_some()
        {
            " The dialog opened while the submit key was being pressed, so its outcome is \
             unconfirmed; do not press it again."
        } else {
            " The dialog opened during text insertion, before the submit key was sent \
             (--submit-key did not run)."
        }
    } else {
        " Steps after it opened did not run."
    };
    Ok(CommandResult::output(format!(
        "{verb}, and the page opened {article} {} dialog: \"{}\".{after} {next}",
        dialog.dialog_type, dialog.message
    )))
}

/// Arguments shared by the `run-script` and `adapter` commands.
struct ScriptExecArgs<'a> {
    file_path: &'a str,
    script_args: serde_json::Value,
    output: Option<&'a str>,
    track_navigation: bool,
}

/// Extract the arguments common to `run-script` and `adapter` from the raw
/// command args. `script_args` is conceptually optional; it defaults to an
/// empty object so clients can omit it when a script/adapter takes no
/// arguments.
fn script_exec_args(args: &serde_json::Value) -> Result<ScriptExecArgs<'_>> {
    let file_path = args
        .get("file_path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("file_path required"))?;
    let script_args = args
        .get("script_args")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let output = args.get("output").and_then(|v| v.as_str());
    let track_navigation = args
        .get("track_navigation")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    Ok(ScriptExecArgs {
        file_path,
        script_args,
        output,
        track_navigation,
    })
}

/// A repeatable string flag's values (a JSON array), empty when absent.
fn string_list(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Execute a page-level command within an active session on `target_id`.
async fn inner_execute(
    client: &mut CdpClient,
    session_id: &str,
    target_id: &str,
    req: &DaemonRequest,
) -> Result<CommandResult> {
    let args = &req.args;
    let cmd = req.command.as_str();

    // Enable Page domain to receive dialog events for proactive rejection.
    // `client.dialog_action` was set by `execute_command`.
    client
        .send_to_target_within(
            session_id,
            "Page.enable",
            json!({}),
            crate::cdp::SETUP_CALL_TIMEOUT,
        )
        .await?;

    match cmd {
        "navigate" => {
            // Apply emulation before navigation if requested
            let viewport = args.get("viewport").and_then(|v| v.as_str());
            let geolocation = args.get("geolocation").and_then(|v| v.as_str());
            let clear_all = args
                .get("clear_all")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let params = commands::emulation::EmulateParams {
                viewport: viewport.map(|s| s.to_string()),
                device_scale_factor: args.get("device_scale_factor").and_then(|v| v.as_f64()),
                mobile: args
                    .get("mobile")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                geolocation: geolocation.map(|s| s.to_string()),
                accuracy: args.get("accuracy").and_then(|v| v.as_f64()),
                clear_viewport: false,
                clear_geolocation: false,
                clear_all,
                block_url: req.block_url.clone(),
                unblock_url: req.unblock_url.clone(),
                clear_blocks: false,
                ..Default::default()
            };
            params.validate()?;

            if params.has_emulation() {
                commands::emulation::emulate_tab(
                    client,
                    session_id,
                    req.format(),
                    Some(target_id),
                    params,
                )
                .await?;
            }

            commands::navigate::navigate(
                client,
                session_id,
                args.get("url").and_then(|v| v.as_str()),
                args.get("back").and_then(|v| v.as_bool()).unwrap_or(false),
                args.get("forward")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                args.get("reload")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                args.get("extra_headers").and_then(|v| v.as_str()),
                args.get("output").and_then(|v| v.as_str()),
            )
            .await
        }
        "screenshot" => {
            commands::screenshot::take_screenshot(
                client,
                session_id,
                commands::screenshot::ScreenshotOptions {
                    output: args
                        .get("output")
                        .and_then(|v| v.as_str())
                        .map(String::from),
                    format: args
                        .get("format")
                        .and_then(|v| v.as_str())
                        .unwrap_or("png")
                        .to_string(),
                    full_page: args
                        .get("full_page")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                    quality: args.get("quality").and_then(|v| v.as_u64()),
                    max_width: args.get("max_width").and_then(|v| v.as_f64()),
                    max_height: args.get("max_height").and_then(|v| v.as_f64()),
                },
            )
            .await
        }
        "evaluate" => match args.get("expression").and_then(|v| v.as_str()) {
            Some(expr) => {
                commands::evaluate::evaluate(
                    client,
                    session_id,
                    expr,
                    req.format(),
                    args.get("output").and_then(|v| v.as_str()),
                    args.get("track_navigation")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                )
                .await
            }
            None => bail!("expression required"),
        },
        "click" => match args.get("selector").and_then(|v| v.as_str()) {
            Some(sel) => {
                let button = MouseButton::from_arg(args.get("button"))?;
                commands::input::click(client, session_id, sel, button).await
            }
            None => bail!("selector required"),
        },
        "click-at" => match (
            args.get("x").and_then(|v| v.as_f64()),
            args.get("y").and_then(|v| v.as_f64()),
        ) {
            (Some(x), Some(y)) => {
                let button = MouseButton::from_arg(args.get("button"))?;
                commands::input::click_at(client, session_id, x, y, button).await
            }
            _ => bail!("x and y required"),
        },
        "fill" => match (
            args.get("selector").and_then(|v| v.as_str()),
            args.get("value").and_then(|v| v.as_str()),
        ) {
            (Some(sel), Some(val)) => {
                commands::input::fill(client, session_id, sel, val, req.cwd.as_deref()).await
            }
            _ => bail!("selector and value required"),
        },
        "type-text" => match args.get("text").and_then(|v| v.as_str()) {
            Some(text) => {
                commands::input::type_text(
                    client,
                    session_id,
                    text,
                    args.get("submit_key").and_then(|v| v.as_str()),
                )
                .await
            }
            None => bail!("text required"),
        },
        "press-key" => match args.get("key").and_then(|v| v.as_str()) {
            Some(key) => commands::input::press_key(client, session_id, key).await,
            None => bail!("key required"),
        },
        "hover" => match args.get("selector").and_then(|v| v.as_str()) {
            Some(sel) => commands::input::hover(client, session_id, sel).await,
            None => bail!("selector required"),
        },
        "snapshot" => {
            commands::snapshot::take_snapshot(
                client,
                session_id,
                req.format(),
                args.get("output").and_then(|v| v.as_str()),
            )
            .await
        }
        "read-page" => {
            commands::read_page::read_page(
                client,
                session_id,
                req.format(),
                args.get("output").and_then(|v| v.as_str()),
            )
            .await
        }
        "take-heapsnapshot" => match args.get("output").and_then(|v| v.as_str()) {
            Some(output) => {
                commands::memory::take_heapsnapshot(client, session_id, output, req.format()).await
            }
            None => bail!("output required"),
        },
        "emulate" => {
            // block/unblock come from the global request fields (the single flag
            // definition); the emulate handler applies them itself — in the right
            // order relative to --clear-blocks — which is why the generic merge
            // above skips "emulate".
            let params = commands::emulation::EmulateParams {
                viewport: args
                    .get("viewport")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                device_scale_factor: args.get("device_scale_factor").and_then(|v| v.as_f64()),
                mobile: args
                    .get("mobile")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                geolocation: args
                    .get("geolocation")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                accuracy: args.get("accuracy").and_then(|v| v.as_f64()),
                clear_viewport: args
                    .get("clear_viewport")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                clear_geolocation: args
                    .get("clear_geolocation")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                clear_all: args
                    .get("clear_all")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                block_url: req.block_url.clone(),
                unblock_url: req.unblock_url.clone(),
                clear_blocks: args
                    .get("clear_blocks")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                media: args
                    .get("media")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string()),
                media_features: string_list(args.get("media_feature")),
                clear_media: args
                    .get("clear_media")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                show_clicks: args["show_clicks"].as_bool().unwrap_or(false),
                hide_clicks: args["hide_clicks"].as_bool().unwrap_or(false),
            };
            params.validate()?;
            commands::emulation::emulate_tab(
                client,
                session_id,
                req.format(),
                Some(target_id),
                params,
            )
            .await
        }
        "mock-network" => match args.get("pattern").and_then(|v| v.as_str()) {
            None => {
                // A one-off session has no saved mocks. Listing its empty
                // vector would falsely say this tab has none when the daemon
                // merely failed to attach and can restore them later.
                if client.persistent_session.as_deref() != Some(session_id) {
                    anyhow::bail!(
                        "Listing network mocks needs the daemon's long-lived session for this \
                         tab, which this command is not running in (no daemon, or it could not \
                         attach). Run it again once the daemon is up."
                    );
                }
                commands::network_mock::list_network_mocks(client, req.format())
            }
            Some(pattern) => {
                let request = commands::network_mock::MockRequest {
                    pattern,
                    status: args
                        .get("status")
                        .and_then(|v| v.as_u64())
                        .map(|s| u16::try_from(s).unwrap_or(0)),
                    headers: string_list(args.get("headers")),
                    body: args.get("body").and_then(|v| v.as_str()),
                    body_file: args.get("body_file").and_then(|v| v.as_str()),
                    abort: args.get("abort").and_then(|v| v.as_bool()).unwrap_or(false),
                    resource_type: args.get("resource_type").and_then(|v| v.as_str()),
                };
                commands::network_mock::mock_network(client, session_id, request).await
            }
        },
        "remove-network-mock" => {
            let pattern = args.get("pattern").and_then(|v| v.as_str());
            commands::network_mock::remove_network_mock(client, session_id, pattern).await
        }
        "css-styles" => match args.get("selector").and_then(|v| v.as_str()) {
            Some(selector) => {
                let opts = commands::css::CssOptions {
                    computed: string_list(args.get("computed")),
                    ua_rules: args
                        .get("ua_rules")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                };
                commands::css::css_styles(client, session_id, selector, opts, req.format()).await
            }
            None => bail!("selector required"),
        },
        "configure-webauthn" => {
            let text = |k: &str| args.get(k).and_then(|v| v.as_str()).map(String::from);
            let flag = |k: &str| args.get(k).and_then(|v| v.as_bool());
            let params = commands::webauthn::WebAuthnParams {
                protocol: text("protocol"),
                transport: text("transport"),
                has_resident_key: flag("has_resident_key"),
                has_user_verification: flag("has_user_verification"),
                is_user_verified: flag("is_user_verified"),
                remove: flag("remove").unwrap_or(false),
            };
            commands::webauthn::configure_webauthn(
                client,
                session_id,
                Some(target_id),
                params,
                req.format(),
            )
            .await
        }
        "wait-for" => match args.get("text").and_then(|v| v.as_str()) {
            Some(text) => {
                let timeout = args
                    .get("timeout")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(30_000);
                commands::pages::wait_for(client, session_id, text, timeout).await
            }
            None => bail!("text required"),
        },
        "list-3p-tools" => {
            commands::third_party::list_3p_tools(client, session_id, req.format()).await
        }
        "execute-3p-tool" => match args.get("name").and_then(|v| v.as_str()) {
            Some(name) => {
                commands::third_party::execute_3p_tool(
                    client,
                    session_id,
                    name,
                    args.get("params").and_then(|v| v.as_str()),
                    req.format(),
                )
                .await
            }
            None => bail!("name required"),
        },
        "console" => {
            let duration = args.get("duration").and_then(|v| v.as_u64()).unwrap_or(0);
            let types: Vec<String> = args
                .get("type")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            commands::console::collect_console(client, session_id, duration, types, req.format())
                .await
        }
        "cookies" => {
            commands::cookies::cookies(
                client,
                session_id,
                &string_list(args.get("urls")),
                &string_list(args.get("names")),
                args.get("header")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                req.format(),
            )
            .await
        }
        "set-cookie" => {
            let cookies = commands::cookies::params_from_args(args)?;
            commands::cookies::set_cookies(client, session_id, cookies, req.format()).await
        }
        "delete-cookie" => {
            let name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("Missing 'name' argument"))?;
            commands::cookies::delete_cookies(
                client,
                session_id,
                name,
                args.get("domain").and_then(|v| v.as_str()),
                args.get("path").and_then(|v| v.as_str()),
                req.format(),
            )
            .await
        }
        "network" => {
            let duration = args.get("duration").and_then(|v| v.as_u64()).unwrap_or(0);
            let types: Vec<String> = args
                .get("type")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let flag = |name: &str| args.get(name).and_then(|v| v.as_bool()).unwrap_or(false);
            let headers = commands::network::Headers {
                request: flag("request_headers"),
                response: flag("response_headers"),
            };
            commands::network::collect_network(
                client,
                session_id,
                duration,
                types,
                headers,
                req.format(),
            )
            .await
        }
        "run-script" => {
            let a = script_exec_args(args)?;
            commands::evaluate::run_script(
                client,
                session_id,
                a.file_path,
                &a.script_args,
                req.format(),
                a.output,
                a.track_navigation,
            )
            .await
        }
        "adapter" => {
            let a = script_exec_args(args)?;
            let function_name = args
                .get("function_name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("function_name required"))?;

            commands::evaluate::run_adapter(
                client,
                session_id,
                a.file_path,
                function_name,
                &a.script_args,
                req.format(),
                a.output,
                a.track_navigation,
            )
            .await
        }
        _ => bail!("Unknown command: {cmd}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{SinkExt, StreamExt};
    use serde_json::Value;
    use tokio_tungstenite::tungstenite::Message;

    /// What the fake browser does with one call: send `events`, then the reply
    /// (its `result` or `error`), or no reply at all, as a page blocked by a
    /// dialog gives none.
    struct Answer {
        events: Vec<Value>,
        reply: Option<Value>,
    }

    fn reply(result: Value) -> Answer {
        Answer {
            events: Vec::new(),
            reply: Some(json!({"result": result})),
        }
    }

    /// The call refused, as Chrome refuses one with an ordinary CDP error.
    fn cdp_error(message: &str) -> Answer {
        Answer {
            events: Vec::new(),
            reply: Some(json!({"error": {"code": -32000, "message": message}})),
        }
    }

    fn value(v: &str) -> Answer {
        reply(json!({"result": {"type": "string", "value": v}}))
    }

    fn dialog_event(message: &str) -> Value {
        json!({
            "method": "Page.javascriptDialogOpening",
            "sessionId": "S1",
            "params": {"type": "alert", "message": message},
        })
    }

    /// The page opens a dialog while handling the call, so the call gets no reply.
    fn dialog(message: &str) -> Answer {
        Answer {
            events: vec![dialog_event(message)],
            reply: None,
        }
    }

    /// One tab, T1, which the daemon's persistent session S1 is attached to.
    fn usual(method: &str, params: &Value) -> Answer {
        match method {
            "Target.getTargets" => reply(json!({"targetInfos": [
                {"targetId": "T1", "type": "page", "title": "", "url": "https://a.test/"},
            ]})),
            "Target.attachToTarget" => reply(json!({"sessionId": "S2"})),
            "Runtime.evaluate" if params["expression"] == "window.location.href" => {
                value("https://a.test/")
            }
            _ => reply(json!({})),
        }
    }

    /// A client of a browser that answers each call with `answer(method,
    /// params)`. The task yields the calls it got, as `method@session`.
    async fn fake_browser(
        answer: impl Fn(&str, &Value) -> Answer + Send + 'static,
    ) -> (CdpClient, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let browser = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let mut calls = Vec::new();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let call: Value = serde_json::from_str(&text).unwrap();
                let method = call["method"].as_str().unwrap_or_default();
                let session = call["sessionId"].as_str().unwrap_or_default();
                calls.push(format!("{method}@{session}"));
                let answer = answer(method, &call["params"]);
                for event in answer.events {
                    ws.send(Message::Text(event.to_string())).await.unwrap();
                }
                if let Some(mut reply) = answer.reply {
                    reply["id"] = call["id"].clone();
                    reply["sessionId"] = json!(session);
                    ws.send(Message::Text(reply.to_string())).await.unwrap();
                }
            }
            calls
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}"), "Chrome")
            .await
            .unwrap();
        client.persistent_session = Some("S1".into());
        client.persistent_target_id = Some("T1".into());
        (client, browser)
    }

    async fn calls_made(
        client: CdpClient,
        browser: tokio::task::JoinHandle<Vec<String>>,
    ) -> Vec<String> {
        drop(client);
        browser.await.unwrap()
    }

    /// Removing the authenticator from a one-off session (the daemon could
    /// not attach its own) also drops the one saved for the tab, which the
    /// next attach would otherwise re-create.
    #[tokio::test]
    async fn removing_from_a_one_off_session_clears_the_saved_authenticator() {
        let (mut client, browser) = fake_browser(|_, _| reply(json!({}))).await;
        let saved = crate::cdp::VirtualAuthenticator {
            id: "A1".into(),
            options: crate::cdp::AuthenticatorOptions {
                protocol: "ctap2".into(),
                transport: "internal".into(),
                has_resident_key: true,
                has_user_verification: true,
                is_user_verified: true,
            },
        };
        client.emulation_saved.insert(
            "T2".into(),
            crate::cdp::TabEmulation {
                webauthn: Some(saved.clone()),
                ..Default::default()
            },
        );
        client.webauthn = Some(saved);
        let params = commands::webauthn::WebAuthnParams {
            remove: true,
            ..Default::default()
        };
        let removed = commands::webauthn::configure_webauthn(
            &mut client,
            "ONE-OFF",
            Some("T2"),
            params,
            crate::format::OutputFormat::Text,
        )
        .await
        .unwrap();
        assert_eq!(removed.output, "Removed the virtual authenticator.");
        assert!(client.emulation_saved["T2"].webauthn.is_none());
        // The persistent session's own authenticator, on T1, stays.
        assert!(client.webauthn.is_some());
        calls_made(client, browser).await;
    }

    fn request(command: &str, args: Value) -> DaemonRequest {
        serde_json::from_value(json!({"command": command, "args": args})).unwrap()
    }

    fn is_dialog(error: &anyhow::Error) -> bool {
        error.downcast_ref::<crate::cdp::DialogOpen>().is_some()
    }

    /// The error a command was expected to fail with.
    fn failure(result: Result<CommandResult>) -> anyhow::Error {
        match result {
            Ok(r) => panic!("expected a failure, got: {}", r.output),
            Err(e) => e,
        }
    }

    /// `fill`'s check of what the element is, which changes nothing.
    fn fill_check(expr: &str) -> bool {
        expr.contains("const kind") && !expr.contains("dispatchEvent")
    }

    /// `fill`'s evaluation that sets a select, checkbox or textarea.
    fn fill_set(expr: &str) -> bool {
        expr.contains("const kind") && expr.contains("dispatchEvent")
    }

    /// A mouseover handler's dialog stops the click before the button is
    /// pressed, so reporting a click would be false, and a retry is safe.
    #[tokio::test]
    async fn a_dialog_from_moving_the_pointer_fails_the_click() {
        let (mut client, browser) = fake_browser(|method, params| match method {
            "Input.dispatchMouseEvent" if params["type"] == "mouseMoved" => dialog("hovered"),
            _ => usual(method, params),
        })
        .await;
        let click = request("click-at", json!({"x": 5, "y": 5}));
        let error = failure(execute_command(&mut client, &click).await);
        assert!(is_dialog(&error), "{error:#}");
        assert!(
            format!("{error:#}").starts_with(
                "Moving the pointer there opened a dialog, so the click was not sent: A javascript \
                 dialog is open (alert: hovered)"
            ),
            "{error:#}"
        );
        let calls = calls_made(client, browser).await;
        let mouse_events = calls
            .iter()
            .filter(|c| c.starts_with("Input.dispatchMouseEvent"));
        assert_eq!(mouse_events.count(), 1, "{calls:?}");
    }

    /// A dialog from the press reaches the page but stops the click before
    /// `mouseReleased`; a dialog from the release is the completed click's
    /// outcome. Neither should be retried blindly.
    #[tokio::test]
    async fn a_dialog_from_pressing_or_clicking_reports_what_finished() {
        for (step, expected) in [
            (
                "mousePressed",
                "Pressed at (5, 5), and the page opened an alert dialog",
            ),
            (
                "mouseReleased",
                "Clicked, and the page opened an alert dialog",
            ),
        ] {
            let (mut client, browser) = fake_browser(move |method, params| match method {
                "Input.dispatchMouseEvent" if params["type"] == step => dialog("clicked"),
                _ => usual(method, params),
            })
            .await;
            let result =
                execute_command(&mut client, &request("click-at", json!({"x": 5, "y": 5})))
                    .await
                    .expect("the page got the click");
            assert!(
                result.output.starts_with(expected),
                "{step}: {}",
                result.output
            );
            if step == "mousePressed" {
                assert!(
                    result.output.contains("click did not finish"),
                    "{}",
                    result.output
                );
            }
            calls_made(client, browser).await;
        }
    }

    /// The page can disable an option between the check and the selection,
    /// so the evaluation that selects checks again.
    #[tokio::test]
    async fn an_option_refused_when_it_is_selected_fails_the_click() {
        let (mut client, browser) = fake_browser(|method, params| {
            let expr = params["expression"].as_str().unwrap_or_default();
            match method {
                "Runtime.evaluate" if expr.contains("return 'option'") => value("option"),
                "Runtime.evaluate" if expr.contains("return 'selected'") => {
                    value("select_disabled")
                }
                _ => usual(method, params),
            }
        })
        .await;
        let click = request("click", json!({"selector": "#b"}));
        let error = failure(execute_command(&mut client, &click).await);
        assert_eq!(
            error.to_string(),
            "Cannot click option in disabled select: #b"
        );
        calls_made(client, browser).await;
    }

    /// The button is the one asked for, and the page sees it held down only
    /// while it is.
    #[tokio::test]
    async fn a_click_presses_the_button_asked_for() {
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = sent.clone();
        let (mut client, browser) = fake_browser(move |method, params| {
            if method == "Input.dispatchMouseEvent" && params["type"] != "mouseMoved" {
                let press = (params["button"].clone(), params["buttons"].clone());
                seen.lock().unwrap().push(press);
            }
            if method == "Page.getFrameTree" {
                return reply(json!({"frameTree": {"frame": {"id": "F", "loaderId": "L"}}}));
            }
            usual(method, params)
        })
        .await;
        for (button, report) in [
            (None, "Clicked at (5, 6)"),
            (Some("right"), "Right-clicked at (5, 6)"),
            (Some("middle"), "Middle-clicked at (5, 6)"),
        ] {
            let mut args = json!({"x": 5, "y": 6});
            if let Some(button) = button {
                args["button"] = json!(button);
            }
            let result = execute_command(&mut client, &request("click-at", args))
                .await
                .unwrap();
            assert_eq!(result.output, report);
        }
        for unknown in [json!("side"), json!(2)] {
            let args = json!({"x": 5, "y": 6, "button": unknown});
            let error = failure(execute_command(&mut client, &request("click-at", args)).await);
            let says = format!("Unknown mouse button {unknown}");
            assert!(error.to_string().contains(&says), "{error}");
        }
        assert_eq!(
            *sent.lock().unwrap(),
            [
                (json!("left"), json!(1)),
                (json!("left"), json!(0)),
                (json!("right"), json!(2)),
                (json!("right"), json!(0)),
                (json!("middle"), json!(4)),
                (json!("middle"), json!(0)),
            ]
        );
        calls_made(client, browser).await;
    }

    /// An option is selected from script, which has no other button to press.
    #[tokio::test]
    async fn an_option_takes_only_a_left_click() {
        let (mut client, browser) = fake_browser(|method, params| {
            let expr = params["expression"].as_str().unwrap_or_default();
            match method {
                "Runtime.evaluate" if expr.contains("return 'option'") => value("option"),
                _ => usual(method, params),
            }
        })
        .await;
        let click = request("click", json!({"selector": "#o", "button": "right"}));
        let error = failure(execute_command(&mut client, &click).await);
        assert!(
            error.to_string().contains("not right-clicked: #o"),
            "{error}"
        );
        calls_made(client, browser).await;
    }

    /// The check that comes first changes nothing, so a dialog that blocks it
    /// was not opened by the fill: the command fails before setting anything.
    #[tokio::test]
    async fn a_dialog_that_blocks_the_check_fails_the_fill() {
        let (mut client, browser) = fake_browser(|method, params| {
            let expr = params["expression"].as_str().unwrap_or_default();
            match method {
                "Runtime.evaluate" if fill_check(expr) => dialog("already open"),
                _ => usual(method, params),
            }
        })
        .await;
        let fill = request("fill", json!({"selector": "#q", "value": "hello"}));
        let error = failure(execute_command(&mut client, &fill).await);
        assert!(is_dialog(&error), "{error:#}");
        let calls = calls_made(client, browser).await;
        // The page's URL, then the check, and nothing after it.
        let evaluations = calls.iter().filter(|c| c.starts_with("Runtime.evaluate"));
        assert_eq!(evaluations.count(), 2, "{calls:?}");
    }

    /// The page can change the element between the check and the fill, so
    /// the evaluation that fills checks again.
    #[tokio::test]
    async fn an_option_gone_by_the_time_it_is_set_fails_the_fill() {
        let (mut client, browser) = fake_browser(|method, params| {
            let expr = params["expression"].as_str().unwrap_or_default();
            match method {
                "Runtime.evaluate" if fill_check(expr) => value("select"),
                "Runtime.evaluate" if fill_set(expr) => value("option_not_found"),
                _ => usual(method, params),
            }
        })
        .await;
        let fill = request("fill", json!({"selector": "#s", "value": "b"}));
        let error = failure(execute_command(&mut client, &fill).await);
        assert_eq!(
            error.to_string(),
            "Could not find option with text or value 'b' in select element: #s"
        );
        calls_made(client, browser).await;
    }

    /// Focusing a text field only gets it ready: a dialog from its focus
    /// handler means the value never went in, so `fill` must not report it.
    #[tokio::test]
    async fn a_dialog_from_focusing_the_field_fails_the_fill() {
        let (mut client, browser) = fake_browser(|method, params| {
            let expr = params["expression"].as_str().unwrap_or_default();
            match method {
                "Runtime.evaluate" if fill_check(expr) => value("text"),
                "Runtime.evaluate" if expr.contains("el.focus()") => dialog("focused"),
                _ => usual(method, params),
            }
        })
        .await;
        let fill = request("fill", json!({"selector": "#q", "value": "hello"}));
        let error = failure(execute_command(&mut client, &fill).await);
        assert!(is_dialog(&error), "{error:#}");
        assert!(
            format!("{error:#}").starts_with(
                "Focusing or clearing the field opened a dialog, so the value was not entered"
            ),
            "{error:#}"
        );
        let calls = calls_made(client, browser).await;
        assert!(
            !calls.iter().any(|c| c.starts_with("Input.insertText")),
            "{calls:?}"
        );
    }

    /// A textarea's value is set by the same evaluation that fires `change`,
    /// so a dialog from its handler comes after the fill.
    #[tokio::test]
    async fn a_dialog_after_the_value_is_set_reports_the_fill() {
        let (mut client, browser) = fake_browser(|method, params| {
            let expr = params["expression"].as_str().unwrap_or_default();
            match method {
                "Runtime.evaluate" if fill_check(expr) => value("textarea"),
                "Runtime.evaluate" if fill_set(expr) => dialog("changed"),
                _ => usual(method, params),
            }
        })
        .await;
        let result = execute_command(
            &mut client,
            &request("fill", json!({"selector": "textarea", "value": "hello"})),
        )
        .await
        .expect("the value is set");
        assert!(
            result
                .output
                .starts_with("Filled, and the page opened an alert dialog"),
            "{}",
            result.output
        );
        calls_made(client, browser).await;
    }

    /// Chrome sets the file before firing `change`, so a dialog from the
    /// handler means the file is set; an error would invite a second upload.
    #[tokio::test]
    async fn a_dialog_from_a_file_inputs_change_handler_reports_the_fill() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "hello").unwrap();
        let (mut client, browser) = fake_browser(|method, params| {
            let expr = params["expression"].as_str().unwrap_or_default();
            match method {
                "Runtime.evaluate" if fill_check(expr) => value("file_input"),
                "Runtime.evaluate" if expr.starts_with("document.querySelector") => {
                    reply(json!({"result": {"type": "object", "objectId": "O1"}}))
                }
                "DOM.setFileInputFiles" => dialog("file changed"),
                _ => usual(method, params),
            }
        })
        .await;
        let args = json!({"selector": "#f", "value": file.to_str().unwrap()});
        let result = execute_command(&mut client, &request("fill", args))
            .await
            .expect("the file is set");
        assert!(
            result
                .output
                .starts_with("Filled, and the page opened an alert dialog: \"file changed\""),
            "{}",
            result.output
        );
        calls_made(client, browser).await;
    }

    /// A browser whose page T1 opened a dialog while nothing was reading: the
    /// event waits ahead of the next reply, the target lookup's.
    fn dialog_while_idle(targets: Value) -> impl Fn(&str, &Value) -> Answer + Send + 'static {
        let lookups = std::sync::atomic::AtomicUsize::new(0);
        move |method, params| match method {
            "Target.getTargets" => Answer {
                events: if lookups.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    vec![dialog_event("later")]
                } else {
                    Vec::new()
                },
                reply: Some(json!({"result": {"targetInfos": targets}})),
            },
            "Runtime.evaluate" if params["expression"] == "'done'" => value("done"),
            _ => usual(method, params),
        }
    }

    #[tokio::test]
    async fn the_first_recovery_request_handles_a_dialog_that_opened_while_idle() {
        let page = json!([{"targetId": "T1", "type": "page", "url": "https://a.test/"}]);
        let (mut client, browser) = fake_browser(dialog_while_idle(page.clone())).await;
        let recover = request(
            "evaluate",
            json!({"expression": "'done'", "dialog_action": "accept"}),
        );
        let result = execute_command(&mut client, &recover)
            .await
            .expect("--dialog-action handles the dialog");
        assert_eq!(result.output, "done");
        let calls = calls_made(client, browser).await;
        assert!(
            calls.contains(&"Page.handleJavaScriptDialog@S1".to_string()),
            "{calls:?}"
        );

        // Without an action, the dialog still fails a command on that page at once.
        let (mut client, browser) = fake_browser(dialog_while_idle(page)).await;
        let plain = request("evaluate", json!({"expression": "'done'"}));
        let error = failure(execute_command(&mut client, &plain).await);
        assert!(is_dialog(&error), "{error:#}");
        calls_made(client, browser).await;
    }

    /// The dialog is on T1 and the command is for T2: T2 isn't blocked, and
    /// the action meant for T2 must not answer T1's dialog.
    #[tokio::test]
    async fn a_dialog_on_another_page_neither_fails_the_command_nor_takes_its_action() {
        let pages = json!([
            {"targetId": "T1", "type": "page", "url": "https://a.test/"},
            {"targetId": "T2", "type": "page", "url": "https://b.test/"},
        ]);
        let (mut client, browser) = fake_browser(dialog_while_idle(pages)).await;
        let mut other = request(
            "evaluate",
            json!({"expression": "'done'", "dialog_action": "accept"}),
        );
        other.target = Some("T2".into());
        let result = execute_command(&mut client, &other)
            .await
            .expect("T2 answers");
        assert_eq!(result.output, "done");
        let calls = calls_made(client, browser).await;
        assert!(
            !calls
                .iter()
                .any(|c| c.starts_with("Page.handleJavaScriptDialog")),
            "{calls:?}"
        );
    }

    /// The page turns the text field into a select once `fill` has looked at
    /// it: the step that types repeats the check before touching the field.
    #[tokio::test]
    async fn a_field_no_longer_text_is_not_typed_into() {
        let (mut client, browser) = fake_browser(|method, params| {
            let expr = params["expression"].as_str().unwrap_or_default();
            let rechecked = |e: &str| {
                let check = e.find("if (kind !== 'text') return kind;");
                check.is_some_and(|c| e.find("el.focus()").is_some_and(|f| c < f))
            };
            match method {
                "Runtime.evaluate" if fill_check(expr) => value("text"),
                "Runtime.evaluate" if rechecked(expr) => value("select"),
                "Runtime.evaluate" if expr.contains("el.focus()") => value("ready"),
                _ => usual(method, params),
            }
        })
        .await;
        let fill = request("fill", json!({"selector": "#q", "value": "hello"}));
        let error = failure(execute_command(&mut client, &fill).await);
        assert_eq!(
            error.to_string(),
            "The page changed the element before it could be filled: #q"
        );
        let calls = calls_made(client, browser).await;
        assert!(
            !calls.iter().any(|c| c.starts_with("Input.insertText")),
            "{calls:?}"
        );
    }

    /// A browser whose tab T1 refuses the daemon's own session (an ordinary
    /// CDP error while setting it up), so commands on T1 run on a one-off
    /// session, S2 again here, that is detached when they end.
    fn persistent_setup_refused(
        answer: impl Fn(&str, &Value) -> Option<Answer> + Send + 'static,
    ) -> impl Fn(&str, &Value) -> Answer + Send + 'static {
        move |method, params| match method {
            "Network.enable" => cdp_error("Not allowed"),
            _ => answer(method, params).unwrap_or_else(|| usual(method, params)),
        }
    }

    async fn without_the_daemons_session(
        answer: impl Fn(&str, &Value) -> Answer + Send + 'static,
    ) -> (CdpClient, tokio::task::JoinHandle<Vec<String>>) {
        let (mut client, browser) = fake_browser(answer).await;
        client.persistent_session = None;
        client.persistent_target_id = None;
        (client, browser)
    }

    /// Chrome tells only the session that saw a dialog open, and the one-off
    /// session is gone once the command ends, so the report must not send the
    /// caller to `--dialog-action`. It still reports the press.
    #[tokio::test]
    async fn a_dialog_from_an_input_on_a_one_off_session_is_left_to_a_person() {
        let (mut client, browser) =
            without_the_daemons_session(persistent_setup_refused(|method, params| {
                (method == "Input.dispatchMouseEvent" && params["type"] == "mousePressed")
                    .then(|| dialog("clicked"))
            }))
            .await;
        let click = request("click-at", json!({"x": 5, "y": 5}));
        let result = execute_command(&mut client, &click)
            .await
            .expect("the page got the click");
        assert!(
            result
                .output
                .starts_with("Pressed at (5, 5), and the page opened an alert dialog:"),
            "{}",
            result.output
        );
        assert!(
            result.output.contains("click did not finish"),
            "{}",
            result.output
        );
        assert!(
            result.output.ends_with(
                "no later command can handle the dialog: a person has to close it, or \
                 `close-page` closes the tab."
            ),
            "{}",
            result.output
        );
        assert!(
            !result.output.contains("--dialog-action"),
            "{}",
            result.output
        );
        let calls = calls_made(client, browser).await;
        // The daemon's own session, refused, then the one-off one.
        assert!(
            calls.contains(&"Network.enable@S2".to_string()),
            "{calls:?}"
        );
        let attaches = calls.iter().filter(|c| *c == "Target.attachToTarget@");
        assert_eq!(attaches.count(), 2, "{calls:?}");
    }

    /// A one-off session has no saved mocks. Reporting its empty active list
    /// would falsely answer "no mocks" for a tab whose mocks the daemon still
    /// holds and can restore on its next attach.
    #[tokio::test]
    async fn listing_mocks_without_the_daemon_does_not_report_an_empty_list() {
        let (mut client, browser) =
            without_the_daemons_session(persistent_setup_refused(|_, _| None)).await;
        let list = request("mock-network", json!({}));
        let error = failure(execute_command(&mut client, &list).await);
        assert!(
            error
                .to_string()
                .contains("needs the daemon's long-lived session"),
            "{error:#}"
        );
        calls_made(client, browser).await;
    }

    fn print_saved_for_t1(client: &mut CdpClient) {
        client.emulation_saved.insert(
            "T1".into(),
            crate::cdp::TabEmulation {
                media: Some(crate::cdp::MediaOverride {
                    media: Some("print".into()),
                    features: Vec::new(),
                }),
                ..Default::default()
            },
        );
    }

    /// T1's media override waits for the daemon's next session on the tab,
    /// which would put it back: clearing it on a one-off session clears that.
    #[tokio::test]
    async fn clearing_media_on_a_one_off_session_clears_what_the_tab_keeps() {
        let (mut client, browser) =
            without_the_daemons_session(persistent_setup_refused(|_, _| None)).await;
        print_saved_for_t1(&mut client);
        let clear = request("emulate", json!({"clear_media": true}));
        let result = execute_command(&mut client, &clear).await.expect("cleared");
        assert_eq!(result.output, "Media emulation cleared");
        let saved = client.emulation_saved.get("T1");
        assert!(saved.is_none_or(|s| s.media.is_none()), "{saved:?}");
        let calls = calls_made(client, browser).await;
        assert!(
            calls.contains(&"Emulation.setEmulatedMedia@S2".to_string()),
            "{calls:?}"
        );
    }

    /// Nothing applies T1's override on a one-off session, but the daemon
    /// still keeps it: the report must say so rather than "no overrides".
    #[tokio::test]
    async fn a_one_off_session_reports_the_tabs_saved_media_as_not_applied() {
        let (mut client, browser) =
            without_the_daemons_session(persistent_setup_refused(|_, _| None)).await;
        print_saved_for_t1(&mut client);
        let status = request("emulate", json!({}));
        let result = execute_command(&mut client, &status).await.expect("status");
        assert_eq!(
            result.output,
            "Media: print (saved for this tab, not applied: the daemon could not attach to it \
             this time)"
        );
        calls_made(client, browser).await;
    }

    /// Two workers can use the same request ID, so each one's requests are
    /// put together from its own events, and say whose they are.
    #[tokio::test]
    async fn worker_requests_are_kept_apart() {
        let attached = std::sync::atomic::AtomicUsize::new(0);
        let (mut client, browser) = fake_browser(move |method, params| match method {
            "Target.getTargets" => reply(json!({"targetInfos": [
                {"targetId": "W1", "type": "service_worker", "url": "chrome-extension://one/sw.js"},
                {"targetId": "W2", "type": "service_worker", "url": "chrome-extension://two/sw.js"},
                {"targetId": "W3", "type": "service_worker", "url": "https://a.test/sw.js"},
            ]})),
            "Target.attachToTarget" => {
                reply(json!({"sessionId": params["targetId"].as_str().unwrap().replace('W', "S-")}))
            }
            "Network.enable" => {
                let n = 1 + attached.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let event = |method: &str, params: Value| {
                    json!({"method": method, "sessionId": format!("S-{n}"), "params": params})
                };
                let request = json!({"url": format!("https://api.test/{n}"), "method": "GET"});
                let mut answer = reply(json!({}));
                answer.events = vec![
                    event(
                        "Network.requestWillBeSent",
                        json!({"requestId": "7", "type": "Fetch", "request": request}),
                    ),
                    event(
                        "Network.responseReceived",
                        json!({"requestId": "7", "response": {"status": 200 + n}}),
                    ),
                ];
                answer
            }
            _ => usual(method, params),
        })
        .await;
        let mut watch = request("sw-network", json!({"duration": 50}));
        let text = execute_command(&mut client, &watch).await.unwrap().output;
        assert!(
            text.contains("chrome-extension://one/sw.js\nSTATUS"),
            "{text}"
        );
        watch.json_output = true;
        watch.args["extension_id"] = json!("nobody");
        let none = execute_command(&mut client, &watch).await.unwrap().output;
        let none: Value = serde_json::from_str(&none).unwrap();
        assert_eq!(none["requests"], json!([]));
        assert_eq!(
            none["warnings"],
            json!(["No extension service workers found."])
        );
        calls_made(client, browser).await;

        let made: Vec<_> = text.lines().filter(|l| l.contains("GET")).collect();
        assert_eq!(made.len(), 2, "{text}");
        for (line, n) in made.iter().zip(1..) {
            assert!(line.starts_with(&format!("20{n} ")), "{line}");
            assert!(line.ends_with(&format!("/{n}")), "{line}");
        }
    }

    /// Two tabs, T1 with the daemon's session on it and T2.
    fn two_tabs(method: &str, params: &Value) -> Answer {
        match method {
            "Target.getTargets" => reply(json!({"targetInfos": [
                {"targetId": "T1", "type": "page", "url": "https://a.test/"},
                {"targetId": "T2", "type": "page", "url": "https://b.test/"},
            ]})),
            _ => usual(method, params),
        }
    }

    /// Each tab shows its clicks or doesn't, however often the daemon moves
    /// its session between them.
    #[tokio::test]
    async fn shown_clicks_belong_to_their_tab() {
        let set = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = set.clone();
        let (mut client, browser) = fake_browser(move |method, params| {
            if method == "Page.setInputVisualization" {
                seen.lock().unwrap().push(params["clicks"].clone());
            }
            two_tabs(method, params)
        })
        .await;
        let on = |target: &str, args: Value| DaemonRequest {
            target: Some(target.into()),
            ..request("emulate", args)
        };
        for (tab, args, says) in [
            (
                "T1",
                json!({"show_clicks": true}),
                "Clicks shown on the page",
            ),
            ("T2", json!({}), "No emulation overrides active."),
            ("T1", json!({}), "Clicks: shown on the page"),
            ("T1", json!({"hide_clicks": true}), "Clicks no longer shown"),
            ("T1", json!({}), "No emulation overrides active."),
        ] {
            let result = execute_command(&mut client, &on(tab, args)).await.unwrap();
            assert_eq!(result.output, says);
        }
        // Asked for, restored on the way back to T1, and turned off.
        assert_eq!(*set.lock().unwrap(), [true, true, false]);
        calls_made(client, browser).await;
    }

    /// A page the browser unloaded is loaded before anything else is asked of
    /// it: until then it answers nothing, or from an empty document. Commands
    /// that only name the tab leave it alone.
    #[tokio::test]
    async fn an_unloaded_page_is_loaded_before_the_command() {
        let (mut client, browser) = fake_browser(|method, params| match method {
            "Target.getTargets" => reply(json!({"targetInfos": [
                {"targetId": "T1", "type": "page", "url": "https://a.test/"},
                {"targetId": "B1", "type": "tab", "subtype": "unloaded", "url": "https://a.test/"},
            ]})),
            "Runtime.evaluate" if params["expression"] == "document.readyState" => {
                value("complete")
            }
            _ => usual(method, params),
        })
        .await;
        client.persistent_session = None;
        client.persistent_target_id = None;

        let list = request("list-pages", json!({}));
        let list = execute_command(&mut client, &list).await.unwrap();
        assert!(list.output.ends_with("https://a.test/ [unloaded]\n"));
        let evaluate = request("evaluate", json!({"expression": "1"}));
        let result = execute_command(&mut client, &evaluate).await.unwrap();
        assert_eq!(result.notes, [commands::pages::LOADED_NOTE]);
        let close = request("close-page", json!({}));
        execute_command(&mut client, &close).await.unwrap();

        let calls = calls_made(client, browser).await;
        let position = |call: &str| calls.iter().position(|c| c.starts_with(call)).unwrap();
        assert!(position("Page.reload") < position("Network.enable"));
        let reloads = calls.iter().filter(|c| c.starts_with("Page.reload"));
        assert_eq!(reloads.count(), 1, "{calls:?}");
    }

    /// Going to another URL needs the unloaded page to answer, not to finish
    /// loading: one that never does must not keep the tab from leaving it.
    #[tokio::test]
    async fn an_unloaded_page_that_never_finishes_loading_can_be_left() {
        let gone = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (mut client, browser) = fake_browser(move |method, params| match method {
            "Target.getTargets" => reply(json!({"targetInfos": [
                {"targetId": "T2", "type": "page", "url": "https://a.test/"},
                {"targetId": "B2", "type": "tab", "subtype": "unloaded", "url": "https://a.test/"},
            ]})),
            "Page.navigate" => {
                gone.store(true, std::sync::atomic::Ordering::Relaxed);
                reply(json!({"frameId": "T2"}))
            }
            "Runtime.evaluate" if params["expression"] == "document.readyState" => {
                value(match gone.load(std::sync::atomic::Ordering::Relaxed) {
                    true => "complete",
                    false => "loading",
                })
            }
            _ => usual(method, params),
        })
        .await;
        let away = request("navigate", json!({"url": "https://b.test/"}));
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            execute_command(&mut client, &away),
        );
        let result = result.await.expect("waited for the old page").unwrap();
        assert_eq!(result.navigated_to.as_deref(), Some("https://b.test/"));
        let calls = calls_made(client, browser).await;
        let position = |call: &str| calls.iter().position(|c| c.starts_with(call)).unwrap();
        assert!(position("Page.reload") < position("Page.navigate"));
    }

    /// Rules set on a tab before the browser unloaded it hold for the page's
    /// own first requests, so they are back before it loads. Without them it
    /// doesn't load, or those requests would reach the real server.
    #[tokio::test]
    async fn an_unloaded_page_gets_its_rules_back_before_it_loads() {
        for refused in [false, true] {
            let (mut client, browser) = fake_browser(move |method, params| match method {
                "Target.getTargets" => reply(json!({"targetInfos": [
                    {"targetId": "T2", "type": "page", "url": "https://a.test/"},
                    {"targetId": "B2", "type": "tab", "subtype": "unloaded", "url": "https://a.test/"},
                ]})),
                "Network.setBlockedURLs" if refused => cdp_error("Rules refused"),
                "Runtime.evaluate" if params["expression"] == "document.readyState" => {
                    value("complete")
                }
                _ => usual(method, params),
            })
            .await;
            client.emulation_saved.insert(
                "T2".into(),
                crate::cdp::TabEmulation {
                    blocklist: vec!["*.png".into()],
                    ..Default::default()
                },
            );
            let evaluate = request("evaluate", json!({"expression": "1"}));
            let result = execute_command(&mut client, &evaluate).await;
            if refused {
                let error = format!("{:#}", failure(result));
                assert!(error.contains("not loaded again"), "{error}");
                assert!(error.contains("Rules refused"), "{error}");
            } else {
                assert_eq!(result.unwrap().notes, [commands::pages::LOADED_NOTE]);
            }
            let calls = calls_made(client, browser).await;
            let position = |call: &str| calls.iter().position(|c| c.starts_with(call));
            let blocked = position("Network.setBlockedURLs").unwrap();
            assert_eq!(
                position("Page.reload").map(|reload| blocked < reload),
                (!refused).then_some(true),
                "{calls:?}"
            );
        }
    }

    /// When a page can't be loaded, that is what the command reports, even if
    /// the session used for it can't be closed either.
    #[tokio::test]
    async fn a_page_that_cannot_be_loaded_says_why() {
        let (mut client, browser) = fake_browser(|method, params| match method {
            "Target.getTargets" => reply(json!({"targetInfos": [
                {"targetId": "T1", "type": "page", "url": "https://a.test/"},
                {"targetId": "B1", "type": "tab", "subtype": "unloaded", "url": "https://a.test/"},
            ]})),
            "Page.reload" => cdp_error("Reload refused"),
            "Target.detachFromTarget" => cdp_error("No session with given id"),
            _ => usual(method, params),
        })
        .await;
        client.persistent_session = None;
        client.persistent_target_id = None;
        let evaluate = request("evaluate", json!({"expression": "1"}));
        let error = failure(execute_command(&mut client, &evaluate).await);
        assert!(format!("{error:#}").contains("Reload refused"), "{error:#}");
        calls_made(client, browser).await;
    }

    /// Without the daemon, the session that saw the dialog open ends with the
    /// command, so the report can't send the caller to `--dialog-action`.
    #[test]
    fn the_report_on_a_dialog_says_who_can_handle_it() {
        let opened = || {
            anyhow::Error::new(crate::cdp::DialogOpen {
                dialog_type: "confirm".into(),
                message: "Delete?".into(),
            })
        };
        let daemon = dialog_opened_by_input("click", true, opened(), HANDLE_DIALOG_NEXT).unwrap();
        assert_eq!(
            daemon.output,
            "Clicked, and the page opened a confirm dialog: \"Delete?\". Steps after it opened did \
             not run. The page is paused until the dialog is handled: run `evaluate \
             --dialog-action accept|dismiss|<prompt text> true` on this page next."
        );
        let direct = dialog_opened_by_input("fill", true, opened(), DIRECT_DIALOG_NEXT).unwrap();
        assert!(
            direct.output.starts_with("Filled, and the page opened"),
            "{}",
            direct.output
        );
        assert!(
            direct
                .output
                .ends_with("a person has to close it, or `close-page` closes the tab."),
            "{}",
            direct.output
        );
        assert!(
            !direct.output.contains("--dialog-action"),
            "{}",
            direct.output
        );

        // Before the action was sent, or for a command that isn't input, it
        // stays a failure.
        assert!(dialog_opened_by_input("click", false, opened(), DIRECT_DIALOG_NEXT).is_err());
        assert!(dialog_opened_by_input("evaluate", true, opened(), DIRECT_DIALOG_NEXT).is_err());
    }

    /// A press-only dialog is reported as a press, and the recovery guidance
    /// still comes from the mode running the command.
    #[test]
    fn a_press_only_dialog_keeps_the_modes_guidance() {
        let opened = || {
            anyhow::Error::new(crate::cdp::DialogOpen {
                dialog_type: "alert".into(),
                message: "hi".into(),
            })
            .context(crate::commands::input::PressOnlyDialog { x: 5.0, y: 10.0 })
        };
        let daemon =
            dialog_opened_by_input("click-at", true, opened(), HANDLE_DIALOG_NEXT).unwrap();
        assert!(daemon
            .output
            .starts_with("Pressed at (5, 10), and the page opened"));
        assert!(daemon.output.contains("click did not finish"));
        assert!(!daemon.output.contains("Clicked"));
        assert!(daemon.output.contains("run `evaluate --dialog-action"));

        let direct =
            dialog_opened_by_input("click-at", true, opened(), DIRECT_DIALOG_NEXT).unwrap();
        assert!(!direct.output.contains("--dialog-action"));
        assert!(direct
            .output
            .contains("no later command can handle the dialog"));
    }

    /// A dialog from the submit key's own handler must not be reported as a
    /// skipped key, or the caller would press it a second time.
    #[test]
    fn a_submit_key_dialog_does_not_say_the_key_was_skipped() {
        let opened = || {
            anyhow::Error::new(crate::cdp::DialogOpen {
                dialog_type: "alert".into(),
                message: "Submitted".into(),
            })
        };
        let during_insertion =
            dialog_opened_by_input("type-text", true, opened(), HANDLE_DIALOG_NEXT).unwrap();
        assert!(
            during_insertion
                .output
                .contains("(--submit-key did not run)"),
            "{}",
            during_insertion.output
        );

        let from_key = dialog_opened_by_input(
            "type-text",
            true,
            opened().context(crate::commands::input::SubmitKeyDialog),
            HANDLE_DIALOG_NEXT,
        )
        .unwrap();
        assert!(
            from_key
                .output
                .contains("so its outcome is unconfirmed; do not press it again"),
            "{}",
            from_key.output
        );
        assert!(
            !from_key.output.contains("did not run"),
            "{}",
            from_key.output
        );
    }

    /// A page dialog and `--block-url` in one command: the dialog must be
    /// dismissed before `Network.enable`, or the rule change fails first and
    /// leaves the pattern in the stored list.
    #[tokio::test]
    async fn a_blocklist_change_settles_the_open_dialog_first() {
        let page = json!([{"targetId": "T1", "type": "page", "url": "https://a.test/"}]);
        let (mut client, browser) = fake_browser(dialog_while_idle(page)).await;
        let mut blocklisted = request(
            "evaluate",
            json!({"expression": "'done'", "dialog_action": "dismiss"}),
        );
        blocklisted.block_url = vec!["*.png".into()];
        let result = execute_command(&mut client, &blocklisted)
            .await
            .expect("the dialog is dismissed before the rules");
        assert_eq!(result.output, "done");
        assert!(client.blocklist.contains(&"*.png".to_string()));
        let calls = calls_made(client, browser).await;
        let handled = calls
            .iter()
            .position(|c| c == "Page.handleJavaScriptDialog@S1")
            .expect("the dialog was handled");
        let blocked = calls
            .iter()
            .position(|c| c == "Network.setBlockedURLs@S1")
            .expect("the rule was applied");
        assert!(handled < blocked, "{calls:?}");
    }

    /// A rule Chrome refused must not stay in the daemon's blocklist.
    #[tokio::test]
    async fn a_refused_blocklist_rule_is_not_kept() {
        let (mut client, browser) = fake_browser(|method, params| {
            if method == "Network.setBlockedURLs"
                && params["urls"]
                    .as_array()
                    .is_some_and(|urls| urls.iter().any(|u| u == "*.png"))
            {
                cdp_error("refused")
            } else {
                usual(method, params)
            }
        })
        .await;
        let mut blocklisted = request("evaluate", json!({"expression": "'done'"}));
        blocklisted.block_url = vec!["*.png".into()];
        let error = failure(execute_command(&mut client, &blocklisted).await);
        assert!(error.to_string().contains("refused"), "{error:#}");
        assert!(
            !client.blocklist.contains(&"*.png".to_string()),
            "the rule Chrome never got is not kept"
        );
        calls_made(client, browser).await;
    }

    /// A rule whose reply never arrived may already be in Chrome (the dialog
    /// opens after the write). Restoring `previous` would claim a rollback the
    /// browser never made, so the daemon keeps the new list.
    #[tokio::test]
    async fn an_unconfirmed_blocklist_rule_is_not_rolled_back() {
        let (mut client, browser) = fake_browser(|method, params| {
            if method == "Network.setBlockedURLs"
                && params["urls"]
                    .as_array()
                    .is_some_and(|urls| urls.iter().any(|u| u == "*.png"))
            {
                dialog("later")
            } else {
                usual(method, params)
            }
        })
        .await;
        let mut blocklisted = request("evaluate", json!({"expression": "'done'"}));
        blocklisted.block_url = vec!["*.png".into()];
        let error = failure(execute_command(&mut client, &blocklisted).await);
        assert!(is_dialog(&error), "{error:#}");
        assert!(
            client.blocklist.contains(&"*.png".to_string()),
            "the rule may be in Chrome, so no rollback may be claimed"
        );
        calls_made(client, browser).await;
    }

    /// A dialog opened while `Network.enable` waited means the rule write was
    /// never reached. The unapplied rule must not stay in the stored list,
    /// which a later recovery command or attach would apply unexpectedly.
    #[tokio::test]
    async fn a_rule_never_written_because_enable_hit_a_dialog_is_rolled_back() {
        let (mut client, browser) = fake_browser(|method, params| {
            if method == "Network.enable" {
                dialog("during-enable")
            } else {
                usual(method, params)
            }
        })
        .await;
        let mut blocklisted = request("evaluate", json!({"expression": "'done'"}));
        blocklisted.block_url = vec!["*.png".into()];
        let error = failure(execute_command(&mut client, &blocklisted).await);
        assert!(is_dialog(&error), "{error:#}");
        assert!(
            !client.blocklist.contains(&"*.png".to_string()),
            "Network.enable failed before the rule write, so restore the old list"
        );
        let calls = calls_made(client, browser).await;
        assert!(
            !calls.iter().any(|c| c == "Network.setBlockedURLs@S1"),
            "the rule write was never reached: {calls:?}"
        );
    }

    /// Only a refusal of the rule write itself proves the old list is still
    /// in force. A dialog handler's CDP error can arrive after a successful
    /// write and must not roll it back.
    #[test]
    fn only_a_rule_refusal_counts_as_a_browser_refusal() {
        let rule = anyhow!("CDP error in Network.setBlockedURLs: {{\"code\": -32000}}");
        let handler = anyhow!("CDP error in Page.handleJavaScriptDialog: {{\"code\": -32000}}");
        assert!(browser_refused_blocked_urls(&rule));
        assert!(!browser_refused_blocked_urls(&handler));
    }

    /// `console.error` before an exception must reach stderr with the failure,
    /// without draining the event that `console` still reports.
    #[tokio::test]
    async fn a_page_error_before_a_failed_command_is_kept() {
        let (mut client, browser) = fake_browser(|method, params| {
            if method == "Runtime.evaluate" {
                Answer {
                    events: vec![json!({
                        "method": "Runtime.consoleAPICalled",
                        "sessionId": "S1",
                        "params": {"type": "error", "args": [
                            {"type": "string", "value": "save rejected"}
                        ]}
                    })],
                    reply: Some(json!({"result": {"exceptionDetails": {"text": "boom"}}})),
                }
            } else {
                usual(method, params)
            }
        })
        .await;
        let error = failure(
            execute_command(
                &mut client,
                &request("evaluate", json!({"expression": "1"})),
            )
            .await,
        );
        assert!(format!("{error:#}").contains("save rejected"), "{error:#}");
        assert!(
            !client.console_events.is_empty(),
            "the event is still buffered for `console`"
        );
        calls_made(client, browser).await;
    }

    /// A connection lost while detaching the one-off session must not undo the
    /// action's success. The daemon retires the socket from the result flag.
    #[tokio::test]
    async fn a_one_off_detach_losing_the_connection_keeps_the_success() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let detaches = AtomicUsize::new(0);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let browser = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let call: Value = serde_json::from_str(&text).unwrap();
                let method = call["method"].as_str().unwrap_or_default();
                if method == "Target.detachFromTarget"
                    && detaches.fetch_add(1, Ordering::SeqCst) == 1
                {
                    // The failed setup's cleanup detach is answered; the
                    // action's own detach loses the socket.
                    ws.send(Message::Close(None)).await.unwrap();
                    break;
                }
                let mut reply = match method {
                    "Target.getTargets" => json!({"result": {"targetInfos": [
                        {"targetId": "T1", "type": "page", "title": "", "url": "https://a.test/"}
                    ]}}),
                    "Target.attachToTarget" => json!({"result": {"sessionId": "S2"}}),
                    "Network.enable" => {
                        json!({"error": {"code": -32000, "message": "Not allowed"}})
                    }
                    "Runtime.evaluate"
                        if call["params"]["expression"] == "window.location.href" =>
                    {
                        json!({"result": {"result": {"type": "string", "value": "https://a.test/"}}})
                    }
                    "Runtime.evaluate" => {
                        json!({"result": {"result": {"type": "string", "value": "done"}}})
                    }
                    _ => json!({"result": {}}),
                };
                reply["id"] = call["id"].clone();
                reply["sessionId"] = json!(call["sessionId"].as_str().unwrap_or_default());
                ws.send(Message::Text(reply.to_string())).await.unwrap();
            }
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}"), "Chrome")
            .await
            .unwrap();
        client.persistent_session = None;
        client.persistent_target_id = None;
        let result = execute_command(
            &mut client,
            &request("evaluate", json!({"expression": "1"})),
        )
        .await
        .expect("the action succeeded before the detach lost the connection");
        assert_eq!(result.output, "done");
        assert!(
            result.connection_lost,
            "the daemon must retire the dead socket"
        );
        browser.await.unwrap();
    }

    /// A command that lost the connection leaves its one-off session alone:
    /// a detach written to that socket could only wait out another budget
    /// before the daemon gets the error that retires it.
    #[tokio::test]
    async fn a_one_off_session_is_not_detached_after_the_connection_is_lost() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let browser = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let mut calls = Vec::new();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let call: Value = serde_json::from_str(&text).unwrap();
                let method = call["method"].as_str().unwrap_or_default();
                calls.push(method.to_string());
                let url_read = call["params"]["expression"] == "window.location.href";
                let mut reply = match method {
                    "Target.getTargets" => json!({"result": {"targetInfos": [
                        {"targetId": "T1", "type": "page", "title": "", "url": "https://a.test/"}
                    ]}}),
                    "Target.attachToTarget" => json!({"result": {"sessionId": "S2"}}),
                    "Network.enable" => {
                        json!({"error": {"code": -32000, "message": "Not allowed"}})
                    }
                    "Runtime.evaluate" if url_read => {
                        json!({"result": {"result": {"type": "string", "value": "https://a.test/"}}})
                    }
                    "Runtime.evaluate" => {
                        // The command's own call: the client can no longer
                        // read (a frame that is not UTF-8), but what it writes
                        // still arrives here, as on a connection gone quiet.
                        use tokio::io::AsyncWriteExt;
                        ws.get_mut().write_all(&[0x81, 0x01, 0xFF]).await.unwrap();
                        calls.push("connection lost".into());
                        continue;
                    }
                    _ => json!({"result": {}}),
                };
                reply["id"] = call["id"].clone();
                reply["sessionId"] = json!(call["sessionId"].as_str().unwrap_or_default());
                ws.send(Message::Text(reply.to_string())).await.unwrap();
            }
            calls
        });
        let mut client = CdpClient::connect(&format!("ws://{addr}"), "Chrome")
            .await
            .unwrap();
        let error = failure(
            execute_command(
                &mut client,
                &request("evaluate", json!({"expression": "1"})),
            )
            .await,
        );
        assert!(
            error.downcast_ref::<crate::cdp::ConnectionLost>().is_some(),
            "{error:#}"
        );
        let calls = calls_made(client, browser).await;
        assert_eq!(
            calls.last().map(String::as_str),
            Some("connection lost"),
            "nothing was written after the loss: {calls:?}"
        );
    }

    /// The daemon's session is what keeps heap object IDs stable across
    /// snapshots; a one-off session must say its IDs may not match.
    #[tokio::test]
    async fn a_one_off_heap_snapshot_notes_that_ids_may_not_match() {
        let (mut client, browser) =
            without_the_daemons_session(persistent_setup_refused(|method, _| {
                (method == "HeapProfiler.takeHeapSnapshot").then(|| Answer {
                    events: vec![json!({
                        "method": "HeapProfiler.addHeapSnapshotChunk",
                        "sessionId": "S2",
                        "params": {"chunk": "{}"}
                    })],
                    reply: Some(json!({"result": {}})),
                })
            }))
            .await;
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("snapshot.heapsnapshot");
        let snapshot = request(
            "take-heapsnapshot",
            json!({"output": output.to_str().unwrap()}),
        );
        let result = execute_command(&mut client, &snapshot)
            .await
            .expect("the snapshot is saved");
        assert!(
            result
                .notes
                .iter()
                .any(|n| n.contains("IDs may not match earlier snapshots")),
            "{:?}",
            result.notes
        );
        calls_made(client, browser).await;
    }
}
