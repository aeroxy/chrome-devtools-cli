//! `cookies`, `set-cookie` and `delete-cookie`: the cookies Chrome stores,
//! read and written over the daemon's connection.
//!
//! Page JavaScript can't see or write HttpOnly cookies, and a second DevTools
//! client would make Chrome ask the user to approve another connection, so
//! these go through the page's own session (`Network.getCookies`,
//! `Network.setCookie`, `Network.deleteCookies`). Cookie values are
//! credentials: the table leaves them out, only `--header`, `--json` and
//! `--toon` print them, to stdout and nowhere else, and writing never echoes
//! them.
//!
//! Chrome reads a cookie domain by its leading dot, in what it reports and in
//! what it takes: `.a.test` covers a.test and its subdomains, `a.test` is that
//! host only. Every command here keeps that rule, so a domain copied from
//! `cookies` output means the same thing when written back.

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Map, Value};
use std::fmt::Write;

use crate::cdp::CdpClient;
use crate::format::{format_structured, OutputFormat};
use crate::result::CommandResult;

pub async fn cookies(
    client: &mut CdpClient,
    session_id: &str,
    urls: &[String],
    names: &[String],
    header: bool,
    format: OutputFormat,
) -> Result<CommandResult> {
    check_header_args(header, urls, format)?;
    let urls = if urls.is_empty() {
        vec![client.current_url(session_id).await?]
    } else {
        urls.to_vec()
    };
    let result = client
        .send_to_target(session_id, "Network.getCookies", json!({ "urls": urls }))
        .await?;
    let cookies: Vec<&Value> = result["cookies"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| names.is_empty() || names.iter().any(|n| c["name"] == n.as_str()))
        .collect();

    if header {
        let out = cookie_header(&cookies);
        if out.is_empty() {
            return Ok(CommandResult::output("")
                .with_note(format!("[note] No cookies for {}", urls.join(", "))));
        }
        let mut result = CommandResult::output(out);
        if header_order_is_ambiguous(&cookies) {
            result = result.with_note(
                "[warning] Two cookies share a name and path length, which Chrome orders by \
                 creation time. Network.getCookies does not preserve that order, so this header \
                 may list them differently from a real request; use --json to check both.",
            );
        }
        return Ok(result);
    }
    if !format.is_text() {
        return Ok(CommandResult::output(format_structured(
            &json!(cookies),
            format,
        )?));
    }
    Ok(CommandResult::output(cookie_table(&cookies, &urls)))
}

/// A Cookie header is what one request carries. Cookies scoped to different
/// paths or hosts never travel together, so a header built from several URLs'
/// cookies would be one Chrome sends to none of them.
fn check_header_args(header: bool, urls: &[String], format: OutputFormat) -> Result<()> {
    if !header {
        return Ok(());
    }
    if !format.is_text() {
        bail!("--header prints a Cookie header, so it can't be combined with --json or --toon");
    }
    if urls.len() > 1 {
        bail!("--header builds the Cookie header for one URL, so pass at most one --url (none means the page's URL)");
    }
    Ok(())
}

