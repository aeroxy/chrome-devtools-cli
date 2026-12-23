use anyhow::Result;
use serde_json::json;
use std::fmt::Write;

use super::network::{self, Headers};
use crate::cdp::{is_connection_lost, CdpClient, TargetInfo};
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
    /// The connection went down after the events were in.
    connection_lost: bool,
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
                    // Not a worker's failure: the daemon has to hear of it.
                    Err(e) if is_connection_lost(&e) => return Err(e),
                    Err(e) => {
                        warnings.push(format!(
                            "Failed to enable {domain} for service worker {}: {e}",
                            target.url
                        ));
                        if let Err(e) = client.detach_from_target(&session_id).await {
                            if is_connection_lost(&e) {
                                return Err(e);
                            }
                        }
                    }
                }
            }
            Err(e) if is_connection_lost(&e) => return Err(e),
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
    let mut connection_lost = false;
    for (_, session_id) in &workers {
        // Ends the domain with it.
        let detached = client.detach_from_target(session_id).await;
        connection_lost = detached.is_err_and(|e| is_connection_lost(&e));
        if connection_lost {
            break;
        }
    }
    Ok(Ok(Watched {
        workers,
        warnings,
        events,
        connection_lost,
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
    let mut result = if format.is_text() {
        if requests.is_empty() {
            text.push_str("No service worker requests collected.");
        }
        let mut result = CommandResult::output(text.trim_end());
        result.notes = watched.warnings;
        result
    } else {
        structured("requests", &requests, &watched.warnings, format)?
    };
    result.connection_lost = watched.connection_lost;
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
        connection_lost,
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

    let mut result = if !format.is_text() {
        structured("messages", &messages, &warnings, format)?
    } else if messages.is_empty() {
        let mut out = "No service worker logs collected.".to_string();
        if !warnings.is_empty() {
            out.push_str("\n\nWarnings:\n  ");
            out.push_str(&warnings.join("\n  "));
        }
        CommandResult::output(out)
    } else {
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
        CommandResult::output(out)
    };
    result.connection_lost = connection_lost;
    Ok(result)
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
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    /// A browser with one extension worker that logs "hi" once watched. It
    /// hangs up instead of answering `hangs_up_on`.
    async fn browser_with_a_worker(hangs_up_on: &'static str) -> CdpClient {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            while let Some(Ok(Message::Text(text))) = ws.next().await {
                let call: serde_json::Value = serde_json::from_str(&text).unwrap();
                let method = call["method"].as_str().unwrap();
                if method == hangs_up_on {
                    return;
                }
                let result = match method {
                    "Target.getTargets" => json!({"targetInfos": [{
                        "targetId": "W", "type": "service_worker",
                        "url": "chrome-extension://abc/sw.js",
                    }]}),
                    "Target.attachToTarget" => json!({"sessionId": "S"}),
                    _ => json!({}),
                };
                let mut messages = vec![
                    json!({"id": call["id"], "sessionId": call["sessionId"], "result": result}),
                ];
                if method == "Runtime.enable" {
                    messages.push(json!({
                        "method": "Runtime.consoleAPICalled", "sessionId": "S",
                        "params": {"type": "log", "args": [{"type": "string", "value": "hi"}]},
                    }));
                }
                for message in messages {
                    ws.send(Message::Text(message.to_string())).await.unwrap();
                }
            }
        });
        CdpClient::connect(&format!("ws://{addr}"), "Chrome")
            .await
            .unwrap()
    }

    /// The daemon has to hear that its connection is gone, or the next command
    /// fails on it. What was collected before that is still worth having.
    #[tokio::test]
    async fn a_connection_lost_while_watching_workers_is_reported() {
        for hangs_up_on in ["Target.attachToTarget", "Runtime.enable"] {
            let mut client = browser_with_a_worker(hangs_up_on).await;
            let result = collect_sw_logs(&mut client, 50, None, OutputFormat::Text).await;
            assert!(
                result.is_err_and(|e| is_connection_lost(&e)),
                "{hangs_up_on}"
            );
        }
        for (hangs_up_on, lost) in [("Target.detachFromTarget", true), ("nothing", false)] {
            let mut client = browser_with_a_worker(hangs_up_on).await;
            let result = collect_sw_logs(&mut client, 50, None, OutputFormat::Text).await;
            let result = result.unwrap();
            assert_eq!(result.output, "[abc] [log] hi\n");
            assert_eq!(result.connection_lost, lost, "{hangs_up_on}");

            let mut client = browser_with_a_worker(hangs_up_on).await;
            let headers = Headers {
                request: false,
                response: false,
            };
            let result =
                collect_sw_network(&mut client, 50, None, &[], headers, OutputFormat::Json).await;
            assert_eq!(result.unwrap().connection_lost, lost, "{hangs_up_on}");
        }
    }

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
