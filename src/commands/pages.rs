use anyhow::{Context, Result};
use serde_json::json;
use std::fmt::Write;

use crate::cdp::{is_connection_lost, CdpClient};
use crate::format::{format_structured, OutputFormat};
use crate::friendly;
use crate::result::CommandResult;

/// Apply extra HTTP headers to a page session via Network.setExtraHTTPHeaders.
pub async fn apply_extra_headers(
    client: &mut CdpClient,
    session_id: &str,
    extra_headers: Option<&str>,
) -> Result<()> {
    if let Some(headers_json) = extra_headers {
        let headers: serde_json::Value = serde_json::from_str(headers_json)
            .map_err(|e| anyhow::anyhow!("Invalid --extra-headers JSON: {e}"))?;
        let headers_obj = headers
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("--extra-headers must be a JSON object"))?;
        let mut converted_headers = serde_json::Map::new();
        for (k, v) in headers_obj {
            let val_str = match v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                _ => anyhow::bail!(
                    "Header value for '{}' must be a primitive scalar (string, number, or boolean)",
                    k
                ),
            };
            converted_headers.insert(k.clone(), serde_json::Value::String(val_str));
        }
        client
            .send_to_target(session_id, "Network.enable", json!({}))
            .await?;
        client
            .send_to_target(
                session_id,
                "Network.setExtraHTTPHeaders",
                json!({"headers": converted_headers}),
            )
            .await?;
    }
    Ok(())
}

/// Clear extra HTTP headers for a page session.
pub async fn clear_extra_headers(client: &mut CdpClient, session_id: &str) -> Result<()> {
    client
        .send_to_target(
            session_id,
            "Network.setExtraHTTPHeaders",
            json!({"headers": {}}),
        )
        .await?;
    // Undo apply_extra_headers' Network.enable only on a per-command session:
    // the persistent session needs Network for `network` to keep collecting.
    if client.persistent_session.as_deref() != Some(session_id) {
        let _ = client
            .send_to_target(session_id, "Network.disable", json!({}))
            .await;
    }
    Ok(())
}

/// List all open page targets with their friendly names, titles, and URLs.
pub async fn list_pages(client: &mut CdpClient, format: OutputFormat) -> Result<CommandResult> {
    let pages = client.get_page_targets().await?;

    if format.is_text() {
        if pages.is_empty() {
            return Ok(CommandResult::output("No pages open.".to_string()));
        }
        let mut out = String::new();
        for (i, page) in pages.iter().enumerate() {
            let name = friendly::to_friendly(&page.target_id);
            let unloaded = if page.unloaded { " [unloaded]" } else { "" };
            writeln!(
                out,
                "[{i}] ({name}) {} — {}{unloaded}",
                page.title, page.url
            )
            .unwrap();
        }
        Ok(CommandResult::output(out))
    } else {
        // On every page or on none: TOON prints rows with the same keys as a
        // table, and spells out each one when they differ.
        let any_unloaded = pages.iter().any(|p| p.unloaded);
        let items: Vec<_> = pages
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut item = json!({
                    "index": i,
                    "target": friendly::to_friendly(&p.target_id),
                    "title": p.title,
                    "url": p.url,
                });
                if any_unloaded {
                    item["unloaded"] = json!(p.unloaded);
                }
                item
            })
            .collect();
        let value = serde_json::to_value(&items)?;
        Ok(CommandResult::output(format_structured(&value, format)?))
    }
}

/// Open a new page, optionally applying emulation and extra headers before navigation.
/// `background` keeps the tab the user is looking at in front.
pub async fn new_page(
    client: &mut CdpClient,
    url: &str,
    emulation: Option<crate::commands::emulation::EmulateParams>,
    extra_headers: Option<&str>,
    background: bool,
) -> Result<CommandResult> {
    let target_id = if emulation.is_some() || extra_headers.is_some() {
        // Create blank page so emulation/headers are applied before the real URL loads
        let target_id = client.create_target("about:blank", background).await?;

        // emulate() records overrides as the state of the persistent session's
        // tab, so they run on the new tab's persistent session, as `navigate`
        // does for an existing tab. A throwaway session would lose them at
        // detach and credit them to whichever tab was active before.
        let result: Result<()> = async {
            client.ensure_persistent_session(&target_id).await?;
            let session_id = client
                .persistent_session
                .clone()
                .ok_or_else(|| anyhow::anyhow!("No persistent session for the new page"))?;
            if let Some(params) = emulation {
                // The new-page result supersedes this status output.
                crate::commands::emulation::emulate(
                    client,
                    &session_id,
                    crate::format::OutputFormat::Text,
                    params,
                )
                .await?;
            }
            crate::commands::navigate::navigate(
                client,
                &session_id,
                Some(url),
                false,
                false,
                false,
                extra_headers,
                None,
            )
            .await?;
            Ok(())
        }
        .await;

        if let Err(e) = result {
            let _ = client.close_target(&target_id).await;
            client.forget_target(&target_id);
            return Err(e);
        }
        target_id
    } else {
        client.create_target(url, background).await?
    };

    Ok(opened_page(url, &target_id))
}

/// Name the new tab the way `list-pages` does. Browser-level commands skip the
/// step that tags page commands with their target, so the tag is set here to
/// give `new-page` the same `[target:name]` line.
fn opened_page(url: &str, target_id: &str) -> CommandResult {
    let friendly_name = friendly::to_friendly(target_id);
    let mut result =
        CommandResult::output(format!("Opened new page: {url} (target: {friendly_name})"));
    result.target_id = Some(friendly_name);
    result
}

