use anyhow::Result;
use serde_json::json;
use std::fmt::Write;

use super::network::{self, Headers};
use crate::cdp::{CdpClient, TargetInfo};
use crate::format::{format_structured, OutputFormat};
use crate::result::CommandResult;

const EXTENSION_PREFIX: &str = "chrome-extension://";

/// What extension service workers did while they were watched.
struct Watched {
    /// Each worker with the session it was watched on.
    workers: Vec<(TargetInfo, String)>,
    /// Workers that could not be watched.
    warnings: Vec<String>,
    events: Vec<serde_json::Value>,
}

/// Turn on `domain` for every running extension service worker, or those of
/// one extension, and read what it reports for `duration_ms`. With nothing to
/// watch, says why instead, summary first.
async fn watch_workers(
    client: &mut CdpClient,
    domain: &str,
    duration_ms: u64,
    extension_id: Option<&str>,
) -> Result<std::result::Result<Watched, Vec<String>>> {
    let targets = client.get_all_targets().await?;
    let found: Vec<_> = targets
        .into_iter()
        .filter(|t| t.target_type == "service_worker" && t.url.starts_with(EXTENSION_PREFIX))
        .filter(|t| {
            extension_id.is_none_or(|id| extract_extension_id(&t.url).as_deref() == Some(id))
        })
        .collect();
    if found.is_empty() {
        return Ok(Err(vec!["No extension service workers found.".to_string()]));
    }

    let mut warnings = Vec::new();
    let mut workers = Vec::new();
    for target in found {
        match client.attach_to_target(&target.target_id).await {
            Ok(session_id) => {
                match client
                    .send_to_target(&session_id, &format!("{domain}.enable"), json!({}))
                    .await
                {
                    Ok(_) => workers.push((target, session_id)),
                    Err(e) => {
                        warnings.push(format!(
                            "Failed to enable {domain} for service worker {}: {e}",
                            target.url
                        ));
                        let _ = client.detach_from_target(&session_id).await;
                    }
                }
            }
            Err(e) => {
                warnings.push(format!(
                    "Failed to attach to service worker {}: {e}",
                    target.url
                ));
            }
        }
    }

    // There are no sessions to collect from, so block-reading for the full
    // window would just stall the CLI for nothing.
    if workers.is_empty() {
        let summary = "Failed to attach to any extension service workers.";
        warnings.insert(0, summary.to_string());
        return Ok(Err(warnings));
    }

    // read_events_for returns an error only when the connection is lost, so
    // skip cleanup writes on a dead socket instead of stalling on them.
    let events = client.read_events_for(duration_ms, true).await?;
    for (_, session_id) in &workers {
        // Ends the domain with it.
        let _ = client.detach_from_target(session_id).await;
    }
    Ok(Ok(Watched {
        workers,
        warnings,
        events,
    }))
}

/// The answer when there was no worker to watch. `key` names the list that a
/// structured answer always has.
fn nothing_watched(why: &[String], key: &str, format: OutputFormat) -> Result<CommandResult> {
    if !format.is_text() {
        return structured(key, &[], why, format);
    }
    let mut out = why[0].clone();
    if why.len() > 1 {
        write!(out, "\nDetails:\n  {}", why[1..].join("\n  ")).unwrap();
    }
    Ok(CommandResult::output(out))
}

/// Requests extension service workers make. A page's `network` never has
/// them: a worker is a target of its own.
pub async fn collect_sw_network(
    client: &mut CdpClient,
    duration_ms: u64,
    extension_id: Option<&str>,
    type_filter: &[String],
    headers: Headers,
    format: OutputFormat,
) -> Result<CommandResult> {
    let watched = match watch_workers(client, "Network", duration_ms, extension_id).await? {
        Ok(watched) => watched,
        Err(why) => return nothing_watched(&why, "requests", format),
    };
    let mut requests = Vec::new();
    let mut text = String::new();
    for (worker, session_id) in &watched.workers {
        // Apart, because request IDs are only unique within a worker.
        let events: Vec<_> = watched
            .events
            .iter()
            .filter(|e| e["sessionId"].as_str() == Some(session_id))
            .cloned()
            .collect();
        let mut made = network::process_network_events(&events, type_filter, headers);
        if made.is_empty() {
            continue;
        }
        if format.is_text() {
            let table = network::format_network_output(&made, format)?;
            writeln!(text, "{}\n{}", worker.url, table.output).unwrap();
        }
        for request in &mut made {
            request["extensionId"] = json!(extract_extension_id(&worker.url));
            request["source"] = json!(worker.url);
        }
        requests.extend(made);
    }
    if !format.is_text() {
        return structured("requests", &requests, &watched.warnings, format);
    }
    if requests.is_empty() {
        text.push_str("No service worker requests collected.");
    }
    let mut result = CommandResult::output(text.trim_end());
    result.notes = watched.warnings;
    Ok(result)
}