/// `name=value; name2=value2`, ready to send as a `Cookie` header. Longer
/// paths first, as browsers order them (RFC 6265, 5.4). A nameless cookie
/// (`Set-Cookie: AAA`) goes as its bare value, which is how Chrome sends it.
fn cookie_header(cookies: &[&Value]) -> String {
    let mut sorted = cookies.to_vec();
    sorted.sort_by_key(|c| std::cmp::Reverse(c["path"].as_str().unwrap_or("").len()));
    sorted
        .iter()
        .map(|c| {
            let name = c["name"].as_str().unwrap_or("");
            let value = c["value"].as_str().unwrap_or("");
            if name.is_empty() {
                value.to_string()
            } else {
                format!("{name}={value}")
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Equal path lengths mean the browser orders same-name cookies by creation
/// time. `Network.getCookies` builds its result from a hash map, so that order
/// is gone and the header's first value for the name cannot be reconstructed.
fn header_order_is_ambiguous(cookies: &[&Value]) -> bool {
    let mut seen = std::collections::HashSet::new();
    cookies.iter().any(|c| {
        let name = c["name"].as_str().unwrap_or("");
        let path_depth = c["path"].as_str().unwrap_or("").len();
        !seen.insert((name, path_depth))
    })
}

/// A table of the cookies with their value lengths but not their values.
fn cookie_table(cookies: &[&Value], urls: &[String]) -> String {
    if cookies.is_empty() {
        return format!("No cookies for {}.", urls.join(", "));
    }
    let rows: Vec<[String; 6]> = cookies
        .iter()
        .map(|c| {
            [
                c["name"].as_str().unwrap_or("").to_string(),
                c["domain"].as_str().unwrap_or("").to_string(),
                c["path"].as_str().unwrap_or("").to_string(),
                expiry(c),
                flags(c),
                c["value"]
                    .as_str()
                    .map_or(0, |v| v.chars().count())
                    .to_string(),
            ]
        })
        .collect();
    let header = ["NAME", "DOMAIN", "PATH", "EXPIRES", "FLAGS", "LENGTH"];
    let widths: Vec<usize> = (0..header.len())
        .map(|i| {
            rows.iter()
                .map(|r| r[i].chars().count())
                .chain([header[i].len()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let line = |cells: &[&str]| {
        let mut out = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                out.push_str(cell);
            } else {
                let pad = widths[i] - cell.chars().count();
                write!(out, "{cell}{}  ", " ".repeat(pad)).unwrap();
            }
        }
        out
    };
    let mut out = line(&header);
    out.push('\n');
    for row in &rows {
        out.push_str(&line(&row.each_ref().map(String::as_str)));
        out.push('\n');
    }
    out.push_str("Values are hidden; --header or --json prints them.");
    out
}

fn expiry(cookie: &Value) -> String {
    if cookie["session"].as_bool() == Some(true) {
        return "session".to_string();
    }
    cookie["expires"]
        .as_f64()
        .and_then(|secs| chrono::DateTime::from_timestamp(secs as i64, 0))
        .map_or_else(
            || "session".to_string(),
            |t| t.format("%Y-%m-%d %H:%M UTC").to_string(),
        )
}

fn flags(cookie: &Value) -> String {
    let mut flags = Vec::new();
    if cookie["httpOnly"].as_bool() == Some(true) {
        flags.push("HttpOnly".to_string());
    }
    if cookie["secure"].as_bool() == Some(true) {
        flags.push("Secure".to_string());
    }
    if let Some(same_site) = cookie["sameSite"].as_str() {
        flags.push(format!("SameSite={same_site}"));
    }
    if cookie.get("partitionKey").is_some_and(|k| !k.is_null()) {
        flags.push("Partitioned".to_string());
    }
    flags.join(" ")
}

/// The fields of a `Network.getCookies` cookie that `Network.setCookie` takes
/// back. `size` and `session` are read-only, and `expires` is handled apart.
/// Writing the cookie by `domain` rather than by `url` matters: Chrome marks
/// every cookie set through an https URL Secure, whatever `secure` says.
const WRITABLE_FIELDS: &[&str] = &[
    "name",
    "value",
    "domain",
    "path",
    "secure",
    "httpOnly",
    "sameSite",
    "priority",
    "sourceScheme",
    "sourcePort",
    "partitionKey",
];

/// `--expires`: unix seconds, as `--json cookies` prints them, or an RFC 3339
/// date. A date must carry its timezone, because guessing one moves the
/// expiry by hours without saying so.
pub fn parse_expires(s: &str) -> std::result::Result<f64, String> {
    if let Ok(secs) = s.parse::<f64>() {
        if secs.is_finite() {
            return Ok(secs);
        }
    }
    chrono::DateTime::parse_from_rfc3339(s)
        .map(|t| t.timestamp_millis() as f64 / 1000.0)
        .map_err(|_| {
            format!(
                "'{s}' is neither unix seconds (1798761600) nor an RFC 3339 date with a \
                 timezone (2027-01-01T00:00:00Z)"
            )
        })
}

/// `--same-site`, in Chrome's spelling whatever the case it was typed in.
pub fn parse_same_site(s: &str) -> std::result::Result<String, String> {
    ["Strict", "Lax", "None"]
        .into_iter()
        .find(|v| v.eq_ignore_ascii_case(s))
        .map(String::from)
        .ok_or_else(|| format!("'{s}' is not Strict, Lax or None"))
}

/// `set-cookie`'s cookies, ready for `Network.setCookie`, from its request
/// args: its flags, with `from_json` holding the text the CLI read. A cookie
/// left without a domain gets the page's host in `set_cookies`.
pub fn params_from_args(args: &Value) -> Result<Vec<Value>> {
    let domain = args["domain"].as_str();
    if let Some(text) = args["from_json"].as_str() {
        return params_from_json(text, domain);
    }
    let (Some(name), Some(value)) = (args["name"].as_str(), args["value"].as_str()) else {
        bail!("set-cookie needs --name and --value, or --from-json");
    };
    let mut cookie = json!({
        "name": name,
        "value": value,
        "path": args["path"].as_str().unwrap_or("/"),
        "httpOnly": args["http_only"].as_bool().unwrap_or(false),
        "secure": args["secure"].as_bool().unwrap_or(false),
    });
    if let Some(domain) = domain {
        cookie["domain"] = json!(domain);
    }
    if let Some(expires) = args["expires"].as_f64() {
        cookie["expires"] = json!(expires);
    }
    if let Some(same_site) = args["same_site"].as_str() {
        cookie["sameSite"] = json!(same_site);
    }
    Ok(vec![cookie])
}

/// The cookies in `--from-json` text, ready for `Network.setCookie`. Takes
/// what `--json cookies` prints (an array) or one cookie on its own. With
/// `retarget`, each cookie moves to that host and keeps its scope: `.a.test`
/// becomes `.b.test`, `a.test` becomes `b.test`.
pub fn params_from_json(text: &str, retarget: Option<&str>) -> Result<Vec<Value>> {
    let parsed: Value =
        serde_json::from_str(text).map_err(|e| anyhow!("--from-json: not valid JSON ({e})"))?;
    let stored = match parsed {
        Value::Array(cookies) => cookies,
        cookie @ Value::Object(_) => vec![cookie],
        _ => bail!("--from-json takes an array of cookies, as `--json cookies` prints them"),
    };
    let host = retarget.map(|d| d.trim_start_matches('.'));
    if host == Some("") {
        bail!("--domain needs a host to move the cookies to");
    }
    stored.iter().map(|c| param_from_stored(c, host)).collect()
}

fn param_from_stored(stored: &Value, retarget: Option<&str>) -> Result<Value> {
    let Some(fields) = stored.as_object() else {
        bail!("--from-json: each cookie must be a JSON object, as `--json cookies` prints them");
    };
    let Some(name) = fields.get("name").and_then(Value::as_str) else {
        bail!("--from-json: a cookie has no \"name\"");
    };
    if !fields.get("value").is_some_and(Value::is_string) {
        bail!("--from-json: cookie {name:?} has no \"value\"");
    }
    let mut param: Map<String, Value> = WRITABLE_FIELDS
        .iter()
        .filter_map(|&key| {
            let v = fields.get(key).filter(|v| !v.is_null())?;
            Some((key.to_string(), v.clone()))
        })
        .collect();
    // Chrome reports a session cookie as `session: true, expires: -1`. Sent
    // back, -1 is a date in the past, and Chrome would delete the cookie
    // rather than set it, so a session cookie goes back without one. A cookie
    // that says it is not a session cookie keeps whatever expiry it has, so
    // `set_cookies` skips one already past rather than making it a session
    // cookie. Without `session`, a negative expiry is CDP's "not set".
    let expires = fields.get("expires").and_then(Value::as_f64);
    let keep = match fields.get("session").and_then(Value::as_bool) {
        Some(true) => None,
        Some(false) => expires,
        None => expires.filter(|e| *e >= 0.0),
    };
    if let Some(expires) = keep {
        param.insert("expires".into(), json!(expires));
    }
    if let Some(host) = retarget {
        let dot = match param.get("domain").and_then(Value::as_str) {
            Some(d) if d.starts_with('.') => ".",
            _ => "",
        };
        param.insert("domain".into(), json!(format!("{dot}{host}")));
        // The port the old site served on says nothing about the new one.
        param.remove("sourcePort");
        // A partitioned cookie is sent only under the site in its key. Left
        // naming the old site, the copy would be set but never sent, and
        // `cookies` on the new site would not list it. Chrome reduces the
        // host to its site (app.b.test to b.test) itself. A copy is for a
        // tab on the new site, so the key is a top-level one there: kept,
        // `hasCrossSiteAncestor: true` would send it only in a frame nested
        // under a cross-site one.
        if let Some(key) = param.get_mut("partitionKey").and_then(Value::as_object_mut) {
            let scheme = key
                .get("topLevelSite")
                .and_then(Value::as_str)
                .and_then(|s| s.split_once("://"))
                .map_or("https", |(scheme, _)| scheme)
                .to_string();
            key.insert("topLevelSite".into(), json!(format!("{scheme}://{host}")));
            key.insert("hasCrossSiteAncestor".into(), json!(false));
        }
    }
    Ok(Value::Object(param))
}

/// The host of an http(s) URL, the domain a cookie gets when none is given.
fn page_host(url: &str) -> Option<&str> {
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if host_port.starts_with('[') {
        host_port.split_inclusive(']').next()?
    } else {
        host_port.split(':').next()?
    };
    (!host.is_empty()).then_some(host)
}

/// A cookie is one per name, domain, path and partition: a later one with all
/// four the same replaces an earlier one. The partition is its whole key,
/// `hasCrossSiteAncestor` included, since two cookies differing only there
/// are kept apart.
fn cookie_key(c: &Value) -> (String, String, String, String) {
    let field = |k: &str| c[k].as_str().unwrap_or("").to_string();
    let path = c["path"].as_str().unwrap_or("/").to_string();
    let key = &c["partitionKey"];
    let partition = match key.as_str() {
        Some(site) => site.to_string(),
        None if key.is_null() => String::new(),
        None => format!(
            "{} {}",
            key["topLevelSite"].as_str().unwrap_or(""),
            key["hasCrossSiteAncestor"].as_bool().unwrap_or(false)
        ),
    };
    (field("name"), field("domain"), path, partition)
}

/// Seconds since the epoch, to the millisecond, as `expires` counts them.
fn now_secs() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64 / 1000.0
}

/// Why a cookie can't be set at `now`, if it has expired. Chrome answers
/// success for an expired cookie and stores nothing, deleting any cookie it
/// would have replaced.
fn expired_reason(cookie: &Value, now: f64) -> Option<String> {
    let expires = cookie["expires"].as_f64().filter(|e| *e <= now)?;
    let when = chrono::DateTime::from_timestamp(expires as i64, 0).map_or_else(
        || expires.to_string(),
        |t| t.format("%Y-%m-%d %H:%M UTC").to_string(),
    );
    Some(format!("it expired at {when}"))
}

/// Splits off the cookies already expired at `now`, with the reason for each.
fn split_expired(cookies: Vec<Value>, now: f64) -> (Vec<Value>, Vec<(Value, String)>) {
    let mut send = Vec::new();
    let mut skipped = Vec::new();
    for cookie in cookies {
        match expired_reason(&cookie, now) {
            Some(reason) => skipped.push((cookie, reason)),
            None => send.push(cookie),
        }
    }
    (send, skipped)
}

/// The outcome of every cookie a batch got to, for its error message.
fn batch_outcomes(
    set: &[Value],
    refused: &[(Value, String)],
    skipped: &[(Value, String)],
) -> String {
    let mut out = String::new();
    for (c, reason) in refused {
        write!(out, "\n  refused: {}: {reason}", describe(c)).unwrap();
    }
    for c in set {
        write!(out, "\n  set: {}", describe(c)).unwrap();
    }
    for (c, reason) in skipped {
        write!(out, "\n  skipped: {}: {reason}", describe(c)).unwrap();
    }
    out
}

/// Warnings for cookies that share a key, which `--domain` can cause by
/// moving two cookies from different hosts onto one.
fn collision_warnings(cookies: &[Value]) -> Vec<String> {
    let mut counts: Vec<((String, String, String, String), usize)> = Vec::new();
    for c in cookies {
        let key = cookie_key(c);
        match counts.iter_mut().find(|(k, _)| *k == key) {
            Some((_, n)) => *n += 1,
            None => counts.push((key, 1)),
        }
    }
    counts
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|((name, domain, path, _), n)| {
            format!(
                "[warning] {n} cookies are named {name:?} on {domain}{path}; \
                 the last one listed is the one Chrome keeps."
            )
        })
        .collect()
}

/// `name on domain/path (scope)`, so every report says which hosts a cookie
/// reaches: the leading dot is easy to miss, and its absence narrows the
/// cookie to one host.
fn describe(c: &Value) -> String {
    let name = c["name"].as_str().unwrap_or("");
    let domain = c["domain"].as_str().unwrap_or("");
    let path = c["path"].as_str().unwrap_or("/");
    let scope = match domain.strip_prefix('.') {
        Some(host) => format!("{host} and its subdomains"),
        None => format!("{domain} only"),
    };
    let partition = match c["partitionKey"]["topLevelSite"].as_str() {
        Some(site) => format!(", partitioned under {site}"),
        None => String::new(),
    };
    format!("{name} on {domain}{path} ({scope}{partition})")
}

/// The fields that identify a cookie, for `--json` reports: never its value.
fn identity(c: &Value) -> Value {
    let mut out = json!({
        "name": c["name"],
        "domain": c["domain"],
        "path": c.get("path").cloned().unwrap_or_else(|| json!("/")),
    });
    if let Some(key) = c.get("partitionKey").filter(|k| !k.is_null()) {
        out["partitionKey"] = key.clone();
    }
    out
}

/// Whether an error is Chrome refusing this cookie's fields (-32602, invalid
/// params), as opposed to the session, the page or the connection failing,
/// which would fail every cookie after it too and so ends the command.
fn is_refusal(error: &anyhow::Error, method: &str) -> bool {
    // The error reads "CDP error in <method>: <the error object as JSON>";
    // its `code` decides, not a number its message happens to mention.
    let text = error.to_string();
    text.strip_prefix(&format!("CDP error in {method}:"))
        .and_then(|object| serde_json::from_str::<Value>(object.trim()).ok())
        .and_then(|object| object["code"].as_i64())
        == Some(-32602)
}

/// Set each cookie with `Network.setCookie`. A cookie without a domain gets
/// the page's host. One Chrome refuses doesn't stop the rest; the command
/// still fails, naming it, so a caller never takes a partial copy for a
/// whole one.
pub async fn set_cookies(
    client: &mut CdpClient,
    session_id: &str,
    mut cookies: Vec<Value>,
    format: OutputFormat,
) -> Result<CommandResult> {
    if cookies.is_empty() {
        bail!("No cookies to set: the JSON array is empty");
    }
    if cookies.iter().any(|c| c.get("domain").is_none()) {
        let url = client.current_url(session_id).await?;
        let Some(host) = page_host(&url) else {
            bail!("The page ({url}) has no host to set a cookie for; pass --domain");
        };
        let host = host.to_string();
        for c in cookies.iter_mut().filter(|c| c.get("domain").is_none()) {
            c["domain"] = json!(host);
        }
    }
    let total = cookies.len();
    let (cookies, mut skipped) = split_expired(cookies, now_secs());
    // Only the cookies actually sent can replace one another.
    let notes = collision_warnings(&cookies);
    let (mut set, mut refused) = (Vec::new(), Vec::new());
    for cookie in cookies {
        // Each write can take a while, so one cookie may expire mid-batch.
        if let Some(reason) = expired_reason(&cookie, now_secs()) {
            skipped.push((cookie, reason));
            continue;
        }
        match client
            .send_to_target(session_id, "Network.setCookie", cookie.clone())
            .await
        {
            Ok(r) if r["success"] != json!(false) => set.push(cookie),
            Ok(_) => refused.push((cookie, "Chrome gave no reason".to_string())),
            Err(e) if is_refusal(&e, "Network.setCookie") => {
                // The error is "CDP error in <method>: <pretty JSON>".
                let text = e.to_string();
                let detail = text.split_once(": ").map_or(text.as_str(), |(_, d)| d);
                refused.push((
                    cookie,
                    detail.split_whitespace().collect::<Vec<_>>().join(" "),
                ));
            }
            // Without Chrome's answer, the call may have been applied before
            // the reply was lost, so the report says this cookie's state is
            // unknown.
            Err(e) => {
                let state = if e.to_string().starts_with("CDP error in Network.setCookie:") {
                    "which Chrome answered with an error"
                } else {
                    "which may or may not have been set"
                };
                // `context` keeps the error's type, so the daemon still sees
                // a lost connection.
                return Err(e.context(format!(
                    "Set {} of {total} cookies, then failed while setting {}, {state}{}",
                    set.len(),
                    describe(&cookie),
                    batch_outcomes(&set, &refused, &skipped)
                )));
            }
        }
    }
    if !refused.is_empty() {
        bail!(
            "Set {} of {total} cookies; Chrome refused {}{}",
            set.len(),
            refused.len(),
            batch_outcomes(&set, &refused, &skipped)
        );
    }
    let mut result = if format.is_text() {
        let mut out = match set.len() {
            0 => "Set no cookies.".to_string(),
            1 => "Set 1 cookie:".to_string(),
            n => format!("Set {n} cookies:"),
        };
        for c in &set {
            write!(out, "\n  {}", describe(c)).unwrap();
        }
        CommandResult::output(out)
    } else {
        let skipped_json: Vec<Value> = skipped
            .iter()
            .map(|(c, reason)| {
                let mut v = identity(c);
                v["reason"] = json!(reason);
                v
            })
            .collect();
        let report = json!({
            "set": set.iter().map(identity).collect::<Vec<_>>(),
            "skipped": skipped_json,
        });
        CommandResult::output(format_structured(&report, format)?)
    };
    for note in notes {
        result = result.with_note(note);
    }
    for (c, reason) in &skipped {
        result = result.with_note(format!(
            "[note] Skipped {}: {reason}, and Chrome deletes an expired cookie rather than \
             setting it.",
            describe(c)
        ));
    }
    Ok(result)
}

/// Where a delete looks: the cookies `cookies` lists for a page URL, or
/// those on exactly one domain anywhere in the profile. The URL is read once,
/// so the check after deleting looks where the delete did even if the page
/// has navigated since.
enum DeleteScope<'a> {
    PageUrl(String),
    Domain(&'a str),
}

impl DeleteScope<'_> {
    fn place(&self) -> String {
        match self {
            Self::PageUrl(url) => format!("the page's URL ({url})"),
            Self::Domain(d) => d.to_string(),
        }
    }
}

/// The cookies named `name` in `scope` (with `path`, if given) that a delete
/// would remove. Also returns every cookie of that name it saw, to point at
/// the right domain when none matched.
async fn deletion_candidates(
    client: &mut CdpClient,
    session_id: &str,
    name: &str,
    scope: &DeleteScope<'_>,
    path: Option<&str>,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let (named, domain) = match scope {
        DeleteScope::PageUrl(url) => {
            let r = client
                .send_to_target(session_id, "Network.getCookies", json!({ "urls": [url] }))
                .await?;
            (named_in(&r["cookies"], name), None)
        }
        // `getCookies` looks cookies up by URL, which misses those on other
        // paths, so a domain-wide delete lists the profile's cookies instead.
        DeleteScope::Domain(d) => (
            profile_cookies_named(client, session_id, name).await?,
            Some(*d),
        ),
    };
    let matching = named
        .iter()
        .filter(|c| domain.is_none_or(|d| c["domain"] == d))
        .filter(|c| path.is_none_or(|p| c["path"] == p))
        .cloned()
        .collect();
    Ok((matching, named))
}

/// The cookies in a `Network.get*Cookies` list named `name`.
fn named_in(cookies: &Value, name: &str) -> Vec<Value> {
    cookies
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["name"] == name)
        .cloned()
        .collect()
}

/// Every cookie named `name` in the profile.
async fn profile_cookies_named(
    client: &mut CdpClient,
    session_id: &str,
    name: &str,
) -> Result<Vec<Value>> {
    let r = client
        .send_to_target(session_id, "Network.getAllCookies", json!({}))
        .await?;
    Ok(named_in(&r["cookies"], name))
}

/// A `cookies` command that reads back exactly these cookies' domains and
/// paths. A bare `cookies --name` reads the page's URL, which after a
/// `--domain` delete may be none of them. https reaches Secure cookies and
/// the rest alike.
fn recheck_command(name: &str, cookies: &[Value]) -> String {
    let mut urls: Vec<String> = cookies
        .iter()
        .map(|c| {
            let host = c["domain"].as_str().unwrap_or("").trim_start_matches('.');
            let path = c["path"].as_str().unwrap_or("/");
            format!("--url {}", shell_quote(&format!("https://{host}{path}")))
        })
        .collect();
    urls.sort();
    urls.dedup();
    format!("`cookies --name {} {}`", shell_quote(name), urls.join(" "))
}

/// `s` as one single-quoted shell word. A site chooses its cookies' names
/// and paths (`Path=/$(id)` is a valid path), and the recovery command is
/// meant to be pasted, so nothing in it may reach the shell unquoted.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Where cookies of the name a delete missed do exist. A common name (`sid`)
/// can be set by many sites, so the list stops at a few.
fn same_name_hint(named: &[Value]) -> String {
    const SHOWN: usize = 10;
    let mut list: Vec<String> = named.iter().take(SHOWN).map(describe).collect();
    if named.len() > SHOWN {
        list.push(format!("and {} more", named.len() - SHOWN));
    }
    format!(
        "[note] Cookies with that name: {}. --domain takes the domain as written there, \
         leading dot included.",
        list.join("; ")
    )
}

/// Delete cookies by name, each by its exact domain, path and partition, then
/// look again: `Network.deleteCookies` answers the same whether it deleted
/// anything or not, so the report is what actually went.
pub async fn delete_cookies(
    client: &mut CdpClient,
    session_id: &str,
    name: &str,
    domain: Option<&str>,
    path: Option<&str>,
    format: OutputFormat,
) -> Result<CommandResult> {
    let scope = match domain {
        Some(d) => DeleteScope::Domain(d),
        None => DeleteScope::PageUrl(client.current_url(session_id).await?),
    };
    let (matching, named) = deletion_candidates(client, session_id, name, &scope, path).await?;
    if matching.is_empty() {
        let mut msg = format!("No cookie named {name:?} on {}", scope.place());
        if let Some(p) = path {
            write!(msg, " with path {p}").unwrap();
        }
        msg.push('.');
        let mut result = if format.is_text() {
            CommandResult::output(msg)
        } else {
            CommandResult::output(format_structured(&json!({ "deleted": [] }), format)?)
                .with_note(format!("[note] {msg}"))
        };
        // A page-URL lookup only saw this page's cookies; the hint looks
        // across the profile, where the cookie the caller meant may be.
        let elsewhere = match scope {
            DeleteScope::PageUrl(_) => profile_cookies_named(client, session_id, name).await?,
            DeleteScope::Domain(_) => named,
        };
        if !elsewhere.is_empty() {
            result = result.with_note(same_name_hint(&elsewhere));
        }
        return Ok(result);
    }
    for (done, c) in matching.iter().enumerate() {
        let mut params = json!({ "name": name, "domain": c["domain"], "path": c["path"] });
        if let Some(key) = c.get("partitionKey").filter(|k| !k.is_null()) {
            params["partitionKey"] = key.clone();
        }
        if let Err(e) = client
            .send_to_target(session_id, "Network.deleteCookies", params)
            .await
        {
            // Chrome acknowledged the earlier deletes, but only the check
            // after the loop confirms them, and it never ran.
            let mut msg = format!(
                "Chrome acknowledged deleting {done} of {} cookies, then the delete of {} \
                 failed; none of them was checked, so {} shows what is left",
                matching.len(),
                describe(c),
                recheck_command(name, &matching[..=done])
            );
            for acked in &matching[..done] {
                write!(msg, "\n  acknowledged: {}", describe(acked)).unwrap();
            }
            return Err(e.context(msg));
        }
    }
    let (left, _) = deletion_candidates(client, session_id, name, &scope, path)
        .await
        .map_err(|e| {
            let mut msg = format!(
                "Chrome acknowledged deleting {} cookies, but the check that they are gone \
                 failed, so {} shows what is left",
                matching.len(),
                recheck_command(name, &matching)
            );
            for acked in &matching {
                write!(msg, "\n  acknowledged: {}", describe(acked)).unwrap();
            }
            e.context(msg)
        })?;
    let (gone, stayed): (Vec<Value>, Vec<Value>) = matching
        .into_iter()
        .partition(|c| !left.iter().any(|l| cookie_key(l) == cookie_key(c)));
    if !stayed.is_empty() {
        let mut msg = format!(
            "Deleted {} of {} cookies. Still there:",
            gone.len(),
            gone.len() + stayed.len()
        );
        for c in &stayed {
            write!(msg, "\n  {}", describe(c)).unwrap();
        }
        bail!(msg);
    }
    if !format.is_text() {
        let report = json!({ "deleted": gone.iter().map(identity).collect::<Vec<_>>() });
        return Ok(CommandResult::output(format_structured(&report, format)?));
    }
    let mut out = match gone.len() {
        1 => "Deleted 1 cookie:".to_string(),
        n => format!("Deleted {n} cookies:"),
    };
    for c in &gone {
        write!(out, "\n  {}", describe(c)).unwrap();
    }
    Ok(CommandResult::output(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(name: &str, value: &str, path: &str) -> Value {
        json!({
            "name": name, "value": value, "domain": ".a.test", "path": path,
            "expires": 1_798_761_600.0, "session": false,
            "httpOnly": true, "secure": true, "sameSite": "Lax",
        })
    }

    /// The table is for a terminal and transcripts, so no value appears in it.
    #[test]
    fn the_table_shows_lengths_not_values() {
        let session = json!({
            "name": "sid", "value": "s3cr3t-token", "domain": "a.test", "path": "/",
            "expires": -1, "session": true, "httpOnly": true, "secure": true,
            "partitionKey": {"topLevelSite": "https://a.test", "hasCrossSiteAncestor": false},
        });
        let theme = cookie("theme", "dark", "/app");
        let table = cookie_table(&[&session, &theme], &["https://a.test/".into()]);
        assert!(
            !table.contains("s3cr3t") && !table.contains("dark"),
            "{table}"
        );
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(
            lines[0],
            "NAME   DOMAIN   PATH  EXPIRES               FLAGS                         LENGTH"
        );
        assert_eq!(
            lines[1],
            "sid    a.test   /     session               HttpOnly Secure Partitioned   12"
        );
        assert_eq!(
            lines[2],
            "theme  .a.test  /app  2027-01-01 00:00 UTC  HttpOnly Secure SameSite=Lax  4"
        );
        assert_eq!(
            cookie_table(&[], &["https://a.test/".into()]),
            "No cookies for https://a.test/."
        );
    }

    #[test]
    fn the_header_lists_longer_paths_first() {
        let root = cookie("a", "1", "/");
        let deep = cookie("b", "2", "/app/x");
        assert_eq!(cookie_header(&[&root, &deep]), "b=2; a=1");
        assert_eq!(cookie_header(&[]), "");
    }

    /// Two `sid` cookies at `/` on different domains are ordered by creation
    /// time in a real header, which `Network.getCookies` cannot tell us.
    #[test]
    fn equal_depth_cookies_with_one_name_are_ambiguous() {
        let mut parent = cookie("sid", "parent", "/");
        parent["domain"] = json!(".a.test");
        let mut host = cookie("sid", "host", "/");
        host["domain"] = json!("app.a.test");
        assert!(header_order_is_ambiguous(&[&parent, &host]));
        // Different names at the same depth, or the same name at different
        // depths, keep the browser's order from the path-length sort alone.
        assert!(!header_order_is_ambiguous(&[
            &parent,
            &cookie("theme", "dark", "/")
        ]));
        assert!(!header_order_is_ambiguous(&[
            &parent,
            &cookie("sid", "app", "/app")
        ]));
    }

    /// A cookie set without a name (`Set-Cookie: AAA`) goes as its bare
    /// value, as Chrome sends it.
    #[test]
    fn a_nameless_cookie_goes_as_its_value() {
        let nameless = cookie("", "AAA", "/");
        let named = cookie("b", "2", "/");
        assert_eq!(cookie_header(&[&nameless, &named]), "AAA; b=2");
    }

    /// The header is for one URL, the page's or a single `--url`; the table
    /// and the structured output take any number.
    #[test]
    fn a_header_is_for_one_url() {
        let urls =
            |n: usize| -> Vec<String> { (0..n).map(|i| format!("https://a.test/{i}/")).collect() };
        for n in [0, 1] {
            assert!(check_header_args(true, &urls(n), OutputFormat::Text).is_ok());
        }
        let err = check_header_args(true, &urls(2), OutputFormat::Text).unwrap_err();
        assert!(err.to_string().contains("at most one --url"), "{err}");
        for format in [OutputFormat::Text, OutputFormat::Json, OutputFormat::Toon] {
            assert!(check_header_args(false, &urls(2), format).is_ok());
        }
        assert!(check_header_args(true, &urls(1), OutputFormat::Json).is_err());
    }

    /// What Chrome 159 returns from `Network.getCookies` for a session
    /// cookie set over https.
    fn stored(name: &str, domain: &str) -> Value {
        json!({
            "name": name, "value": "v", "domain": domain, "path": "/",
            "expires": -1, "size": 2, "httpOnly": true, "secure": true,
            "session": true, "sameSite": "Lax", "priority": "Medium",
            "sourceScheme": "Secure", "sourcePort": 443,
        })
    }

    #[test]
    fn expires_takes_unix_seconds_or_a_dated_timezone() {
        assert_eq!(parse_expires("1798761600"), Ok(1_798_761_600.0));
        assert_eq!(parse_expires("1831829533.585953"), Ok(1_831_829_533.585953));
        assert_eq!(parse_expires("2027-01-01T00:00:00Z"), Ok(1_798_761_600.0));
        assert_eq!(
            parse_expires("2027-01-01T08:00:00+08:00"),
            Ok(1_798_761_600.0)
        );
        assert_eq!(
            parse_expires("2027-01-01T00:00:00.25Z"),
            Ok(1_798_761_600.25)
        );
        // No timezone would be a guess hours off; no time, a guess too.
        for bad in [
            "2027-01-01T00:00:00",
            "2027-01-01",
            "tomorrow",
            "NaN",
            "inf",
        ] {
            let err = parse_expires(bad).unwrap_err();
            assert!(err.contains("RFC 3339"), "{bad}: {err}");
        }
    }

    #[test]
    fn same_site_is_spelled_as_chrome_wants() {
        assert_eq!(parse_same_site("lax"), Ok("Lax".to_string()));
        assert_eq!(parse_same_site("NONE"), Ok("None".to_string()));
        assert_eq!(parse_same_site("Strict"), Ok("Strict".to_string()));
        assert!(parse_same_site("relaxed").is_err());
    }

    /// The read-only fields go, the rest goes back as Chrome reported it, and
    /// a session cookie's `expires: -1` is dropped rather than sent as a past
    /// date that would delete it.
    #[test]
    fn a_stored_cookie_goes_back_as_it_was_read() {
        let text = json!([stored("sid", "a.test")]).to_string();
        let params = params_from_json(&text, None).unwrap();
        assert_eq!(
            params,
            vec![json!({
                "name": "sid", "value": "v", "domain": "a.test", "path": "/",
                "httpOnly": true, "secure": true, "sameSite": "Lax", "priority": "Medium",
                "sourceScheme": "Secure", "sourcePort": 443,
            })]
        );
        let mut lasting = stored("sid", "a.test");
        lasting["session"] = json!(false);
        lasting["expires"] = json!(1_831_829_533.5);
        let params = params_from_json(&lasting.to_string(), None).unwrap();
        assert_eq!(params[0]["expires"], json!(1_831_829_533.5));
        // Expiry 0 is a date in 1970, not "unset": it stays, so set_cookies
        // skips the cookie instead of making it a session cookie.
        lasting["expires"] = json!(0);
        let params = params_from_json(&lasting.to_string(), None).unwrap();
        assert_eq!(params[0]["expires"], json!(0.0));
        let (send, skipped) = split_expired(params, 1_798_761_600.0);
        assert!(send.is_empty() && skipped.len() == 1);
        // A cookie that says it is not a session cookie keeps even a
        // negative expiry, and is skipped as expired.
        lasting["expires"] = json!(-1);
        let params = params_from_json(&lasting.to_string(), None).unwrap();
        assert_eq!(params[0]["expires"], json!(-1.0));
        // Without `session`, a negative expiry is CDP's "not set".
        let bare = params_from_json(r#"{"name": "a", "value": "1", "expires": -1}"#, None).unwrap();
        assert!(bare[0].get("expires").is_none());
    }

    /// Expiry is compared to the millisecond, and only the cookies that will
    /// be sent count towards a collision warning: an expired duplicate never
    /// reaches Chrome, so it replaces nothing.
    #[test]
    fn expired_cookies_are_split_off_before_collisions() {
        let now = 1_798_761_600.5;
        let mut fresh = stored("sid", "a.test");
        fresh["expires"] = json!(now + 0.25);
        let mut stale = stored("sid", "a.test");
        stale["expires"] = json!(now - 0.25);
        let (send, skipped) = split_expired(vec![fresh.clone(), stale], now);
        assert_eq!(send, vec![fresh]);
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0]
            .1
            .starts_with("it expired at 2027-01-01 00:00 UTC"));
        assert!(collision_warnings(&send).is_empty());
    }

    /// After a failed delete, the suggested check reads the cookies' own
    /// domains and paths, not the page's URL.
    #[test]
    fn a_failed_delete_suggests_a_check_in_its_own_scope() {
        let mut deep = stored("sid", ".b.test");
        deep["path"] = json!("/private");
        let same_scope = stored("sid", "b.test");
        assert_eq!(
            recheck_command("sid", &[deep, same_scope.clone(), same_scope]),
            "`cookies --name 'sid' --url 'https://b.test/' --url 'https://b.test/private'`"
        );
    }

    /// The site picks the name and path, so the command meant for pasting
    /// keeps every shell character literal.
    #[test]
    fn the_recheck_command_quotes_what_the_site_chose() {
        let mut odd = stored("it's", "b.test");
        odd["path"] = json!("/$(id)&b`x`");
        assert_eq!(
            recheck_command("it's", &[odd]),
            r"`cookies --name 'it'\''s' --url 'https://b.test/$(id)&b`x`'`"
        );
    }

    /// What a POSIX shell makes of the quoted words: the original text.
    #[cfg(unix)]
    #[test]
    fn a_shell_reads_the_quoted_words_back_unchanged() {
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!(
                "printf '%s|' {} {}",
                shell_quote("it's"),
                shell_quote("/$(id)&b`x`")
            ))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "it's|/$(id)&b`x`|");
    }

    /// A failed batch names every cookie it got to, so a caller can tell
    /// what was written without reading the jar again.
    #[test]
    fn a_failed_batch_lists_every_outcome() {
        let out = batch_outcomes(
            &[stored("a", "a.test")],
            &[(stored("b", "a.test"), "Invalid parameters".into())],
            &[(
                stored("c", "a.test"),
                "it expired at 1970-01-01 00:00 UTC".into(),
            )],
        );
        assert_eq!(
            out,
            "\n  refused: b on a.test/ (a.test only): Invalid parameters\
             \n  set: a on a.test/ (a.test only)\
             \n  skipped: c on a.test/ (a.test only): it expired at 1970-01-01 00:00 UTC"
        );
    }

    /// Only Chrome refusing the cookie's fields is a per-cookie refusal; any
    /// other error would fail every cookie after it, so it ends the command.
    #[test]
    fn only_invalid_params_count_as_a_refusal() {
        let refusal = anyhow!(
            "CDP error in Network.setCookie: {{\n  \"code\": -32602,\n  \"message\": \"Invalid parameters\"\n}}"
        );
        let session = anyhow!(
            "CDP error in Network.setCookie: {{\n  \"code\": -32001,\n  \"message\": \"Session with given id not found.\"\n}}"
        );
        // The code decides, not a number the message happens to mention.
        let mentions = anyhow!(
            "CDP error in Network.setCookie: {{\"code\": -32000, \"message\": \"after -32602\"}}"
        );
        assert!(is_refusal(&refusal, "Network.setCookie"));
        assert!(!is_refusal(&session, "Network.setCookie"));
        assert!(!is_refusal(&mentions, "Network.setCookie"));
        assert!(!is_refusal(&refusal, "Network.deleteCookies"));
        assert!(!is_refusal(
            &anyhow!("connection lost"),
            "Network.setCookie"
        ));
    }

    /// `--domain` moves each cookie to the new host and keeps its scope:
    /// the leading dot stays on the ones that had it.
    #[test]
    fn retargeting_keeps_each_cookies_scope() {
        let text = json!([stored("wide", ".a.test"), stored("host", "app.a.test")]).to_string();
        for target in ["b.test", ".b.test"] {
            let params = params_from_json(&text, Some(target)).unwrap();
            assert_eq!(params[0]["domain"], ".b.test", "{target}");
            assert_eq!(params[1]["domain"], "b.test", "{target}");
            assert!(params[0].get("sourcePort").is_none());
            assert_eq!(params[0]["sourceScheme"], "Secure");
        }
        assert!(params_from_json(&text, Some(".")).is_err());
    }

    /// A partitioned cookie left keyed to the old site would be stored and
    /// never sent on the new one.
    #[test]
    fn retargeting_moves_the_partition_too() {
        let mut chip = stored("chip", "a.test");
        chip["partitionKey"] =
            json!({"topLevelSite": "https://a.test", "hasCrossSiteAncestor": true});
        // A copy is for a top-level tab on the new site, so the nested-frame
        // bit goes; without a retarget the key stays exactly as read.
        let params = params_from_json(&chip.to_string(), Some("app.b.test")).unwrap();
        assert_eq!(
            params[0]["partitionKey"],
            json!({"topLevelSite": "https://app.b.test", "hasCrossSiteAncestor": false})
        );
        let kept = params_from_json(&chip.to_string(), None).unwrap();
        assert_eq!(kept[0]["partitionKey"], chip["partitionKey"]);
    }

    #[test]
    fn from_json_names_what_is_wrong_with_its_input() {
        let one = params_from_json(&stored("sid", "a.test").to_string(), None).unwrap();
        assert_eq!(one.len(), 1, "a single cookie object is taken too");
        // A hand-written cookie without a domain gets the page's host later.
        let bare = params_from_json(r#"[{"name": "a", "value": "1"}]"#, None).unwrap();
        assert_eq!(bare, vec![json!({"name": "a", "value": "1"})]);
        for (input, expected) in [
            ("not json", "not valid JSON"),
            ("\"sid=1\"", "array of cookies"),
            ("[1]", "JSON object"),
            (r#"[{"value": "1"}]"#, "no \"name\""),
            (r#"[{"name": "sid"}]"#, "\"sid\" has no \"value\""),
        ] {
            let err = params_from_json(input, None).unwrap_err().to_string();
            assert!(err.contains(expected), "{input}: {err}");
        }
    }

    #[test]
    fn a_cookie_without_a_domain_takes_the_pages_host() {
        assert_eq!(page_host("https://app.a.test/x?y#z"), Some("app.a.test"));
        assert_eq!(page_host("http://localhost:3000/"), Some("localhost"));
        assert_eq!(page_host("https://user:pw@a.test"), Some("a.test"));
        assert_eq!(page_host("http://[::1]:8080/"), Some("[::1]"));
        for none in [
            "about:blank",
            "file:///tmp/a.html",
            "chrome://settings/",
            "data:text/html,x",
        ] {
            assert_eq!(page_host(none), None, "{none}");
        }
    }

    /// A retarget keeps a `.a.test` cookie apart from an `a.test` one, but two
    /// host-only cookies from different hosts land on one host, where the
    /// later replaces the earlier.
    #[test]
    fn cookies_merged_by_a_retarget_are_warned_about() {
        let text = json!([
            stored("sid", "a.test"),
            stored("sid", "app.a.test"),
            stored("sid", ".a.test"),
        ])
        .to_string();
        let params = params_from_json(&text, Some("b.test")).unwrap();
        let warnings = collision_warnings(&params);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("2 cookies are named \"sid\" on b.test/"),
            "{}",
            warnings[0]
        );
        assert!(collision_warnings(&params_from_json(&text, None).unwrap()).is_empty());
    }

    /// Two partitioned cookies differing only in `hasCrossSiteAncestor` are
    /// two cookies to Chrome, so neither replaces the other.
    #[test]
    fn the_whole_partition_key_tells_cookies_apart() {
        let mut top = stored("chip", "a.test");
        top["partitionKey"] =
            json!({"topLevelSite": "https://a.test", "hasCrossSiteAncestor": false});
        let mut nested = top.clone();
        nested["partitionKey"]["hasCrossSiteAncestor"] = json!(true);
        assert_ne!(cookie_key(&top), cookie_key(&nested));
        assert!(collision_warnings(&[top.clone(), nested]).is_empty());
        assert_eq!(collision_warnings(&[top.clone(), top]).len(), 1);
    }

    /// Every report spells out the hosts a cookie reaches, since the leading
    /// dot that decides it is easy to miss.
    #[test]
    fn reports_say_which_hosts_a_cookie_reaches() {
        assert_eq!(
            describe(&stored("sid", ".a.test")),
            "sid on .a.test/ (a.test and its subdomains)"
        );
        assert_eq!(
            describe(&stored("sid", "a.test")),
            "sid on a.test/ (a.test only)"
        );
        let mut chip = stored("chip", "a.test");
        chip["partitionKey"] =
            json!({"topLevelSite": "https://a.test", "hasCrossSiteAncestor": false});
        assert_eq!(
            describe(&chip),
            "chip on a.test/ (a.test only, partitioned under https://a.test)"
        );
        // Reports identify a cookie and never carry its value.
        assert!(identity(&chip).get("value").is_none());
    }

    #[test]
    fn the_same_name_hint_stops_at_ten() {
        let named: Vec<Value> = (0..12)
            .map(|i| stored("sid", &format!("s{i}.test")))
            .collect();
        let hint = same_name_hint(&named);
        assert!(
            hint.contains("s9.test") && !hint.contains("s10.test"),
            "{hint}"
        );
        assert!(hint.contains("and 2 more"), "{hint}");
    }
}