/// Close a page target by its target ID.
pub async fn close_page(client: &mut CdpClient, target_id: &str) -> Result<CommandResult> {
    client.close_target(target_id).await?;
    // Drop the closed tab's saved emulation state so it doesn't linger.
    client.forget_target(target_id);
    let friendly_name = friendly::to_friendly(target_id);
    Ok(CommandResult::output(format!(
        "Closed page: {friendly_name}"
    )))
}

/// Activate (bring to front) a page target by its target ID.
pub async fn select_page(client: &mut CdpClient, target_id: &str) -> Result<CommandResult> {
    client.activate_target(target_id).await?;
    let friendly_name = friendly::to_friendly(target_id);
    let mut result = CommandResult::output(format!("Activated page: {friendly_name}"));
    result.target_id = Some(friendly_name);
    Ok(result)
}

/// Printed beside the result of a command that had to load its page first.
pub(crate) const LOADED_NOTE: &str =
    "[loaded: the browser had unloaded this tab, so its page was loaded again first]";

/// Load the page of a tab the browser has unloaded, where it is: activating
/// the tab would do it too, but in front of whatever the user is looking at.
///
/// Until something loads it, a tab that was restored but never opened answers
/// no page call at all, and a discarded one answers from an empty document
/// with the page's URL. `Page.reload` is the browser's to handle, so both take
/// it, and Chrome holds the calls after it until the new document is there
/// (verified on Chrome 161 and 162). With `leaving`, that is all it waits
/// for: the command goes to another URL, so how this page gets on, or whether
/// it ever finishes loading, doesn't matter.
pub(crate) async fn load_unloaded(
    client: &mut CdpClient,
    target_id: &str,
    leaving: bool,
) -> Result<()> {
    // Mocks, blocked URLs and a viewport set on this tab earlier are for the
    // page's first requests and scripts too, so they come back before it does.
    // Only a tab that was open before has any, and that kind answers the calls
    // that takes.
    if client.emulation_saved.contains_key(target_id) {
        client.ensure_persistent_session(target_id).await.context(
            "The browser had unloaded this tab. Its page was not loaded again, because the \
             settings kept for the tab (mocks, blocked URLs, emulation) could not be restored",
        )?;
    }
    let limit = crate::constants::NAVIGATION_TIMEOUT_MS;
    let session = client.attach_to_target(target_id).await?;
    let loaded = async {
        client
            .send_to_target_within(
                &session,
                "Page.reload",
                json!({}),
                std::time::Duration::from_millis(limit),
            )
            .await?;
        if leaving {
            return Ok(());
        }
        super::navigate::wait_for_load(client, &session, limit, None).await
    }
    .await;
    // Nothing can be written to a connection that is gone.
    if !loaded.as_ref().is_err_and(is_connection_lost) {
        let detached = client.detach_from_target(&session).await;
        // Why the page didn't load matters more than an untidy session, but
        // not more than a connection the daemon has to give up.
        if loaded.is_ok() || detached.as_ref().is_err_and(is_connection_lost) {
            detached?;
        }
    }
    loaded.context("The browser had unloaded this tab, and loading its page again failed")
}

/// Whether the page shows `text`, with every run of whitespace on either side
/// read as one space. How the text is broken into lines is the page's layout
/// (`innerText` puts a newline between blocks and keeps those in `<pre>`), or
/// that of wherever the caller copied it from, not part of what it says.
fn text_shown_expr(text: &str) -> Result<String> {
    let text = serde_json::to_string(text)?;
    Ok(format!(
        r#"(() => {{
            const words = (s) => s.replace(/\s+/g, ' ');
            return !!document.body && words(document.body.innerText).includes(words({text}).trim());
        }})()"#
    ))
}

/// Wait until the page body contains the given text, or timeout.
pub async fn wait_for(
    client: &mut CdpClient,
    session_id: &str,
    text: &str,
    timeout_ms: u64,
) -> Result<CommandResult> {
    let check_expr = text_shown_expr(text)?;

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);

    loop {
        if tokio::time::Instant::now() > deadline {
            anyhow::bail!("Timeout ({timeout_ms}ms) waiting for text: {text}");
        }

        let result = client
            .send_to_target(
                session_id,
                "Runtime.evaluate",
                json!({
                    "expression": check_expr,
                    "returnByValue": true,
                }),
            )
            .await;

        match result {
            Ok(val) => {
                if val["result"]["value"].as_bool() == Some(true) {
                    return Ok(CommandResult::output(format!("Found text: {text}")));
                }
            }
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("Execution context was destroyed")
                    || msg.contains("Cannot find context")
                {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    continue;
                }
                // Context rather than a new error, so a lost connection keeps
                // its type and the daemon still exits on it.
                return Err(e.context(format!("wait_for failed for session {session_id}")));
            }
        }

        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Callers pin later commands to the new tab by this name, so it must be the
    /// friendly one `list-pages` shows, and it must reach the `[target:name]` line.
    #[test]
    fn new_page_reports_the_friendly_name() {
        let id = "C08EA3F291931B3333A12DFB7B570CF6";
        let name = friendly::to_friendly(id);
        let result = opened_page("https://example.com", id);
        assert_eq!(
            result.output,
            format!("Opened new page: https://example.com (target: {name})")
        );
        assert_eq!(result.target_id, Some(name));
    }
}