/// Console messages and uncaught exceptions of extension service workers.
pub async fn collect_sw_logs(
    client: &mut CdpClient,
    duration_ms: u64,
    extension_id: Option<&str>,
    format: OutputFormat,
) -> Result<CommandResult> {
    let Watched {
        workers: sessions,
        warnings,
        events,
    } = match watch_workers(client, "Runtime", duration_ms, extension_id).await? {
        Ok(watched) => watched,
        Err(why) => return nothing_watched(&why, "messages", format),
    };

    let mut messages = Vec::new();
    for event in &events {
        let method = event["method"].as_str().unwrap_or("");
        let params = &event["params"];
        let session_id = event["sessionId"].as_str().unwrap_or("");

        let source = match sessions.iter().find(|(_, sid)| sid == session_id) {
            Some((t, _)) => t.url.as_str(),
            None => continue, // Skip events not from service worker sessions
        };

        let ext_id = extract_extension_id(source).unwrap_or_default();

        match method {
            "Runtime.consoleAPICalled" => {
                let msg_type = params["type"].as_str().unwrap_or("log");
                let args = params["args"]
                    .as_array()
                    .map(|v| v.as_slice())
                    .unwrap_or(&[]);
                let text = crate::cdp::join_console_args(args);

                messages.push(json!({
                    "extensionId": ext_id,
                    "type": msg_type,
                    "text": text,
                    "source": source,
                }));
            }
            "Runtime.exceptionThrown" => {
                let details = &params["exceptionDetails"];
                let description = crate::remote_object::describe_exception(details);

                messages.push(json!({
                    "extensionId": ext_id,
                    "type": "exception",
                    "text": description,
                    "source": source,
                }));
            }
            _ => {}
        }
    }

    if format.is_text() {
        if messages.is_empty() {
            let mut out = "No service worker logs collected.".to_string();
            if !warnings.is_empty() {
                out.push_str("\n\nWarnings:\n  ");
                out.push_str(&warnings.join("\n  "));
            }
            return Ok(CommandResult::output(out));
        }
        let mut out = String::new();
        if !warnings.is_empty() {
            writeln!(out, "Warnings:\n  {}\n", warnings.join("\n  ")).unwrap();
        }
        for msg in &messages {
            let ext_id = msg["extensionId"].as_str().unwrap_or("?");
            let msg_type = msg["type"].as_str().unwrap_or("?");
            let text = msg["text"].as_str().unwrap_or("");
            writeln!(out, "[{ext_id}] [{msg_type}] {text}").unwrap();
        }
        Ok(CommandResult::output(out))
    } else {
        structured("messages", &messages, &warnings, format)
    }
}

/// The `--json` / `--toon` answer. Every outcome uses it, so stdout always
/// parses; a run that found nothing to collect from says why in `warnings`.
fn structured(
    key: &str,
    items: &[serde_json::Value],
    warnings: &[String],
    format: OutputFormat,
) -> Result<CommandResult> {
    let value = json!({key: items, "warnings": warnings});
    Ok(CommandResult::output(format_structured(&value, format)?))
}

fn extract_extension_id(url: &str) -> Option<String> {
    let rest = url.strip_prefix(EXTENSION_PREFIX)?;
    let slash = rest.find('/').unwrap_or(rest.len());
    Some(rest[..slash].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_extension_id_with_path() {
        let url = "chrome-extension://abc123def/background.js";
        assert_eq!(extract_extension_id(url), Some("abc123def".to_string()));
    }

    #[test]
    fn extract_extension_id_no_path() {
        let url = "chrome-extension://abc123def";
        assert_eq!(extract_extension_id(url), Some("abc123def".to_string()));
    }

    #[test]
    fn extract_extension_id_trailing_slash() {
        let url = "chrome-extension://abc123def/";
        assert_eq!(extract_extension_id(url), Some("abc123def".to_string()));
    }

    #[test]
    fn extract_extension_id_not_extension_url() {
        assert_eq!(extract_extension_id("https://example.com"), None);
        assert_eq!(extract_extension_id("http://foo.bar/abc123"), None);
    }

    #[test]
    fn extract_extension_id_empty_string() {
        assert_eq!(extract_extension_id(""), None);
    }

    #[test]
    fn extract_extension_id_prefix_only() {
        assert_eq!(
            extract_extension_id("chrome-extension://"),
            Some("".to_string())
        );
    }
}
