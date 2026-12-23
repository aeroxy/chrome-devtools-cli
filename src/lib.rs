mod approval;
pub mod browser;
pub mod cdp;
pub mod client;
pub mod commands;
pub mod constants;
pub mod daemon;
pub mod error;
pub mod format;
pub mod friendly;
pub mod protocol;
pub mod remote_object;
pub mod result;
pub mod telemetry;

use crate::commands::input::MouseButton;
use crate::protocol::DaemonRequest;
use anyhow::Result;
use clap::error::ErrorKind;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use serde_json::json;
use std::ffi::OsString;

#[derive(Parser)]
#[command(
    name = "chrome-devtools",
    version,
    about = "Chrome DevTools Protocol CLI"
)]
pub struct Cli {
    /// Explicit WebSocket endpoint, ws:// or wss:// (skips auto-connect)
    #[arg(long, global = true, env = "CHROME_WS_ENDPOINT")]
    pub ws_endpoint: Option<String>,

    /// Port of a local DevTools server, e.g. the one shown at chrome://inspect/#remote-debugging (skips auto-connect)
    #[arg(
        long,
        global = true,
        env = "CHROME_PORT",
        conflicts_with = "ws_endpoint",
        value_parser = clap::value_parser!(u16).range(1..)
    )]
    pub port: Option<u16>,

    /// Browser user data directory (for auto-connect)
    #[arg(long, global = true, env = "CHROME_USER_DATA_DIR")]
    pub user_data_dir: Option<String>,

    /// Browser to auto-connect to: chrome, edge
    #[arg(long, global = true, default_value = "chrome", env = "CHROME_BROWSER")]
    pub browser: String,

    /// Browser release channel: stable, beta, canary, dev
    #[arg(long, global = true, default_value = "stable", env = "CHROME_CHANNEL")]
    pub channel: String,

    /// Page index for page-level commands (0-based, from list-pages)
    #[arg(long, short, global = true)]
    pub page: Option<usize>,

    /// Target ID for page-level commands (stable across calls, from command output)
    #[arg(long, short, global = true)]
    pub target: Option<String>,

    /// Output as JSON
    #[arg(long, global = true, conflicts_with = "toon")]
    pub json: bool,

    /// Output as TOON (Token-Oriented Object Notation — compact encoding for LLMs)
    #[arg(long, global = true, conflicts_with = "json")]
    pub toon: bool,

    /// Add URL pattern to the network block list (e.g. "*.png"). Repeatable.
    /// In daemon mode, persisted in daemon memory (per tab) until un-blocked or
    /// cleared; in direct mode (no daemon), applied per-invocation to the
    /// command's session only. Blocks subresources (images, scripts, fetch/XHR,
    /// CDN, trackers); does NOT block top-level navigations (a Chrome
    /// setBlockedURLs limitation).
    #[arg(long, global = true)]
    pub block_url: Vec<String>,

    /// Un-block a previously blocked URL pattern. Repeatable.
    #[arg(long, global = true)]
    pub unblock_url: Vec<String>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand)]
pub enum Commands {
    /// List all open pages/tabs
    ListPages,

    /// Navigate to a URL, or go back/forward/reload
    Navigate {
        /// URL to navigate to
        url: Option<String>,
        #[arg(long)]
        back: bool,
        #[arg(long)]
        forward: bool,
        #[arg(long)]
        reload: bool,
        /// Extra HTTP headers as a JSON object (e.g. '{"Authorization":"Bearer token"}')
        #[arg(long)]
        extra_headers: Option<String>,
        /// Set viewport size as WxH (e.g. 1280x720)
        #[arg(long)]
        viewport: Option<String>,
        /// Set device scale factor (default: 1.0)
        #[arg(long)]
        device_scale_factor: Option<f64>,
        /// Emulate mobile device (sets mobile=true in CDP)
        #[arg(long)]
        mobile: bool,
        /// Set geolocation as lat,lon (e.g. 37.77,-122.41)
        #[arg(long, allow_hyphen_values = true)]
        geolocation: Option<String>,
        /// Geolocation accuracy in meters (default: 100)
        #[arg(long)]
        accuracy: Option<f64>,
        /// Clear all emulation overrides
        #[arg(long)]
        clear_all: bool,
        /// Write output to a file instead of stdout
        #[arg(long, short)]
        output: Option<String>,
    },

    /// Open a new page/tab
    NewPage {
        /// URL to open
        url: String,
        /// Set viewport size as WxH (e.g. 1280x720)
        #[arg(long)]
        viewport: Option<String>,
        /// Set device scale factor (default: 1.0)
        #[arg(long)]
        device_scale_factor: Option<f64>,
        /// Emulate mobile device (sets mobile=true in CDP)
        #[arg(long)]
        mobile: bool,
        /// Set geolocation as lat,lon (e.g. 37.77,-122.41)
        #[arg(long, allow_hyphen_values = true)]
        geolocation: Option<String>,
        /// Geolocation accuracy in meters (default: 100)
        #[arg(long)]
        accuracy: Option<f64>,
        /// Extra HTTP headers as a JSON object (e.g. '{"Authorization":"Bearer token"}')
        #[arg(long)]
        extra_headers: Option<String>,
        /// Open the tab without bringing it to the front, so the tab the user
        /// is looking at keeps focus
        #[arg(long)]
        background: bool,
    },

    /// Close a page/tab
    ClosePage {
        /// Target ID, friendly name, or 0-based index
        id_or_index: Option<String>,
    },

    /// Bring a page to front
    SelectPage {
        /// Target ID, friendly name, or 0-based index
        id_or_index: Option<String>,
    },

    /// Take a screenshot
    Screenshot {
        /// Save to file path (default: print base64 to stdout)
        #[arg(long, short)]
        output: Option<String>,
        /// Image format: png, jpeg, webp
        #[arg(long, default_value = "png")]
        format: String,
        /// Capture full scrollable page
        #[arg(long)]
        full_page: bool,
        /// Compression quality (0-100) for jpeg and webp formats
        #[arg(long)]
        quality: Option<u64>,
        /// Max width in pixels to downscale the captured screenshot
        #[arg(long)]
        max_width: Option<f64>,
        /// Max height in pixels to downscale the captured screenshot
        #[arg(long)]
        max_height: Option<f64>,
    },

    /// Evaluate a JavaScript expression
    Evaluate {
        /// JavaScript expression
        #[arg(allow_hyphen_values = true)]
        expression: String,
        /// Handle dialogs while execution: accept, dismiss, or string for prompt
        #[arg(long)]
        dialog_action: Option<String>,
        /// Write output to a file instead of stdout
        #[arg(long, short)]
        output: Option<String>,
        /// Track URL changes caused by this evaluation (adds two extra CDP round-trips)
        #[arg(long)]
        track_navigation: bool,
    },

    /// Click an element by CSS selector
    Click {
        selector: String,
        /// Mouse button to press
        #[arg(long, value_enum, default_value_t)]
        button: MouseButton,
    },

    /// Click at specific coordinates
    ClickAt {
        #[arg(allow_negative_numbers = true)]
        x: f64,
        #[arg(allow_negative_numbers = true)]
        y: f64,
        /// Mouse button to press
        #[arg(long, value_enum, default_value_t)]
        button: MouseButton,
    },

    /// Fill an input field by CSS selector (a file input takes a local file path)
    Fill {
        selector: String,
        #[arg(allow_hyphen_values = true)]
        value: String,
    },

    /// Type text using keyboard (into currently focused element)
    TypeText {
        #[arg(allow_hyphen_values = true)]
        text: String,
        /// Optional key to press after typing (e.g. Enter)
        #[arg(long)]
        submit_key: Option<String>,
    },

    /// Press a key or key combination (e.g. Enter, Control+A)
    PressKey { key: String },

    /// Hover over an element by CSS selector
    Hover { selector: String },

    /// Take an accessibility tree snapshot
    Snapshot {
        /// Write output to a file instead of stdout
        #[arg(long, short)]
        output: Option<String>,
    },

    /// Read the current page as clean markdown (extracts the main article)
    #[command(name = "read-page")]
    ReadPage {
        /// Write output to a file instead of stdout
        #[arg(long, short)]
        output: Option<String>,
    },

    /// Take a heap snapshot of the page and save it to a file
    #[command(name = "take-heapsnapshot")]
    TakeHeapSnapshot {
        /// Output file path to save the heap snapshot (e.g. heap.heapsnapshot)
        #[arg(long, short)]
        output: String,
    },

    /// Show what keeps a node of a local heap snapshot alive. Offline: parses
    /// the file, no Chrome connection required. Prints the node (class,
    /// detachedness, self size, distance from the root), its direct retainers
    /// closest to the root first (paged with --limit/--offset), and one
    /// retaining path from the root, skipping weak edges: the shortest
    /// through the page's roots, else through the GC roots.
    #[command(name = "inspect-heapsnapshot-node")]
    InspectHeapSnapshotNode {
        /// Path to the .heapsnapshot file to analyze
        #[arg(long, short)]
        file_path: String,
        /// Node ID to inspect
        #[arg(long, short)]
        node_id: u64,
        #[command(flatten)]
        list: commands::memory::ListOptions,
    },

    /// Compare two .heapsnapshot files and report per-class added/deleted nodes.
    /// Offline: parses local files, no Chrome connection required. Classes are
    /// grouped as in the DevTools Memory panel (all functions under
    /// `Function`, `<div id=…>` under `<div>`, detached DOM under
    /// `Detached <div>`). Without --class-index, prints a summary table
    /// sorted by size delta. With --class-index N, prints the objects of row
    /// N (use the idx column from the summary) that were added or deleted, or
    /// stayed and changed size, largest change first. Both are paged with
    /// --limit/--offset. Node IDs in the detail output are directly usable
    /// with `inspect-heapsnapshot-node --node-id`.
    ///
    /// IMPORTANT: take both snapshots of one tab with `take-heapsnapshot`,
    /// with no command for another tab in between and the same daemon running
    /// throughout. Nodes are matched by V8 heap object ID, which V8 renumbers
    /// when the daemon's session leaves the tab, the daemon exits, or another
    /// debugger detaches from it, and the new IDs overlap the old ones, so
    /// the diff then pairs unrelated objects.
    #[command(name = "compare-heapsnapshots")]
    CompareHeapsnapshots {
        /// Path to the base (earlier) .heapsnapshot file
        #[arg(long, short)]
        base: String,
        /// Path to the current (later) .heapsnapshot file
        #[arg(long, short)]
        current: String,
        /// Optional 0-based row index from the summary output. When omitted,
        /// prints the summary table; when present, prints per-id detail for
        /// that class.
        #[arg(long)]
        class_index: Option<usize>,
        #[command(flatten)]
        list: commands::memory::ListOptions,
    },

    /// Manage page emulation (viewport, geolocation, CSS media, etc.)
    Emulate {
        /// Set viewport size as WxH (e.g. 1280x720)
        #[arg(long)]
        viewport: Option<String>,
        /// Set device scale factor (default: 1.0)
        #[arg(long)]
        device_scale_factor: Option<f64>,
        /// Emulate mobile device (sets mobile=true in CDP)
        #[arg(long)]
        mobile: bool,
        /// Set geolocation as lat,lon (e.g. 37.77,-122.41)
        #[arg(long, allow_hyphen_values = true)]
        geolocation: Option<String>,
        /// Geolocation accuracy in meters (default: 100)
        #[arg(long)]
        accuracy: Option<f64>,
        /// Clear viewport override
        #[arg(long)]
        clear_viewport: bool,
        /// Clear geolocation override
        #[arg(long)]
        clear_geolocation: bool,
        /// Clear all emulation overrides
        #[arg(long)]
        clear_all: bool,
        /// Clear network blocklist only
        #[arg(long)]
        clear_blocks: bool,
        /// Emulate a CSS media type: print or screen
        #[arg(long, value_name = "print|screen")]
        media: Option<String>,
        /// Emulate a CSS media feature as name=value (repeatable), e.g.
        /// prefers-color-scheme=dark, prefers-reduced-motion=reduce,
        /// forced-colors=active. Supported: prefers-color-scheme,
        /// prefers-reduced-motion, prefers-reduced-transparency,
        /// prefers-contrast, forced-colors, color-gamut
        #[arg(long, value_name = "NAME=VALUE")]
        media_feature: Vec<String>,
        /// Clear CSS media emulation (type and features)
        #[arg(long)]
        clear_media: bool,
        /// Draw a ripple on the page wherever this CLI clicks, for a person
        /// watching or a recording
        #[arg(long, conflicts_with = "hide_clicks")]
        show_clicks: bool,
        /// Stop drawing it
        #[arg(long)]
        hide_clicks: bool,
        // Note: --block-url / --unblock-url are global flags (see `Cli`); they
        // work on `emulate` via clap's global-arg inheritance.
    },

    /// Answer this tab's requests whose URL matches a pattern from the CLI
    /// instead of the network (or fail them with --abort). The latest
    /// matching mock wins; the HTTP cache is off while any is set. Mocks last
    /// while the daemon runs. Without a pattern, lists the tab's mocks.
    ///
    /// Mocks catch the tab's own requests, but not those a cross-site iframe
    /// makes from its own process (its fetches, scripts, images), which reach
    /// the network.
    #[command(name = "mock-network")]
    MockNetwork {
        /// URL glob: * matches any characters, ? one, \ escapes (e.g. "*/api/user*")
        pattern: Option<String>,
        /// HTTP status of the response (default 200)
        #[arg(long, requires = "pattern")]
        status: Option<u16>,
        /// Response header as "Name: value" (repeatable)
        #[arg(long = "header", value_name = "HEADER", requires = "pattern")]
        headers: Vec<String>,
        /// Response body text; attach text that starts with a dash, as in
        /// --body=-1
        // No allow_hyphen_values: any text is a valid body, so a flag taken
        // as one (`--body --abort`) would install the wrong mock unnoticed.
        #[arg(long, conflicts_with = "body_file", requires = "pattern")]
        body: Option<String>,
        /// File whose bytes are the response body
        #[arg(long, requires = "pattern")]
        body_file: Option<String>,
        /// Fail matching requests with a network error instead
        #[arg(long, requires = "pattern", conflicts_with_all = ["status", "headers", "body", "body_file"])]
        abort: bool,
        /// Only requests of this type (Document, Script, Stylesheet, Image, XHR, Fetch, ...)
        #[arg(long, requires = "pattern")]
        resource_type: Option<String>,
    },

    /// Remove the tab's network mocks with exactly this pattern, or all of them
    #[command(name = "remove-network-mock")]
    RemoveNetworkMock {
        /// Pattern as given to mock-network; omit to remove every mock on the tab
        pattern: Option<String>,
    },

    /// Show the CSS that applies to the first element matching a selector:
    /// computed values, matched rules (highest precedence first, overridden
    /// declarations tagged, var() values resolved), inline style, and
    /// inherited rules
    #[command(name = "css-styles")]
    CssStyles {
        /// CSS selector; the first match in the page's main document is used
        selector: String,
        /// Also show these computed properties (repeatable or comma-separated;
        /// shorthands such as margin work too)
        #[arg(long, value_delimiter = ',', value_name = "PROPERTY")]
        computed: Vec<String>,
        /// Also show rules from the browser's user-agent stylesheet
        #[arg(long)]
        ua_rules: bool,
    },

    /// Add a virtual WebAuthn authenticator to the page so
    /// navigator.credentials.create()/get() succeed without a real device.
    /// Omitted flags keep the current values; with no flags it adds one with
    /// the defaults, or shows the current one and its credentials. Changing
    /// protocol, transport, or key/verification support replaces the
    /// authenticator and deletes its credentials. Run it before the page calls
    /// navigator.credentials, and keep the tab in front (select-page): Chrome
    /// rejects WebAuthn calls from a background tab
    #[command(name = "configure-webauthn")]
    ConfigureWebauthn {
        /// Authenticator protocol: ctap2 (default) or u2f
        #[arg(long, value_name = "ctap2|u2f")]
        protocol: Option<String>,
        /// internal (default; a platform authenticator like Touch ID), or a
        /// roaming key: usb, nfc, ble, hybrid
        #[arg(long, value_name = "TRANSPORT")]
        transport: Option<String>,
        /// Whether it can store discoverable credentials (passkeys). Default
        /// true; always false for u2f
        #[arg(long, value_name = "true|false")]
        has_resident_key: Option<bool>,
        /// Whether it supports user verification (PIN, biometrics). Default
        /// true; always false for u2f
        #[arg(long, value_name = "true|false")]
        has_user_verification: Option<bool>,
        /// Whether user verification succeeds; false tests a failed
        /// verification. Default true
        #[arg(long, value_name = "true|false")]
        is_user_verified: Option<bool>,
        /// Remove the virtual authenticator(s) from the page
        #[arg(long, conflicts_with_all = ["protocol", "transport", "has_resident_key", "has_user_verification", "is_user_verified"])]
        remove: bool,
    },

    /// Wait for text to appear on the page
    WaitFor {
        #[arg(allow_hyphen_values = true)]
        text: String,
        #[arg(long, default_value_t = 30000)]
        timeout: u64,
    },

    /// List third-party developer tools exposed by the page
    #[command(name = "list-3p-tools")]
    List3pTools,

    /// Execute a third-party developer tool exposed by the page
    #[command(name = "execute-3p-tool")]
    Execute3pTool {
        /// Name of the tool to execute
        name: String,
        /// JSON-stringified parameters for the tool
        params: Option<String>,
    },

    /// Collect console messages and exceptions from the page
    Console {
        /// Duration in ms for live collection (events remain available to a later drain).
        /// Omit or 0 to drain accumulated events instantly.
        #[arg(long, short, default_value_t = 0)]
        duration: u64,
        /// Filter by message type (e.g. error, warning, log, info). Case-insensitive;
        /// "warn" is accepted as an alias for "warning". Repeatable.
        #[arg(long)]
        r#type: Vec<String>,
    },

    /// Show the cookies Chrome stores for the page's URL, HttpOnly included,
    /// read over the daemon's connection. Partitioned cookies come back only
    /// for the site the page is on, whatever --url says: a cross-site
    /// iframe's shows up with --url set to the iframe's origin, but one
    /// partitioned under another site needs a tab on that site, so its
    /// absence here does not prove Chrome has none. The table leaves values
    /// out; --header, --json and --toon print them
    Cookies {
        /// URL to read the cookies for (repeatable); defaults to the page's URL
        #[arg(long = "url", value_name = "URL")]
        urls: Vec<String>,
        /// Only cookies with this name (repeatable)
        #[arg(long = "name", value_name = "NAME")]
        names: Vec<String>,
        /// Print them as one Cookie request header (name=value; ...), values
        /// included, for one URL: the page's or a single --url
        #[arg(long)]
        header: bool,
    },

    /// Set a cookie, HttpOnly ones included, over the daemon's connection, or
    /// write back the cookies `--json cookies` printed (--from-json). A domain
    /// with a leading dot (.a.test) covers a.test and its subdomains; without
    /// one (a.test) the cookie is for that host only, as `cookies` prints
    /// them. An existing cookie with the same name, domain and path is
    /// replaced. Values are never echoed
    #[command(name = "set-cookie")]
    SetCookie {
        /// Cookie name
        #[arg(
            long,
            required_unless_present = "from_json",
            conflicts_with = "from_json"
        )]
        name: Option<String>,
        /// Cookie value; attach one that starts with a dash, as in --value=-x
        #[arg(
            long,
            required_unless_present = "from_json",
            conflicts_with = "from_json"
        )]
        value: Option<String>,
        /// .a.test for a.test and its subdomains, a.test for that host only
        /// (default: the page's host). With --from-json, moves every cookie
        /// to this host, each keeping its own scope
        #[arg(long)]
        domain: Option<String>,
        /// Path the cookie is sent for
        #[arg(long, default_value = "/", conflicts_with = "from_json")]
        path: String,
        /// Expiry, as unix seconds or an RFC 3339 date with a timezone
        /// (2027-01-01T00:00:00Z); without it, a session cookie
        #[arg(long, value_parser = commands::cookies::parse_expires, conflicts_with = "from_json")]
        expires: Option<f64>,
        /// Hide the cookie from page JavaScript
        #[arg(long, conflicts_with = "from_json")]
        http_only: bool,
        /// Send the cookie over https only
        #[arg(long, conflicts_with = "from_json")]
        secure: bool,
        /// SameSite: Strict, Lax or None
        #[arg(long, value_parser = commands::cookies::parse_same_site, conflicts_with = "from_json")]
        same_site: Option<String>,
        /// File holding cookies as `--json cookies` prints them, or - for stdin
        #[arg(long, value_name = "FILE")]
        from_json: Option<String>,
    },

    /// Delete cookies by name, HttpOnly ones included, over the daemon's
    /// connection, and print which went. Without --domain, deletes the ones
    /// `cookies --name` lists for the page's URL; with it, those on exactly
    /// that domain (.a.test is the cookie covering subdomains, a.test the
    /// host-only one)
    #[command(name = "delete-cookie")]
    DeleteCookie {
        /// Cookie name
        #[arg(long)]
        name: String,
        /// Only the cookies on exactly this domain, as `cookies` prints it
        #[arg(long)]
        domain: Option<String>,
        /// Only the cookies with exactly this path
        #[arg(long)]
        path: Option<String>,
    },

    /// Collect network requests from the page
    Network {
        /// Duration in ms for live collection (events remain available to a later drain).
        /// Omit or 0 to drain accumulated events instantly.
        #[arg(long, short, default_value_t = 0)]
        duration: u64,
        /// Filter by resource type (e.g. document, xhr, fetch, script, stylesheet, image).
        /// Case-insensitive. Repeatable.
        #[arg(long)]
        r#type: Vec<String>,
        /// Also show the headers each request was sent with, Cookie included
        /// when Chrome reports what went over the wire (they can carry
        /// credentials)
        #[arg(long)]
        request_headers: bool,
        /// Also show each response's headers, Set-Cookie included when Chrome
        /// reports what came over the wire
        #[arg(long)]
        response_headers: bool,
    },

    /// Collect console logs from extension service workers
    #[command(name = "sw-logs")]
    SwLogs {
        /// Duration in milliseconds to collect logs (default: 3000)
        #[arg(long, short, default_value_t = 3000)]
        duration: u64,
        /// Filter by extension ID. If omitted, collects from all extensions.
        #[arg(long)]
        extension_id: Option<String>,
    },

    /// Collect network requests extension service workers make
    #[command(name = "sw-network")]
    SwNetwork {
        /// Duration in milliseconds to collect requests (default: 3000)
        #[arg(long, short, default_value_t = 3000)]
        duration: u64,
        /// Filter by extension ID. If omitted, collects from all extensions.
        #[arg(long)]
        extension_id: Option<String>,
        /// Filter by resource type (e.g. fetch, script). Case-insensitive. Repeatable.
        #[arg(long)]
        r#type: Vec<String>,
        /// Also show the headers each request was sent with (they can carry
        /// credentials)
        #[arg(long)]
        request_headers: bool,
        /// Also show each response's headers
        #[arg(long)]
        response_headers: bool,
    },

    /// Run a local JavaScript file in the active page context
    ///
    /// `raw_args` is a clap "last" positional: it only takes effect after a
    /// literal `--`, and everything after that `--` is treated as a raw
    /// argument rather than a flag. Put --output/--track-navigation *before*
    /// the `--`, e.g.: `run-script foo.js --output out.json -- "query" limit=10`
    /// (a bare `run-script foo.js "query"`, with no `--`, is rejected by clap).
    #[command(name = "run-script")]
    RunScript {
        /// Path to the JavaScript file
        file_path: String,
        /// Optional arguments to pass to the script as key=value pairs (can be repeated)
        #[arg(long = "arg", short = 'a')]
        script_args: Vec<String>,
        /// Extra trailing raw/positional arguments. Must be placed after a
        /// literal '--'; put other options before it (see command help).
        #[arg(last = true)]
        raw_args: Vec<String>,
        /// Write output to a file instead of stdout (must precede '--')
        #[arg(long, short)]
        output: Option<String>,
        /// Track URL changes caused by this evaluation (must precede '--')
        #[arg(long)]
        track_navigation: bool,
    },

    /// Run a structured custom site adapter JavaScript function
    ///
    /// `raw_args` is a clap "last" positional: it only takes effect after a
    /// literal `--`, and everything after that `--` is treated as a raw
    /// argument rather than a flag. Put --output/--track-navigation *before*
    /// the `--`, e.g.: `adapter foo.js myFn --output out.json -- "query"`
    /// (a bare `adapter foo.js myFn "query"`, with no `--`, is rejected by clap).
    #[command(name = "adapter")]
    Adapter {
        /// Path to the JavaScript adapter file
        file_path: String,
        /// Name of the function in the adapter to run
        function_name: String,
        /// Optional arguments to pass to the function as key=value pairs (can be repeated)
        #[arg(long = "arg", short = 'a')]
        script_args: Vec<String>,
        /// Extra trailing raw/positional arguments. Must be placed after a
        /// literal '--'; put other options before it (see command help).
        #[arg(last = true)]
        raw_args: Vec<String>,
        /// Write output to a file instead of stdout (must precede '--')
        #[arg(long, short)]
        output: Option<String>,
        /// Track URL changes caused by this evaluation (must precede '--')
        #[arg(long)]
        track_navigation: bool,
    },

    /// List the running daemons and the browser each is attached to
    #[command(name = "list-daemons")]
    ListDaemons,

    /// Stop the background daemon process
    #[command(name = "kill-daemon")]
    KillDaemon {
        /// Skip the confirmation/refusal guard and kill unconditionally.
        ///
        /// Killing the daemon drops any already-approved remote-debugging
        /// connection, and the browser may ask the human to approve the next
        /// one. This does NOT fix "Failed to connect to
        /// Chrome" / "Failed to connect to Microsoft Edge" errors — do not use
        /// it as a retry step.
        #[arg(long)]
        force: bool,

        /// Stop every daemon for this user, whatever browser each is attached
        /// to, instead of only the one for the resolved target.
        ///
        /// Needs no reachable browser, so this is the way to clear daemons
        /// orphaned by a browser that has already exited.
        #[arg(long)]
        all: bool,
    },

    /// Keep the daemon's approved browser connection alive until it is lost
    ///
    /// Checks the connection every 10 seconds, which also keeps the daemon from
    /// exiting on its idle timeout. Runs until stopped (Ctrl-C) or until the
    /// connection is lost. It then exits with an error that says "Lost the
    /// connection to <browser>" (exit code 9, or 6 if the daemon had already
    /// exited) and does not reconnect, because a new connection may need the
    /// human's approval again. Only its first check starts a daemon when none
    /// is running. It does not keep the computer awake, and a sleep can drop
    /// the connection.
    Caffeinate,
}

impl Cli {
    pub fn output_format(&self) -> format::OutputFormat {
        format::OutputFormat::from_flags(self.json, self.toon)
    }

    /// Whether this command operates at the browser level (no page session needed).
    fn is_browser_level(&self) -> bool {
        matches!(
            self.command,
            Commands::ListPages
                | Commands::NewPage { .. }
                | Commands::SwLogs { .. }
                | Commands::SwNetwork { .. }
        )
    }

    /// Get the name of the subcommand as a static string for telemetry logging.
    fn command_name(&self) -> &'static str {
        match &self.command {
            Commands::ListPages => "list-pages",
            Commands::Navigate { .. } => "navigate",
            Commands::NewPage { .. } => "new-page",
            Commands::ClosePage { .. } => "close-page",
            Commands::SelectPage { .. } => "select-page",
            Commands::Screenshot { .. } => "screenshot",
            Commands::Evaluate { .. } => "evaluate",
            Commands::Click { .. } => "click",
            Commands::ClickAt { .. } => "click-at",
            Commands::Fill { .. } => "fill",
            Commands::TypeText { .. } => "type-text",
            Commands::PressKey { .. } => "press-key",
            Commands::Hover { .. } => "hover",
            Commands::Snapshot { .. } => "snapshot",
            Commands::ReadPage { .. } => "read-page",
            Commands::TakeHeapSnapshot { .. } => "take-heapsnapshot",
            Commands::InspectHeapSnapshotNode { .. } => "inspect-heapsnapshot-node",
            Commands::CompareHeapsnapshots { .. } => "compare-heapsnapshots",
            Commands::Emulate { .. } => "emulate",
            Commands::CssStyles { .. } => "css-styles",
            Commands::MockNetwork { .. } => "mock-network",
            Commands::RemoveNetworkMock { .. } => "remove-network-mock",
            Commands::ConfigureWebauthn { .. } => "configure-webauthn",
            Commands::WaitFor { .. } => "wait-for",
            Commands::List3pTools => "list-3p-tools",
            Commands::Execute3pTool { .. } => "execute-3p-tool",
            Commands::Console { .. } => "console",
            Commands::Network { .. } => "network",
            Commands::Cookies { .. } => "cookies",
            Commands::SetCookie { .. } => "set-cookie",
            Commands::DeleteCookie { .. } => "delete-cookie",
            Commands::SwLogs { .. } => "sw-logs",
            Commands::SwNetwork { .. } => "sw-network",
            Commands::RunScript { .. } => "run-script",
            Commands::Adapter { .. } => "adapter",
            Commands::KillDaemon { .. } => "kill-daemon",
            Commands::ListDaemons => "list-daemons",
            Commands::Caffeinate => "caffeinate",
        }
    }
}

/// Whether a PID names a live process.
///
/// `kill(pid, 0)` delivers no signal but performs the same existence and
/// permission checks: `EPERM` means the process exists and is someone else's,
/// which for a daemon list is still "running".
#[cfg(unix)]
fn daemon_pid_alive(pid: i32) -> bool {
    // SAFETY: kill() has no memory-safety preconditions, and signal 0 is the
    // no-op existence probe. The pid is validated positive by the caller, so
    // it cannot address a process group.
    let ret = unsafe { libc::kill(pid as libc::pid_t, 0) };
    ret == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Whether a daemon is actually listening on `sock_path`.
///
/// Used to confirm a PID file still describes a live daemon before signalling
/// it. Connecting is the check: only the daemon binds this path, so a successful
/// connect proves one is alive, while `ECONNREFUSED` proves the opposite — a
/// socket file left behind by a daemon that died without cleaning up.
///
/// The probe sends nothing and drops the connection immediately; the daemon
/// treats that as a read error and continues serving. A daemon wedged inside a
/// CDP call still passes, because the kernel completes the connect from the
/// listen backlog without the daemon having to accept it.
///
/// Any other error (a missing socket file, a permission problem) counts as "not
/// verified" and therefore as not alive: leaving an orphan that exits on its own
/// idle timeout is a better failure than signalling an unrelated process.
#[cfg(unix)]
fn daemon_listening_at(sock_path: &std::path::Path) -> bool {
    std::os::unix::net::UnixStream::connect(sock_path).is_ok()
}

/// Human-readable uptime, coarsened to the largest two units that matter.
fn format_uptime(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m{}s", s / 60, s % 60),
        s => format!("{}h{}m", s / 3600, (s % 3600) / 60),
    }
}

/// Endpoint as `host:port`, dropping the browser-GUID path that makes the full
/// URL too wide to tabulate. Redacted first, since a hosted endpoint can carry
/// an API key in its userinfo or query, and these rows reach agent transcripts.
fn short_endpoint(ws_url: &str) -> String {
    let ws_url = &cdp::redact_endpoint(ws_url);
    // Auto-connect only ever builds ws://, but --ws-endpoint is taken verbatim
    // and may be wss://. Strip the longer scheme first: "ws://" is not a prefix
    // of "wss://", but checking in the other order would still be a trap for
    // anyone adding schemes later.
    ws_url
        .strip_prefix("wss://")
        .or_else(|| ws_url.strip_prefix("ws://"))
        .unwrap_or(ws_url)
        .split('/')
        .next()
        .unwrap_or(ws_url)
        .to_string()
}

/// Print one row per daemon: which browser it is attached to, where, and for
/// how long.
///
/// Reads only on-disk daemon state, so it works when every browser is gone.
/// A daemon whose info sidecar is missing still lists — with `?` columns —
/// because knowing a daemon holds a connection matters more than labeling it.
fn print_daemon_list(format: format::OutputFormat) -> Result<()> {
    #[derive(serde::Serialize)]
    struct Row {
        pid: Option<u32>,
        browser: String,
        endpoint: String,
        uptime_secs: Option<u64>,
        running: Option<bool>,
        key: String,
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());

    let mut rows = Vec::new();
    for key in protocol::enumerate_instance_keys() {
        let info: Option<protocol::DaemonInfo> = std::fs::read(protocol::info_path(&key))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());

        // Same validation kill-daemon applies before signalling: a PID file
        // holding 0, or a value outside pid_t, is not a PID we will act on.
        // It matters for a read-only listing too — `kill(0, 0)` probes the
        // caller's own process group and succeeds, so a stray 0 would other-
        // wise be reported as a running daemon.
        #[cfg(unix)]
        let (pid, running) = {
            let contents = read_pid_file_checked(&protocol::pid_path(&key)).ok();
            let pid = contents.as_deref().and_then(parse_pid_file_contents);
            (
                pid.and_then(|p| u32::try_from(p).ok()),
                pid.map(daemon_pid_alive),
            )
        };
        // No cheap liveness probe without libc::kill, so liveness is unknown
        // and the state column stays "?" rather than claiming stale/running.
        #[cfg(not(unix))]
        let (pid, running) = (
            std::fs::read_to_string(protocol::pid_path(&key))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok()),
            None::<bool>,
        );

        rows.push(Row {
            pid,
            browser: info
                .as_ref()
                .map_or_else(|| "?".to_string(), |i| i.browser.clone()),
            endpoint: info
                .as_ref()
                .map_or_else(|| "?".to_string(), |i| short_endpoint(&i.ws_url)),
            uptime_secs: info
                .as_ref()
                .filter(|i| i.started_unix > 0 && now >= i.started_unix)
                .map(|i| now - i.started_unix),
            running,
            key,
        });
    }

    // Newest first: hash order is meaningless to a reader, and "which daemon did
    // I just start" is the usual question. Rows with no info sidecar have no
    // start time, so they sort last, and by key among themselves to stay stable
    // between runs. `enumerate_instance_keys` keeps its own sort, so
    // `kill-daemon --all` still walks a deterministic order.
    rows.sort_by(|a, b| {
        b.uptime_secs
            .is_some()
            .cmp(&a.uptime_secs.is_some())
            .then_with(|| a.uptime_secs.cmp(&b.uptime_secs))
            .then_with(|| a.key.cmp(&b.key))
    });

    // Both structured formats go through the shared encoder, so --toon gets
    // TOON instead of silently falling through to the text table. The empty
    // list is emitted structurally too: `[]` is the answer, not the
    // "No daemons running." sentence, which belongs to text output only.
    if !format.is_text() {
        let value = serde_json::to_value(&rows)?;
        println!("{}", format::format_structured(&value, format)?);
        return Ok(());
    }

    if rows.is_empty() {
        println!("No daemons running.");
        return Ok(());
    }

    println!("PID     BROWSER  ENDPOINT              UPTIME    STATE");
    println!("{}", "-".repeat(58));
    for r in &rows {
        let pid = r.pid.map_or_else(|| "?".to_string(), |p| p.to_string());
        let uptime = r.uptime_secs.map_or_else(|| "?".to_string(), format_uptime);
        let state = match r.running {
            Some(true) => "running",
            Some(false) => "stale",
            None => "?",
        };
        println!(
            "{:<7} {:<8} {:<21} {:<9} {}",
            pid, r.browser, r.endpoint, uptime, state
        );
    }
    if rows.iter().any(|r| r.running == Some(false)) {
        println!("\nstale = PID file with no live process; `kill-daemon --all` clears them.");
    }
    Ok(())
}

/// The endpoint of a running daemon attached to the browser `resolved` names,
/// if there is one, so this command reuses its approved connection instead of
/// spawning a daemon whose handshake the browser may ask a human to approve.
#[cfg(unix)]
fn running_daemon_endpoint(resolved: &str) -> Option<String> {
    pick_running_endpoint(resolved, &daemon_infos(), daemon_is_live)
}

/// No cheap liveness probe on Windows yet, so a command there reuses only the
/// daemon its exact endpoint keys, as before.
#[cfg(not(unix))]
fn running_daemon_endpoint(_resolved: &str) -> Option<String> {
    None
}

/// The pure part of [`running_daemon_endpoint`]: among `candidates` (instance
/// key and info file), the endpoint of the live daemon for the same browser as
/// `resolved`. The exact endpoint comes first, then the newest alias. One port
/// serves one browser session at a time, so when aliases name two sessions the
/// newer one belongs to the browser running now, and the older daemon, still
/// listening until it next talks to the browser, holds a dead connection.
/// While a daemon for the browser is running no alias is spawned, so two live
/// aliases of one session only come from a race or an older binary.
///
/// It returns the daemon's endpoint rather than its key, so everything after
/// it (the key, `caffeinate`, a respawn if the daemon exits a moment later)
/// works from one endpoint.
#[cfg_attr(not(unix), allow(dead_code))]
fn pick_running_endpoint(
    resolved: &str,
    candidates: &[(String, protocol::DaemonInfo)],
    is_live: impl Fn(&str) -> bool,
) -> Option<String> {
    let mut matches: Vec<&(String, protocol::DaemonInfo)> = candidates
        .iter()
        // A daemon files its info under the key of its own endpoint; one that
        // does not would send this command to a socket nobody checked.
        .filter(|(key, info)| {
            protocol::same_browser(&info.ws_url, resolved)
                && protocol::instance_key(&info.ws_url) == *key
        })
        .collect();
    matches.sort_by_key(|(_, info)| {
        (
            info.ws_url != resolved,
            std::cmp::Reverse(info.started_unix),
        )
    });
    matches
        .into_iter()
        .find(|(key, _)| is_live(key))
        .map(|(_, info)| info.ws_url.clone())
}

/// Every daemon of this user with a readable info file, live or not.
#[cfg(unix)]
fn daemon_infos() -> Vec<(String, protocol::DaemonInfo)> {
    protocol::enumerate_instance_keys()
        .into_iter()
        .filter_map(|key| read_daemon_info_checked(&key).map(|info| (key, info)))
        .collect()
}

/// Whether the daemon for `key` is running: its PID names a live process and
/// something answers on its socket.
#[cfg(unix)]
fn daemon_is_live(key: &str) -> bool {
    read_pid_file_checked(&protocol::pid_path(key))
        .ok()
        .as_deref()
        .and_then(parse_pid_file_contents)
        .is_some_and(daemon_pid_alive)
        && daemon_listening_at(&protocol::socket_path(key))
}

/// Daemons other than `key` that are running now, for the hint after a failed
/// new connection.
fn other_live_daemons(key: &str) -> Vec<protocol::DaemonInfo> {
    #[cfg(unix)]
    {
        daemon_infos()
            .into_iter()
            .filter(|(k, _)| k != key && daemon_is_live(k))
            .map(|(_, info)| info)
            .collect()
    }
    #[cfg(not(unix))]
    {
        let _ = key;
        Vec::new()
    }
}

/// What to tell the caller when the daemon this command just started could
/// not connect while other daemons are running: the usual cause is connection
/// flags or `CHROME_*` variables that differ from the ones that started them,
/// and the agent cannot see an exported variable in the command it typed.
/// `None` when no other daemon runs, since then there is nothing to point at.
fn new_connection_hint(
    others: &[protocol::DaemonInfo],
    now_unix: u64,
    endpoint: &str,
    source: &str,
) -> Option<String> {
    if others.is_empty() {
        return None;
    }
    let list = others
        .iter()
        .map(|info| {
            let up = now_unix
                .checked_sub(info.started_unix)
                .filter(|_| info.started_unix > 0)
                .map_or_else(String::new, |s| format!(", up {}", format_uptime(s)));
            format!(
                "{} at {} (PID {}{up})",
                info.browser,
                short_endpoint(&info.ws_url),
                info.pid
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    Some(format!(
        "Already running: {list}.\nThis command resolved {endpoint} from {source}, which \
         none of them serves, so it asked for a new connection.\nIf you meant one of those \
         browsers, rerun with the connection flags that started its daemon (none for the \
         user's own browser) instead of waiting for approval."
    ))
}

/// The connection settings this command was given, each as the caller wrote
/// it: a flag, or an environment variable they may not know is exported.
fn endpoint_source(cli: &Cli, matches: &clap::ArgMatches) -> String {
    use clap::parser::ValueSource;
    let settings = [
        ("ws_endpoint", "--ws-endpoint", "CHROME_WS_ENDPOINT", None),
        (
            "port",
            "--port",
            "CHROME_PORT",
            cli.port.map(|p| p.to_string()),
        ),
        (
            "user_data_dir",
            "--user-data-dir",
            "CHROME_USER_DATA_DIR",
            cli.user_data_dir.clone(),
        ),
        (
            "browser",
            "--browser",
            "CHROME_BROWSER",
            Some(cli.browser.clone()),
        ),
        (
            "channel",
            "--channel",
            "CHROME_CHANNEL",
            Some(cli.channel.clone()),
        ),
    ];
    let given: Vec<String> = settings
        .into_iter()
        .filter_map(|(id, flag, env, value)| {
            // The endpoint itself is shown redacted beside this, so its value
            // (which may hold a key) is not repeated.
            let shown = |sep: &str| {
                value
                    .as_ref()
                    .map_or(String::new(), |v| format!("{sep}{v}"))
            };
            match matches.value_source(id)? {
                ValueSource::CommandLine => Some(format!("{flag}{}", shown(" "))),
                ValueSource::EnvVariable => Some(format!("{env}{} in the environment", shown("="))),
                _ => None,
            }
        })
        .collect();
    if given.is_empty() {
        "auto-connect with no connection flags".to_string()
    } else {
        given.join(", ")
    }
}

/// Add [`new_connection_hint`] to the failure of a daemon this command just
/// spawned for `ws_url`.
fn add_new_connection_hint(
    resp: &mut protocol::DaemonResponse,
    cli: &Cli,
    matches: &clap::ArgMatches,
    key: &str,
    ws_url: &str,
) {
    // The code, not the text, which pages can imitate.
    if resp.success || resp.error_code != Some(error::ErrorCode::ChromeConnection.code()) {
        return;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Some(hint) = new_connection_hint(
        &other_live_daemons(key),
        now,
        &cdp::redact_endpoint(ws_url),
        &endpoint_source(cli, matches),
    ) {
        resp.error.push_str("\n\n");
        resp.error.push_str(&hint);
    }
}

/// Stop the daemon instance identified by `key`, removing its socket, info and
/// PID files.
///
/// Split out of `kill-daemon` so the same ownership-checked, signal-once logic
/// serves both the target-scoped kill and the `--all` sweep. Prints what it did
/// (or that there was nothing to do) and returns an error only when the daemon
/// may still be running — the caller decides whether one failure aborts a
/// whole sweep.
async fn stop_daemon_instance(key: &str) -> Result<()> {
    stop_daemon_at(
        &protocol::lock_path(),
        &protocol::pid_path(key),
        &protocol::info_path(key),
        #[cfg(unix)]
        &protocol::socket_path(key),
    )
    .await
}

/// Stop the pre-instance-key daemon (`chrome-devtools-daemon-<uid>.pid`) left
/// by a version that ran one daemon per user.
///
/// Swept by `--all` only: it is attached to some browser we can no longer
/// identify, so no scoped target can claim it, and after an upgrade nothing
/// else will ever reach it. Silent when the files don't exist, which is the
/// common case.
async fn stop_legacy_unkeyed_daemon() -> Result<bool> {
    let pid_path = protocol::legacy_unkeyed_pid_path();
    if !pid_path.exists() {
        return Ok(false);
    }
    // No info sidecar existed in that layout; point at a path that is
    // guaranteed absent so the removal is a no-op.
    let info_path = pid_path.with_extension("info");
    stop_daemon_at(
        &protocol::lock_path(),
        &pid_path,
        &info_path,
        #[cfg(unix)]
        &protocol::legacy_unkeyed_socket_path(),
    )
    .await
    .map(|()| true)
}

/// Signal one daemon and remove its files, given their paths.
///
/// The ownership-checked read and single SIGTERM live here so the keyed and
/// legacy layouts cannot drift apart in how carefully they treat a predictable
/// path in shared `/tmp`.
async fn stop_daemon_at(
    lock_path: &std::path::Path,
    pid_path: &std::path::Path,
    info_path: &std::path::Path,
    #[cfg(unix)] sock_path: &std::path::Path,
) -> Result<()> {
    // Held across the whole read -> probe -> signal sequence, and it must be
    // the same lock the daemon takes to write its PID file and bind its socket.
    //
    // Without it the liveness probe below proves only that *some* daemon holds
    // the key, not that the PID already in hand is that daemon's: a daemon can
    // start between the read and the probe, so the read could return a stale
    // PID the OS has since recycled while the probe sees the newcomer's
    // listener — and the signal would land on an unrelated process. Holding the
    // lock makes the two observations one atomic step.
    //
    // This cannot be blocked by a daemon wedged inside a CDP call: the daemon
    // drops the startup lock before entering its accept loop, so only a
    // concurrent startup or cleanup contends, and both are brief.
    #[cfg(unix)]
    let _startup_lock = {
        use anyhow::Context as _;
        daemon::lock_daemon_files_at(lock_path).await.context(
            "Could not take the daemon startup lock, so a PID could not be safely matched to \
             its daemon; nothing was signalled. Retry — a concurrent daemon start or shutdown \
             holds this lock only briefly.",
        )?
    };

    // Ownership-checked read: the path is predictable in shared /tmp, so
    // never act on a PID file that was planted there by another user.
    #[cfg(unix)]
    let read_result = read_pid_file_checked(pid_path);
    #[cfg(not(unix))]
    let read_result = {
        use anyhow::Context as _;
        std::fs::read_to_string(pid_path)
            .with_context(|| format!("Failed to read PID file {}", pid_path.display()))
    };
    match read_result {
        Ok(pid_str) => {
            #[cfg(unix)]
            {
                // parse_pid_file_contents enforces the safety rules for
                // what may be passed to kill() (no pid 0, no pid_t
                // overflow — see its doc comment).
                let pid = parse_pid_file_contents(&pid_str).ok_or_else(|| {
                    anyhow::anyhow!(
                        "PID {:?} in {} is not a positive integer that fits libc::pid_t; refusing to signal",
                        pid_str.trim(),
                        pid_path.display()
                    )
                })?;
                // Do not signal a PID we cannot tie back to a live daemon.
                // A daemon killed with SIGKILL leaves its PID file behind
                // (cleanup is skipped by design), the OS is free to reuse that
                // PID for an unrelated process of this same user, and SIGTERM
                // would then land on that process instead.
                //
                // Only the daemon binds this socket, and it binds it *after*
                // writing its PID file, both under the startup lock this
                // function holds. So no daemon can have appeared since the read
                // above, and a live listener is proof that the PID just read is
                // that listener's.
                if !daemon_listening_at(sock_path) {
                    let _ = std::fs::remove_file(sock_path);
                    let _ = std::fs::remove_file(info_path);
                    let _ = std::fs::remove_file(pid_path);
                    println!(
                        "Daemon (PID {pid}) is not listening on {}; cleaned up its files \
                         without signalling, since that PID may now belong to another process.",
                        sock_path.display()
                    );
                    return Ok(());
                }
                // Signal the process directly via libc to avoid shelling out
                // to /usr/bin/kill. A return of 0 means the signal was
                // delivered; -1 with errno ESRCH means the process is gone
                // (and the PID file was stale).
                // SAFETY: kill() has no memory-safety preconditions; the
                // pid was validated positive and in pid_t range above, so
                // it cannot alias a process group.
                let ret = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
                if ret == 0 {
                    // Signal delivered — daemon is shutting down; clean up.
                    let _ = std::fs::remove_file(sock_path);
                    let _ = std::fs::remove_file(info_path);
                    let _ = std::fs::remove_file(pid_path);
                    println!("Daemon (PID {pid}) stopped.");
                } else {
                    let err = std::io::Error::last_os_error();
                    if err.raw_os_error() == Some(libc::ESRCH) {
                        // Process is gone — the PID file was stale; clean up.
                        let _ = std::fs::remove_file(sock_path);
                        let _ = std::fs::remove_file(info_path);
                        let _ = std::fs::remove_file(pid_path);
                        println!("Daemon (PID {pid}) was not running. Cleaned up stale files.");
                    } else {
                        // e.g. EPERM: the daemon may still be running. Leave the
                        // socket/PID files so it stays reachable.
                        return Err(anyhow::anyhow!(
                            "Failed to signal daemon (PID {pid}): {err}. Left socket/PID files in place."
                        ));
                    }
                }
            }
            #[cfg(not(unix))]
            {
                let _ = pid_str;
                println!("kill-daemon is only supported on Unix systems.");
            }
        }
        Err(e) if pid_file_missing(&e) => {
            println!("No daemon running (PID file not found).");
        }
        Err(e) => {
            // Surface via the standard error path (uniform formatting,
            // telemetry flush, typed exit code) — matching the EPERM
            // signal-failure case above rather than exiting directly. The
            // error already names the failing operation and the path.
            return Err(e);
        }
    }
    Ok(())
}

/// What to do when `kill-daemon` is invoked, given `--force` and whether
/// stdin is a TTY. Kept pure so the policy is unit-testable without
/// mocking stdin I/O.
#[derive(Debug, PartialEq, Eq)]
enum KillDaemonDecision {
    /// Kill immediately, no confirmation needed.
    Proceed,
    /// Interactive session — ask the human to confirm.
    PromptUser,
    /// Non-interactive (e.g. an agent) without `--force` — refuse outright.
    /// Killing the daemon drops the approved Chrome connection, and the next one
    /// may need a human's approval, so an agent must never do this silently.
    RefuseNonInteractive,
}

/// Parse PID-file contents into a value safe to pass to `libc::kill`.
///
/// Rejects pid 0 — `kill(0, sig)` signals the caller's whole process group —
/// and values that don't fit `libc::pid_t`, where the `as` cast would wrap
/// negative and `kill` would signal process group `-pid` instead.
///
/// Used only by `kill-daemon`'s PID-file handling (current and legacy
/// paths); the daemon itself never parses a PID — it writes its own via
/// `std::process::id()`.
#[cfg(unix)]
fn parse_pid_file_contents(s: &str) -> Option<i32> {
    s.trim()
        .parse::<u32>()
        .ok()
        .filter(|&p| p != 0)
        .and_then(|p| i32::try_from(p).ok())
}

/// Largest PID file we will trust. A PID is at most a few bytes plus
/// surrounding whitespace, so anything bigger is hostile by definition.
#[cfg(unix)]
const MAX_PID_FILE_LEN: u64 = 64;

/// Whether a PID-file read failed only because the file isn't there. That's
/// the ordinary "no daemon running" signal, which callers handle rather than
/// report, so it has to stay distinguishable from every other failure — the
/// reader adds `anyhow` context, so recover the kind from the error chain.
fn pid_file_missing(e: &anyhow::Error) -> bool {
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
}

/// Read a PID file without trusting the path it lives at. PID-file names are
/// predictable and, on Linux, live in shared /tmp — the same threat model as
/// the daemon lock file — so refuse to follow a planted symlink (O_NOFOLLOW)
/// and only accept a regular file owned by this uid. O_NONBLOCK stops a
/// planted FIFO from wedging the open() itself (it has no effect on regular
/// files); the `is_file` check then rejects the FIFO. Oversized files are
/// rejected outright rather than truncated: the parsed PID goes to `kill`, so
/// a hostile file must not be able to smuggle one through in a valid-looking
/// prefix.
///
/// Callers distinguish "no such file" — the common, silent case — with
/// [`pid_file_missing`]; every other error carries path context and is worth
/// reporting.
#[cfg(unix)]
pub(crate) fn read_pid_file_checked(path: &std::path::Path) -> Result<String> {
    read_owned_file_checked(path, MAX_PID_FILE_LEN, "PID file")
}

/// Largest daemon info file we will read. A remote endpoint can carry a long
/// token, but nothing a daemon writes comes near this.
#[cfg(unix)]
const MAX_INFO_FILE_LEN: u64 = 64 * 1024;

/// A daemon's info file, read with the same checks as its PID file, since the
/// endpoint in it decides which daemon a command is sent to.
#[cfg(unix)]
fn read_daemon_info_checked(key: &str) -> Option<protocol::DaemonInfo> {
    let text =
        read_owned_file_checked(&protocol::info_path(key), MAX_INFO_FILE_LEN, "info file").ok()?;
    serde_json::from_str(&text).ok()
}

/// The checks [`read_pid_file_checked`] describes, for any small daemon file.
#[cfg(unix)]
fn read_owned_file_checked(path: &std::path::Path, max_len: u64, what: &str) -> Result<String> {
    use anyhow::Context as _;
    use std::io::Read;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("Failed to open {what} {}", path.display()))?;
    let md = f
        .metadata()
        .with_context(|| format!("Failed to read metadata of {what} {}", path.display()))?;
    // SAFETY: geteuid() is a pure kernel query with no preconditions; it is
    // thread-safe and cannot fail.
    if !md.is_file() || md.uid() != unsafe { libc::geteuid() } {
        anyhow::bail!(
            "{} is not a regular file owned by the current user; refusing to trust it",
            path.display()
        );
    }
    let mut s = String::new();
    // Read one byte past the cap: stopping *at* the cap can't tell a file that
    // fits from one that was truncated, and a truncated prefix ("123\n" plus
    // 60 spaces, then megabytes of anything) still parses as a usable PID.
    // Seeing the extra byte is what makes rejection possible. The cap is also
    // what keeps a large file at this path out of memory.
    f.take(max_len + 1)
        .read_to_string(&mut s)
        .with_context(|| format!("Failed to read {what} {}", path.display()))?;
    if s.len() as u64 > max_len {
        anyhow::bail!(
            "{what} {} is larger than {max_len} bytes; refusing to trust it",
            path.display()
        );
    }
    Ok(s)
}

/// Confirm a live daemon is listening on the legacy (pre-uid-suffix) socket
/// before trusting the legacy PID file. The OS recycles PIDs, so a stale
/// file alone is not evidence the process it names is still our daemon — but
/// something answering length-prefixed JSON on the daemon's socket is. The
/// probe payload is deliberately not a valid `DaemonRequest`: old daemons
/// answer "Invalid request" without ever dialing Chrome. This assumes legacy
/// daemons reply to malformed requests rather than dropping them; if that
/// ever stops holding, the probe times out and lands in the `Err` branch —
/// the safe outcome (files left in place, nothing signaled).
///
/// `Ok(false)` = nothing listening (missing socket / connection refused), so
/// the files are provably stale. `Err` = something accepted the connection
/// but the handshake didn't complete — the caller must treat the daemon's
/// liveness as unknown and leave its files alone. The timeout spans the whole
/// connect/write/read sequence: the socket name is predictable on shared
/// /tmp, so a hostile listener must not be able to stall `kill-daemon` at
/// any step.
#[cfg(unix)]
async fn probe_legacy_daemon() -> Result<bool> {
    use anyhow::Context as _;
    let sock = protocol::legacy_socket_path();
    let sequence = async {
        let mut stream = match tokio::net::UnixStream::connect(&sock).await {
            Ok(s) => s,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Ok(false);
            }
            Err(e) => {
                return Err(e).with_context(|| format!("Failed to connect to {}", sock.display()));
            }
        };
        // The socket path is predictable, so before treating the listener as
        // our daemon, check who is actually on the other end: a legacy daemon
        // was started by this user, so a peer running as any other uid is a
        // squatter. Err (not Ok(false)) so the caller lands in the
        // leave-everything-alone branch rather than the provably-stale one.
        // Both sides of the comparison are effective uids — `peer_cred` reports
        // the peer's euid — matching the identity the file checks use.
        let cred = stream
            .peer_cred()
            .with_context(|| format!("Failed to read peer credentials of {}", sock.display()))?;
        // SAFETY: geteuid() is a pure kernel query with no preconditions; it
        // is thread-safe and cannot fail.
        if cred.uid() != unsafe { libc::geteuid() } {
            anyhow::bail!(
                "Listener on {} runs as uid {}, not the current user; refusing to treat it as the legacy daemon",
                sock.display(),
                cred.uid()
            );
        }
        // Deliberately not a valid `DaemonRequest`, so no legacy daemon dials
        // Chrome to answer it. If a future legacy binary ever drops malformed
        // requests instead of replying, this read times out and degrades to
        // the safe branch (Err — files left in place, nothing signaled).
        protocol::write_msg(&mut stream, b"\"probe\"")
            .await
            .with_context(|| format!("Failed to write probe to {}", sock.display()))?;
        protocol::read_msg(&mut stream)
            .await
            .with_context(|| format!("Failed to read probe response from {}", sock.display()))?;
        Ok(true)
    };
    tokio::time::timeout(std::time::Duration::from_secs(2), sequence)
        .await
        .with_context(|| format!("Probe of legacy daemon socket {} timed out", sock.display()))?
}

fn kill_daemon_decision(force: bool, can_prompt: bool) -> KillDaemonDecision {
    if force {
        KillDaemonDecision::Proceed
    } else if can_prompt {
        KillDaemonDecision::PromptUser
    } else {
        KillDaemonDecision::RefuseNonInteractive
    }
}

/// Build a DaemonRequest from parsed CLI args.
/// Resolve a relative path to an absolute one using the CLI process's CWD.
/// The daemon retains its own startup CWD, so relative paths sent to it would
/// resolve against the wrong directory.
fn absolutize_path(path: &str) -> Result<String> {
    let p = std::path::Path::new(path);
    if p.is_absolute() {
        Ok(path.to_string())
    } else {
        // Fail loudly if the CWD can't be resolved: silently falling back to an
        // empty path would send a bogus relative path to the daemon, which would
        // resolve it against the daemon's (different) startup CWD.
        let cwd = std::env::current_dir().map_err(|e| {
            anyhow::anyhow!(
                "Failed to resolve CLI working directory to absolutize path '{path}': {e}"
            )
        })?;
        Ok(cwd.join(p).to_string_lossy().to_string())
    }
}

fn parse_json_value(v: &str) -> serde_json::Value {
    if v.eq_ignore_ascii_case("true") {
        serde_json::Value::Bool(true)
    } else if v.eq_ignore_ascii_case("false") {
        serde_json::Value::Bool(false)
    } else if v.eq_ignore_ascii_case("null") {
        serde_json::Value::Null
    } else if let Ok(n) = v.parse::<i64>() {
        if n.to_string() == v {
            serde_json::Value::Number(n.into())
        } else {
            serde_json::Value::String(v.to_string())
        }
    } else if let Ok(f) = v.parse::<f64>() {
        if let Some(num) = serde_json::Number::from_f64(f) {
            if num.to_string() == v {
                serde_json::Value::Number(num)
            } else {
                serde_json::Value::String(v.to_string())
            }
        } else {
            serde_json::Value::String(v.to_string())
        }
    } else {
        serde_json::Value::String(v.to_string())
    }
}

/// True for strings that look like an intentional `key=value` key (e.g. `limit`,
/// `safeSearch`, `second_arg`) rather than a positional value that merely
/// contains a literal `=`, like a URL query string (`https://x.com?q=rust`).
fn looks_like_arg_key(k: &str) -> bool {
    let mut chars = k.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Split a `key=value` argument, trim both sides, and parse the value into
/// JSON. Shared by the `named_args` and `raw_args` loops in [`parse_args`].
fn parse_kv(key: &str, value: &str, arg: &str) -> Result<(String, serde_json::Value)> {
    let key = key.trim();
    if key.is_empty() {
        anyhow::bail!("Invalid argument '{arg}': key must not be empty");
    }
    Ok((key.to_string(), parse_json_value(value.trim())))
}

fn parse_args(named_args: &[String], raw_args: &[String]) -> Result<serde_json::Value> {
    let mut map = serde_json::Map::new();

    // Parse named_args (from -a/--arg) first
    for arg in named_args {
        let (k, v) = arg
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("Invalid argument '{arg}': expected key=value"))?;
        let (k, val) = parse_kv(k, v, arg)?;
        map.insert(k, val);
    }

    // Parse raw_args (trailing positional arguments)
    let mut positional_count = 0;
    for arg in raw_args {
        // Only treat `=` as a key/value separator when the part before it looks
        // like an intentional key. Otherwise a positional value containing a
        // literal `=` (e.g. a URL query string) would be misparsed as key=value.
        let kv = arg
            .split_once('=')
            .filter(|(k, _)| looks_like_arg_key(k.trim()));
        if let Some((k, v)) = kv {
            let (k, val) = parse_kv(k, v, arg)?;
            map.insert(k, val);
        } else {
            // Positional argument without a recognized `key=`
            let val = parse_json_value(arg.trim());

            // Populated as `_0`, `_1`, etc.
            map.insert(format!("_{}", positional_count), val.clone());

            // If it's the first positional argument, also map it to `"query"`
            if positional_count == 0 {
                map.insert("query".to_string(), val);
            }
            positional_count += 1;
        }
    }

    Ok(serde_json::Value::Object(map))
}

/// `set-cookie`'s request args: its flags, except that `from_json` carries
/// the file's text rather than its path. The CLI reads the file itself, so
/// `-` can mean its stdin and a relative path its working directory. Stdin is
/// read once and kept: when the daemon can't be reached, the direct fallback
/// builds the args a second time.
fn set_cookie_args(command: &Commands) -> Result<serde_json::Value> {
    static STDIN: std::sync::OnceLock<std::result::Result<String, String>> =
        std::sync::OnceLock::new();
    let Commands::SetCookie {
        name,
        value,
        domain,
        path,
        expires,
        http_only,
        secure,
        same_site,
        from_json,
    } = command
    else {
        unreachable!("set_cookie_args is only called for set-cookie");
    };
    let text = match from_json.as_deref() {
        None => None,
        Some("-") => Some(
            STDIN
                .get_or_init(|| {
                    std::io::read_to_string(std::io::stdin()).map_err(|e| e.to_string())
                })
                .clone()
                .map_err(|e| anyhow::anyhow!("--from-json: could not read stdin: {e}"))?,
        ),
        Some(file) => Some(
            std::fs::read_to_string(file)
                .map_err(|e| anyhow::anyhow!("--from-json: could not read {file}: {e}"))?,
        ),
    };
    Ok(json!({
        "name": name, "value": value, "domain": domain, "path": path,
        "expires": expires, "http_only": http_only, "secure": secure,
        "same_site": same_site, "from_json": text,
    }))
}

/// Name the button only when it isn't the default: a daemon older than
/// `--button` rejects arguments it doesn't know, and would refuse every click.
fn with_button(mut args: serde_json::Value, button: MouseButton) -> serde_json::Value {
    if button != MouseButton::Left {
        args["button"] = json!(button.name());
    }
    args
}

fn build_request(cli: &Cli) -> Result<DaemonRequest> {
    // Resolve relative file paths to absolute so the daemon (which retains its
    // own startup CWD) resolves them correctly.
    let absolutize = |p: &Option<String>| -> Result<Option<String>> {
        match p {
            None => Ok(None),
            Some(s) => Ok(Some(absolutize_path(s)?)),
        }
    };

    let (command, args) = match &cli.command {
        Commands::ListPages => ("list-pages", json!({})),
        Commands::Navigate {
            url,
            back,
            forward,
            reload,
            extra_headers,
            viewport,
            device_scale_factor,
            mobile,
            geolocation,
            accuracy,
            clear_all,
            output,
        } => (
            "navigate",
            json!({
                "url": url,
                "back": back,
                "forward": forward,
                "reload": reload,
                "extra_headers": extra_headers,
                "viewport": viewport,
                "device_scale_factor": device_scale_factor,
                "mobile": mobile,
                "geolocation": geolocation,
                "accuracy": accuracy,
                "clear_all": clear_all,
                "output": absolutize(output)?
            }),
        ),
        Commands::NewPage {
            url,
            viewport,
            device_scale_factor,
            mobile,
            geolocation,
            accuracy,
            extra_headers,
            background,
        } => {
            let mut args = json!({
                "url": url,
                "viewport": viewport,
                "device_scale_factor": device_scale_factor,
                "mobile": mobile,
                "geolocation": geolocation,
                "accuracy": accuracy,
                "extra_headers": extra_headers,
            });
            // Sent only when used: a daemon from before the option rejects
            // keys it doesn't know, which would break every new-page.
            if *background {
                args["background"] = json!(true);
            }
            ("new-page", args)
        }
        Commands::ClosePage { id_or_index } => {
            ("close-page", json!({ "id_or_index": id_or_index }))
        }
        Commands::SelectPage { id_or_index } => {
            ("select-page", json!({ "id_or_index": id_or_index }))
        }
        Commands::TakeHeapSnapshot { output } => (
            "take-heapsnapshot",
            json!({ "output": absolutize_path(output)? }),
        ),
        Commands::Screenshot {
            output,
            format,
            full_page,
            quality,
            max_width,
            max_height,
        } => (
            "screenshot",
            json!({
                "output": absolutize(output)?,
                "format": format,
                "full_page": full_page,
                "quality": quality,
                "max_width": max_width,
                "max_height": max_height
            }),
        ),
        Commands::Evaluate {
            expression,
            dialog_action,
            output,
            track_navigation,
        } => (
            "evaluate",
            json!({"expression": expression, "dialog_action": dialog_action, "output": absolutize(output)?, "track_navigation": track_navigation}),
        ),
        Commands::Click { selector, button } => {
            ("click", with_button(json!({"selector": selector}), *button))
        }
        Commands::ClickAt { x, y, button } => {
            ("click-at", with_button(json!({"x": x, "y": y}), *button))
        }
        Commands::Fill { selector, value } => {
            ("fill", json!({"selector": selector, "value": value}))
        }
        Commands::TypeText { text, submit_key } => {
            ("type-text", json!({"text": text, "submit_key": submit_key}))
        }
        Commands::PressKey { key } => ("press-key", json!({"key": key})),
        Commands::Hover { selector } => ("hover", json!({"selector": selector})),
        Commands::Snapshot { output } => ("snapshot", json!({"output": absolutize(output)?})),
        Commands::ReadPage { output } => ("read-page", json!({"output": absolutize(output)?})),
        Commands::Emulate {
            viewport,
            device_scale_factor,
            mobile,
            geolocation,
            accuracy,
            clear_viewport,
            clear_geolocation,
            clear_all,
            clear_blocks,
            media,
            media_feature,
            clear_media,
            show_clicks,
            hide_clicks,
        } => {
            let mut args = json!({"viewport": viewport, "device_scale_factor": device_scale_factor, "mobile": mobile, "geolocation": geolocation, "accuracy": accuracy, "clear_viewport": clear_viewport, "clear_geolocation": clear_geolocation, "clear_all": clear_all, "clear_blocks": clear_blocks});
            // Sent only when used: a daemon from before these options rejects
            // keys it doesn't know, which would break every emulate.
            if let Some(media) = media {
                args["media"] = json!(media);
            }
            if !media_feature.is_empty() {
                args["media_feature"] = json!(media_feature);
            }
            if *clear_media {
                args["clear_media"] = json!(true);
            }
            if *show_clicks {
                args["show_clicks"] = json!(true);
            }
            if *hide_clicks {
                args["hide_clicks"] = json!(true);
            }
            ("emulate", args)
        }
        Commands::MockNetwork {
            pattern,
            status,
            headers,
            body,
            body_file,
            abort,
            resource_type,
        } => (
            "mock-network",
            json!({
                "pattern": pattern,
                "status": status,
                "headers": headers,
                "body": body,
                "body_file": absolutize(body_file)?,
                "abort": abort,
                "resource_type": resource_type,
            }),
        ),
        Commands::RemoveNetworkMock { pattern } => {
            ("remove-network-mock", json!({"pattern": pattern}))
        }
        Commands::CssStyles {
            selector,
            computed,
            ua_rules,
        } => (
            "css-styles",
            json!({"selector": selector, "computed": computed, "ua_rules": ua_rules}),
        ),
        Commands::ConfigureWebauthn {
            protocol,
            transport,
            has_resident_key,
            has_user_verification,
            is_user_verified,
            remove,
        } => (
            "configure-webauthn",
            json!({
                "protocol": protocol,
                "transport": transport,
                "has_resident_key": has_resident_key,
                "has_user_verification": has_user_verification,
                "is_user_verified": is_user_verified,
                "remove": remove
            }),
        ),
        Commands::WaitFor { text, timeout } => {
            ("wait-for", json!({"text": text, "timeout": timeout}))
        }
        Commands::List3pTools => ("list-3p-tools", json!({})),
        Commands::Execute3pTool { name, params } => {
            ("execute-3p-tool", json!({"name": name, "params": params}))
        }
        Commands::Console { duration, r#type } => {
            ("console", json!({"duration": duration, "type": r#type}))
        }
        Commands::Network {
            duration,
            r#type,
            request_headers,
            response_headers,
        } => {
            let mut args = json!({"duration": duration, "type": r#type});
            // Sent only when used: a daemon from before these options rejects
            // keys it doesn't know, which would break every network call.
            if *request_headers {
                args["request_headers"] = json!(true);
            }
            if *response_headers {
                args["response_headers"] = json!(true);
            }
            ("network", args)
        }
        Commands::Cookies {
            urls,
            names,
            header,
        } => (
            "cookies",
            json!({"urls": urls, "names": names, "header": header}),
        ),
        Commands::SetCookie { .. } => ("set-cookie", set_cookie_args(&cli.command)?),
        Commands::DeleteCookie { name, domain, path } => (
            "delete-cookie",
            json!({"name": name, "domain": domain, "path": path}),
        ),
        Commands::SwLogs {
            duration,
            extension_id,
        } => (
            "sw-logs",
            json!({"duration": duration, "extension_id": extension_id}),
        ),
        Commands::SwNetwork {
            duration,
            extension_id,
            r#type,
            request_headers,
            response_headers,
        } => (
            "sw-network",
            json!({
                "duration": duration,
                "extension_id": extension_id,
                "type": r#type,
                "request_headers": request_headers,
                "response_headers": response_headers,
            }),
        ),
        Commands::RunScript {
            file_path,
            script_args,
            raw_args,
            output,
            track_navigation,
        } => (
            "run-script",
            json!({
                "file_path": absolutize_path(file_path)?,
                "script_args": parse_args(script_args, raw_args)?,
                "output": absolutize(output)?,
                "track_navigation": track_navigation
            }),
        ),
        Commands::Adapter {
            file_path,
            function_name,
            script_args,
            raw_args,
            output,
            track_navigation,
        } => (
            "adapter",
            json!({
                "file_path": absolutize_path(file_path)?,
                "function_name": function_name,
                "script_args": parse_args(script_args, raw_args)?,
                "output": absolutize(output)?,
                "track_navigation": track_navigation
            }),
        ),
        Commands::Caffeinate => ("caffeinate", json!({})),
        Commands::KillDaemon { .. } => unreachable!("KillDaemon is handled before build_request"),
        Commands::ListDaemons => {
            unreachable!("ListDaemons is handled before build_request")
        }
        Commands::InspectHeapSnapshotNode { .. } => {
            unreachable!("InspectHeapSnapshotNode is handled before build_request")
        }
        Commands::CompareHeapsnapshots { .. } => {
            unreachable!("CompareHeapsnapshots is handled before build_request")
        }
    };

    Ok(DaemonRequest {
        command: command.to_string(),
        args,
        page: cli.page,
        target: cli.target.clone(),
        json_output: cli.json,
        output_format: Some(cli.output_format()),
        block_url: cli.block_url.clone(),
        unblock_url: cli.unblock_url.clone(),
        cwd: cli_cwd(),
    })
}

/// The CLI's working directory, if it can be read, for the daemon to resolve
/// paths against (see `DaemonRequest::cwd`).
fn cli_cwd() -> Option<String> {
    std::env::current_dir()
        .ok()
        .map(|dir| dir.to_string_lossy().into_owned())
}

/// Everything printed here can carry page text (console messages, titles,
/// URLs), so control sequences never reach the terminal raw. Structured
/// output is data a program may parse, so it keeps every character: JSON says
/// them as escapes, and TOON, which has no escape for them, loses them only
/// when printed to a terminal. Plain text is cleaned even under `--json`
/// (see `format::for_stdout`).
fn print_output(
    output: &str,
    navigated_to: Option<&str>,
    same_document: bool,
    target_id: Option<&str>,
    notes: &[String],
    output_format: format::OutputFormat,
) {
    use std::io::IsTerminal;
    let output = format::for_stdout(output, output_format, std::io::stdout().is_terminal());
    let navigated_to = navigated_to.map(format::strip_terminal_escapes);
    if !output.is_empty() {
        print!("{output}");
        if !output.ends_with('\n') {
            println!();
        }
    }
    if let Some(navigated_to) = navigated_to {
        // After the bracket, so whatever reads the URL out of it still can.
        let kept = if same_document {
            " (same document)"
        } else {
            ""
        };
        eprintln!("[navigated to: {navigated_to}]{kept}");
    }
    if let Some(target_id) = target_id {
        // No space after the colon: README and SKILL.md document `[target:name]`.
        eprintln!("[target:{target_id}]");
    }
    for note in notes {
        eprintln!("{}", format::strip_terminal_escapes(note));
    }
}

/// A daemon outlives the binary that started it: after an upgrade the old one
/// keeps serving until it has been idle for 5 minutes by default
/// (`DAEMON_IDLE_TIMEOUT_SECS` changes it; `caffeinate` keeps it up), and a fix
/// or command the new CLI expects is silently missing until then. Says so, and
/// leaves restarting to a person, since that drops the approved connection.
fn daemon_version_warning(daemon_version: Option<&str>) -> Option<String> {
    let ours = env!("CARGO_PKG_VERSION");
    if daemon_version == Some(ours) {
        return None;
    }
    let theirs = daemon_version.map_or("an older version".to_string(), |v| format!("version {v}"));
    Some(format!(
        "[warning] The daemon serving this browser runs {theirs}, but this CLI is version {ours}, \
         so behaviour of the newer version may be missing. The daemon exits after 5 idle minutes \
         by default (`DAEMON_IDLE_TIMEOUT_SECS` can change that). Restarting it sooner \
         (`kill-daemon`) drops the approved connection and the browser may \
         ask for approval again, so leave that decision to a person."
    ))
}

fn print_response(resp: &protocol::DaemonResponse, output_format: format::OutputFormat) {
    if let Some(warning) = daemon_version_warning(resp.version.as_deref()) {
        eprintln!("{warning}");
    }
    if resp.success {
        print_output(
            &resp.output,
            resp.navigated_to.as_deref(),
            resp.same_document,
            resp.target_id.as_deref(),
            &resp.notes,
            output_format,
        );
    } else {
        eprintln!("error: {}", format::strip_terminal_escapes(&resp.error));
        telemetry::shutdown_logger();
        std::process::exit(resp.error_code.unwrap_or(1) as i32);
    }
}

fn print_result(result: &result::CommandResult, output_format: format::OutputFormat) {
    print_output(
        &result.output,
        result.navigated_to.as_deref(),
        result.same_document,
        result.target_id.as_deref(),
        &result.notes,
        output_format,
    );
}

/// Flags `evaluate` accepts: its own plus the global ones and clap's
/// built-ins. A leading-dash token that is one of these remains a flag; after
/// an attached `-o`, anything else is the JavaScript expression.
fn is_evaluate_flag(token: &str) -> bool {
    let name = token.split_once('=').map_or(token, |(n, _)| n);
    matches!(
        name,
        "--dialog-action"
            | "--output"
            | "-o"
            | "--track-navigation"
            | "--ws-endpoint"
            | "--port"
            | "--user-data-dir"
            | "--browser"
            | "--channel"
            | "--page"
            | "-p"
            | "--target"
            | "-t"
            | "--json"
            | "--toon"
            | "--block-url"
            | "--unblock-url"
            | "--help"
            | "-h"
            | "--version"
            | "-V"
    )
}

/// A token after an attached global value option supplies the expression only
/// when it is not another `evaluate` flag. A leading-dash number is always an
/// expression (`evaluate -oout.json -1`), and so is JavaScript like
/// `-Math.abs(2)` once an attached option has been seen.
fn token_supplies_expression(token: &str, after_option: bool) -> bool {
    if !token.starts_with('-') {
        return true;
    }
    if token[1..].parse::<f64>().is_ok() {
        return true;
    }
    after_option && !is_evaluate_flag(token)
}

/// An attached short global value option before the expression: `-oout.json`,
/// `-p0`, `-tname`. Clap 4.6 takes a leading-dash positional as the expression,
/// so leaving `-p0` attached would make it the script and reject the real
/// expression as an extra argument. The split is deferred until an expression
/// is found, so a lone attached token stays JavaScript.
struct AttachedOption {
    idx: usize,
    short: &'static str,
    long: &'static str,
    value: String,
    /// True for `-o=…`/`-p=…`/`-t=…`: explicit option syntax that must not be
    /// reinterpreted as a trailing JavaScript expression.
    explicit: bool,
}

impl AttachedOption {
    /// Replace the token with the option and its value as clap accepts them.
    /// A dash-prefixed value needs the explicit `=` form: after a bare short
    /// option a leading dash would be read as the expression instead.
    fn apply(self, args: &mut Vec<OsString>) {
        if self.value.starts_with('-') {
            args[self.idx] = OsString::from(format!("{}={}", self.long, self.value));
        } else {
            args[self.idx] = OsString::from(self.short);
            args.insert(self.idx + 1, OsString::from(self.value));
        }
    }
}

/// The short flag, long flag and value of an attached global option, if
/// `token` is one. A lone `-offset` is JavaScript, and `-o`/`-p`/`-t` with no
/// value take a separate token. The explicit `-o=` form may carry a
/// dash-prefixed value; without `=` a leading dash means script data.
fn attached_option_value(token: &str) -> Option<(&'static str, &'static str, String, bool)> {
    for (short, long) in [("-o", "--output"), ("-p", "--page"), ("-t", "--target")] {
        let Some(rest) = token.strip_prefix(short) else {
            continue;
        };
        let explicit = rest.starts_with('=');
        let value = rest.strip_prefix('=').unwrap_or(rest);
        if !value.is_empty() && (explicit || !value.starts_with('-')) {
            return Some((short, long, value.to_string(), explicit));
        }
    }
    None
}

/// Flags whose value is a separate token, so a scan for the expression must
/// step over both. The other flags after `evaluate` (`--track-navigation`,
/// `--json`, `--toon`) are booleans.
fn takes_value_token(flag: &str) -> bool {
    matches!(
        flag,
        "--ws-endpoint"
            | "--port"
            | "--user-data-dir"
            | "--browser"
            | "--channel"
            | "--page"
            | "-p"
            | "--target"
            | "-t"
            | "--block-url"
            | "--unblock-url"
            | "--dialog-action"
            | "--output"
            | "-o"
    )
}

/// `-oout.json` is clap's attached short-option form, but the expression's
/// `allow_hyphen_values` makes clap take that token as the expression and the
/// real expression as an extra argument. Split it before parsing, but only for
/// the `evaluate` subcommand: after `--`, an `evaluate` token is raw script
/// data, and `evaluate -- -1` must pass a literal leading dash through.
fn normalize_cli_args(args: &mut Vec<OsString>) {
    let mut i = 1; // args[0] is the program name
    while i < args.len() {
        // A non-text token (a path or value) cannot be an option or the
        // subcommand; pass it to Clap unchanged instead of panicking on UTF-8.
        let Some(arg) = args[i].to_str() else {
            return;
        };
        if arg == "--" {
            return;
        }
        // Global options can precede the subcommand. Skip the ones whose
        // value is a separate token so it isn't taken for the subcommand.
        if takes_value_token(arg) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        if arg == "evaluate" {
            // Attached options need not be the tokens right after `evaluate`:
            // a flag such as `--track-navigation` can come first, and several
            // attached options can precede the expression (`-oout.json -p0`).
            // Defer their splits until the expression is found, then apply
            // them in reverse so inserted values don't shift later indices.
            // A lone `-offset` with no expression after it stays JavaScript.
            let mut pending: Vec<AttachedOption> = Vec::new();
            let mut found_expression = false;
            let mut j = i + 1;
            while j < args.len() {
                let Some(token) = args[j].to_str() else {
                    break;
                };
                if token == "--" {
                    // The expression after the separator is passed through
                    // verbatim (`evaluate -oout.json -- -offset`), but an
                    // attached option before it still has to be split.
                    if j + 1 < args.len() {
                        for option in pending.drain(..).rev() {
                            option.apply(args);
                        }
                    }
                    found_expression = true;
                    break;
                }
                if takes_value_token(token) && j + 1 < args.len() {
                    j += 2;
                    continue;
                }
                if let Some((short, long, value, explicit)) = attached_option_value(token) {
                    pending.push(AttachedOption {
                        idx: j,
                        short,
                        long,
                        value,
                        explicit,
                    });
                    j += 1;
                    continue;
                }
                if token_supplies_expression(token, !pending.is_empty()) {
                    for option in pending.drain(..).rev() {
                        option.apply(args);
                    }
                    found_expression = true;
                    break;
                }
                j += 1;
            }
            // If no separate expression followed: explicit `-o=`/`-p=`/`-t=`
            // tokens are unambiguous option syntax (never script data), so
            // apply them; among non-explicit attached tokens (e.g.
            // `evaluate -oout.json -price`), reserve the last one as the
            // expression and split every earlier option. A lone `-offset`
            // stays untouched.
            if !found_expression {
                let last_implicit = pending.iter().rposition(|o| !o.explicit);
                for (k, option) in pending.into_iter().enumerate().rev() {
                    if Some(k) != last_implicit {
                        option.apply(args);
                    }
                }
            }
        }
        return; // the first positional is the subcommand, whatever it is
    }
}

pub async fn run() -> Result<()> {
    let mut raw_args: Vec<OsString> = std::env::args_os().collect();
    normalize_cli_args(&mut raw_args);
    // Parsed through `ArgMatches` rather than `Cli::try_parse_from`, so a failed
    // new connection can say whether its endpoint came from a flag or from an
    // exported `CHROME_*` variable (`endpoint_source`).
    let parsed = Cli::command()
        .try_get_matches_from(raw_args)
        .and_then(|matches| {
            Cli::from_arg_matches(&matches)
                .map(|cli| (cli, matches))
                .map_err(|e| e.format(&mut Cli::command()))
        });
    let (cli, matches) = match parsed {
        Ok(p) => p,
        Err(e) => {
            if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                e.exit();
            }

            let err_str = e.render().to_string();
            let clean_err = err_str.replace("For more information, try '--help'.", "");
            eprintln!("{}", clean_err.trim_end());
            println!();

            // Show subcommand-specific help when the error is about a subcommand's args
            let mut cmd = Cli::command();
            let sub_name = std::env::args_os().skip(1).find_map(|arg| {
                let s = arg.to_string_lossy();
                if !s.starts_with('-') && cmd.get_subcommands().any(|c| c.get_name() == s) {
                    Some(s.into_owned())
                } else {
                    None
                }
            });
            match sub_name {
                Some(name) => {
                    if let Some(sub_cmd) = cmd.find_subcommand_mut(&name) {
                        let _ = sub_cmd.print_help();
                    } else {
                        let _ = cmd.print_help();
                    }
                }
                None => {
                    let _ = cmd.print_help();
                }
            }
            std::process::exit(1);
        }
    };

    // Pure local state: reads daemon files and never connects to a browser, so
    // it must run before endpoint resolution — which would fail in exactly the
    // situation where you most want the list (a browser that has exited,
    // leaving a daemon behind).
    if matches!(cli.command, Commands::ListDaemons) {
        print_daemon_list(cli.output_format())?;
        return Ok(());
    }

    // Handle kill-daemon without connecting to Chrome. Match by reference
    // like the other `cli.command` intercepts below: binding only the Copy
    // `force` field happens to avoid a partial move today, but a by-ref match
    // keeps that from silently breaking if the variant ever gains a non-Copy
    // field.
    if let Commands::KillDaemon { force, all } = &cli.command {
        use std::io::IsTerminal;
        // A prompt is only useful if the user can both type (stdin) and see it
        // (stderr). If stderr is not a TTY (e.g. `2>file`) while stdin still is,
        // prompting would block silently — treat that as non-interactive.
        let can_prompt = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        match kill_daemon_decision(*force, can_prompt) {
            KillDaemonDecision::RefuseNonInteractive => {
                return Err(error::CliError::new(
                    error::ErrorCode::InvalidInput,
                    "Refusing to kill the daemon: this will NOT fix \"Failed to connect to \
                     Chrome\" errors, and the human may have to approve the next remote-debugging \
                     connection. If you are certain this is what you want, re-run with \
                     --force.",
                )
                .into());
            }
            KillDaemonDecision::PromptUser => {
                use std::io::Write;
                eprint!(
                    "Kill the daemon? This drops the approved Chrome connection, and Chrome \
                     may ask you to approve the next one. [y/N] "
                );
                std::io::stderr().flush().ok();
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer).ok();
                if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                    println!("Aborted.");
                    return Ok(());
                }
            }
            KillDaemonDecision::Proceed => {}
        }

        if *all {
            // Clean slate: every daemon this user owns, whatever browser it is
            // attached to. Keep going after a failure so one unkillable daemon
            // cannot strand the rest.
            let keys = protocol::enumerate_instance_keys();
            let mut failures = 0usize;
            let mut attempted = keys.len();
            for key in &keys {
                if let Err(e) = stop_daemon_instance(key).await {
                    failures += 1;
                    eprintln!("{e:#}");
                }
            }
            // The legacy daemon is another stop attempt, so it counts toward
            // the total — otherwise a legacy-only failure reports "1 of 0".
            // It counts only when one was actually there, so the total does
            // not inflate on the common no-legacy-files path.
            match stop_legacy_unkeyed_daemon().await {
                Ok(found) => attempted += usize::from(found),
                Err(e) => {
                    attempted += 1;
                    failures += 1;
                    eprintln!("{e:#}");
                }
            }
            // Reported only once the legacy sweep has run: announcing it on an
            // empty key list alone would print "No daemons running." and then
            // stop a legacy daemon in the next breath.
            if attempted == 0 {
                println!("No daemons running.");
            }
            if failures > 0 {
                return Err(anyhow::anyhow!(
                    "{failures} of {attempted} daemon(s) could not be stopped"
                ));
            }
        } else {
            // Target-scoped: resolve the same endpoint a real command would,
            // so `--browser edge kill-daemon` can only ever stop the Edge
            // daemon. Resolution needs the browser to be reachable, which a
            // dead browser with an orphaned daemon is not — hence the pointer
            // to --all, which needs no endpoint. It stops the daemon these
            // flags would send a command to, which may be an alias's.
            let resolved = browser::resolve_ws_url(
                cli.ws_endpoint.as_deref(),
                cli.port,
                cli.user_data_dir.as_deref(),
                &cli.browser,
                &cli.channel,
            )
            .map_err(|e| {
                anyhow::anyhow!(
                    "{e:#}\n\nkill-daemon targets the daemon for a specific browser, so it \
                     needs to resolve that browser's endpoint. If the browser is already gone \
                     and you just want to stop leftover daemons, use --all."
                )
            })?;
            let ws_url = running_daemon_endpoint(&resolved).unwrap_or(resolved);
            stop_daemon_instance(&protocol::instance_key(&ws_url)).await?;
        }

        // Best-effort sweep of the pre-uid-suffix file names: a daemon
        // started by an older binary is invisible to the paths above, so
        // without this it could only be stopped by waiting out its idle
        // timeout. Silent when no legacy files exist (the common case).
        #[cfg(unix)]
        {
            let legacy_pid_path = protocol::legacy_pid_path();
            // Ownership-checked read (same threat model as the current pid
            // path above, but worse: the legacy name has no uid suffix, so on
            // shared /tmp any user could have planted it).
            let pid_str = match read_pid_file_checked(&legacy_pid_path) {
                Ok(s) => Some(s),
                // No legacy files — the common case; stay silent.
                Err(e) if pid_file_missing(&e) => None,
                Err(e) => {
                    // The error chain already names the operation and the path.
                    println!("Note: skipping legacy daemon sweep: {e:#}");
                    None
                }
            };
            if let Some(pid_str) = pid_str {
                match (
                    parse_pid_file_contents(&pid_str),
                    probe_legacy_daemon().await,
                ) {
                    (Some(pid), Ok(true)) => {
                        // A daemon answered on the legacy socket, so the PID
                        // file is live — not a recycled PID from a dead run.
                        // SAFETY: kill() has no memory-safety preconditions;
                        // parse_pid_file_contents guarantees a positive,
                        // pid_t-range pid (no process-group aliasing).
                        let ret = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
                        let err = std::io::Error::last_os_error();
                        if ret == 0 || err.raw_os_error() == Some(libc::ESRCH) {
                            // Old binaries have no SIGTERM handler and exit
                            // without cleanup, so remove their files here.
                            let _ = std::fs::remove_file(protocol::legacy_socket_path());
                            let _ = std::fs::remove_file(&legacy_pid_path);
                            if ret == 0 {
                                println!("Also stopped legacy daemon (PID {pid}).");
                            }
                        } else {
                            // e.g. EPERM: it answered the probe, so it's
                            // alive — say so instead of silently leaving it.
                            println!(
                                "Warning: could not signal legacy daemon (PID {pid}): {err}. It may still be running; its files were left in place."
                            );
                        }
                    }
                    (pid, Ok(false)) => {
                        // Nothing answering on the legacy socket. That alone
                        // doesn't prove staleness: old binaries write their
                        // PID before binding, and they don't take the new
                        // startup lock, so this may be a daemon mid-startup.
                        // Only remove when the named process is verifiably
                        // gone (or the PID is junk). Never signal here — the
                        // OS may have recycled the PID.
                        let alive = pid.is_some_and(|p| {
                            // SAFETY: signal 0 performs only an existence
                            // check — no signal is sent; the pid was
                            // validated by parse_pid_file_contents.
                            (unsafe { libc::kill(p as libc::pid_t, 0) }) == 0
                                || std::io::Error::last_os_error().raw_os_error()
                                    == Some(libc::EPERM)
                        });
                        if alive {
                            println!(
                                "Note: legacy PID file {} names a live process but nothing answered on the legacy socket; leaving its files in place (it may be mid-startup, and it exits after its idle timeout anyway).",
                                legacy_pid_path.display()
                            );
                        } else {
                            let _ = std::fs::remove_file(protocol::legacy_socket_path());
                            let _ = std::fs::remove_file(&legacy_pid_path);
                        }
                    }
                    (None, Ok(true)) => {
                        // Live daemon but unusable PID contents: can't signal
                        // it safely. Leave its files; it idles out on its own.
                        println!(
                            "Note: a legacy daemon is listening on {} but its PID file is unreadable; it will exit after its idle timeout.",
                            protocol::legacy_socket_path().display()
                        );
                    }
                    (_, Err(e)) => {
                        // Something accepted the connection but the probe
                        // couldn't confirm it's our daemon — signaling or
                        // deleting on a guess is worse than leaving the files
                        // for manual inspection.
                        println!(
                            "Warning: could not verify the legacy daemon on {}: {e:#}. Leaving its files in place.",
                            protocol::legacy_socket_path().display()
                        );
                    }
                }
            }
        }
        return Ok(());
    }

    // Handle inspect-heapsnapshot-node without connecting to Chrome — it's a
    // purely offline operation that parses a local .heapsnapshot file.
    if let Commands::InspectHeapSnapshotNode {
        file_path,
        node_id,
        list,
    } = &cli.command
    {
        let result = commands::memory::inspect_heapsnapshot_node_offline(
            file_path,
            *node_id,
            *list,
            cli.output_format(),
        )
        .await?;
        print_result(&result, cli.output_format());
        return Ok(());
    }

    // Handle compare-heapsnapshots offline — parses two local .heapsnapshot
    // files and diffs them. No Chrome connection or daemon required.
    if let Commands::CompareHeapsnapshots {
        base,
        current,
        class_index,
        list,
    } = &cli.command
    {
        let result = commands::memory::compare_heapsnapshots_offline(
            base,
            current,
            *class_index,
            *list,
            cli.output_format(),
        )
        .await?;
        print_result(&result, cli.output_format());
        return Ok(());
    }

    let resolved = browser::resolve_ws_url(
        cli.ws_endpoint.as_deref(),
        cli.port,
        cli.user_data_dir.as_deref(),
        &cli.browser,
        &cli.channel,
    )?;
    // A running daemon for the same browser under another spelling of its
    // endpoint (`--port` against auto-connect, say) serves this command, so
    // it does not open a second connection for the browser to ask about.
    let ws_url = running_daemon_endpoint(&resolved).unwrap_or(resolved);

    let request = build_request(&cli)?;

    // One daemon per endpoint: a daemon serves only the browser session it was
    // spawned for, so this command can never be answered by a daemon attached
    // to a different browser.
    let key = protocol::instance_key(&ws_url);

    if matches!(cli.command, Commands::Caffeinate) {
        return caffeinate(&cli, &matches, &ws_url, &key, &request).await;
    }

    // Try daemon first
    if let Ok(resp) = client::send_to_daemon(&key, &request).await {
        print_response(&resp, cli.output_format());
        return Ok(());
    }

    // Daemon not running — spawn it
    // Canonical spelling, so `--browser EDGE` and `--browser msedge` both label
    // the daemon `edge` in list-daemons.
    let mut daemon = client::spawn_daemon(&ws_url, &browser::canonical_name(&cli.browser))?;
    if let Err(e) = client::wait_for_daemon(&key, &mut daemon).await {
        return run_direct_fallback(&cli, &ws_url, &e).await;
    }

    // Retry via daemon
    match client::send_to_daemon(&key, &request).await {
        Ok(mut resp) => {
            add_new_connection_hint(&mut resp, &cli, &matches, &key, &ws_url);
            print_response(&resp, cli.output_format());
            Ok(())
        }
        Err(e) => {
            // Daemon failed — fall back to direct execution
            run_direct_fallback(&cli, &ws_url, &e).await
        }
    }
}

/// How often `caffeinate` checks the connection: well inside the daemon's
/// default 5-minute idle timeout, which every check restarts.
const CAFFEINATE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(10);

/// Keep the daemon for `key`, and the browser connection it holds, alive until
/// that connection is lost.
///
/// Only the first check may spawn a daemon, so an approval prompt only ever
/// follows a command someone ran. Respawning once the connection has died
/// would put up a prompt nobody asked for, and another after every check that
/// timed out waiting on it.
async fn caffeinate(
    cli: &Cli,
    matches: &clap::ArgMatches,
    ws_url: &str,
    key: &str,
    request: &DaemonRequest,
) -> Result<()> {
    let name = browser::display_name(&cli.browser);
    let started = std::time::Instant::now();
    let first = match client::send_to_daemon(key, request).await {
        Ok(resp) => resp,
        Err(_) => {
            let mut daemon = client::spawn_daemon(ws_url, &browser::canonical_name(&cli.browser))?;
            client::wait_for_daemon(key, &mut daemon).await?;
            let mut resp = client::send_to_daemon(key, request).await?;
            add_new_connection_hint(&mut resp, cli, matches, key, ws_url);
            resp
        }
    };
    // A typed lost connection ends caffeinate with the same stop guidance as a
    // later check: the daemon's advice to re-check an action belongs to
    // ordinary commands, not to a check that only pings the browser.
    if lost_connection(&first) {
        if let Some(reason) = caffeinate_stop_reason(Ok(&first), &name, started.elapsed()) {
            return Err(reason);
        }
    }
    // Other failures keep the daemon's error and code. A success prints
    // nothing but the warning for a daemon of another version, once:
    // caffeinate is what keeps such a daemon from exiting.
    print_response(&first, cli.output_format());

    eprintln!(
        "Keeping the connection to {name} alive, checking it every {}s. Stop with Ctrl-C.",
        CAFFEINATE_INTERVAL.as_secs()
    );
    loop {
        tokio::time::sleep(CAFFEINATE_INTERVAL).await;
        let outcome = client::send_to_daemon(key, request).await;
        if let Some(reason) = caffeinate_stop_reason(outcome.as_ref(), &name, started.elapsed()) {
            return Err(reason);
        }
    }
}

/// Whether the daemon reported that the connection caffeinate was keeping has
/// gone. Match the code, not the error text, which pages can imitate.
fn lost_connection(resp: &protocol::DaemonResponse) -> bool {
    !resp.success && resp.error_code == Some(error::ErrorCode::WebSocketDisconnected.code())
}

/// Why `caffeinate` must stop after a check, or `None` while the connection is
/// fine. A lost connection always reads "Lost the connection to <browser>": an
/// agent running caffeinate in the background learns of it from this alone.
fn caffeinate_stop_reason(
    outcome: Result<&protocol::DaemonResponse, &anyhow::Error>,
    browser: &str,
    alive_for: std::time::Duration,
) -> Option<anyhow::Error> {
    let after = format_uptime(alive_for.as_secs());
    let next = format!(
        "The next chrome-devtools command opens a new connection, which {browser} may ask the \
         human to approve. If you are an automated agent, tell the human, and do not restart \
         caffeinate in a loop."
    );
    match outcome {
        Ok(resp) if resp.success => None,
        Ok(resp) if lost_connection(resp) => {
            // The first line is the cause. The rest is the daemon's advice for
            // ordinary commands, which `next` replaces.
            let cause = resp.error.lines().next().unwrap_or_default();
            Some(
                error::CliError::new(
                    error::ErrorCode::WebSocketDisconnected,
                    format!(
                        "Lost the connection to {browser} after {after} ({cause}). Its daemon \
                         has exited and caffeinate has stopped. {next}"
                    ),
                )
                .into(),
            )
        }
        Ok(resp) => Some(anyhow::anyhow!(
            "caffeinate stopped after {after}: {}",
            resp.error
        )),
        Err(e) => Some(
            error::CliError::new(
                error::ErrorCode::Daemon,
                format!(
                    "Lost the connection to {browser} after {after}: its daemon is no longer \
                     running ({e:#}). caffeinate has stopped. {next}"
                ),
            )
            .into(),
        ),
    }
}

/// Fall back to direct execution when the daemon is unavailable.
async fn run_direct_fallback(cli: &Cli, ws_url: &str, error: &anyhow::Error) -> Result<()> {
    eprintln!("Warning: daemon unavailable ({error}), running directly");
    let cmd_name = cli.command_name();
    let start = std::time::Instant::now();
    let result = run_direct(cli, ws_url).await;
    let duration = start.elapsed();
    match &result {
        Ok(r) => {
            telemetry::log_command(cmd_name, duration, true, r.error_code);
            print_result(r, cli.output_format());
        }
        Err(e) => {
            let code = e
                .downcast_ref::<error::CliError>()
                .map(|ce| ce.code().code());
            telemetry::log_command(cmd_name, duration, false, code);
        }
    }
    result.map(|_| ())
}

/// V8 forgets heap object IDs when the profiler's session detaches, and a
/// direct capture always tears its session down. Mirror the daemon's one-off
/// warning so a later diff can't silently pair unrelated objects by ID.
fn direct_heap_ids_note(command: &Commands) -> Option<String> {
    matches!(command, Commands::TakeHeapSnapshot { .. }).then(|| {
        "Heap object IDs are scoped to the daemon's persistent session. This snapshot used a \
         one-off session, so its IDs may not match earlier snapshots."
            .to_string()
    })
}

/// Direct execution without daemon (fallback).
async fn run_direct(cli: &Cli, ws_url: &str) -> Result<result::CommandResult> {
    let mut client = cdp::CdpClient::connect(ws_url, &browser::display_name(&cli.browser)).await?;

    let is_browser = cli.is_browser_level();

    if is_browser {
        return match &cli.command {
            Commands::ListPages => {
                commands::pages::list_pages(&mut client, cli.output_format()).await
            }
            Commands::NewPage {
                url,
                viewport,
                device_scale_factor,
                mobile,
                geolocation,
                accuracy,
                extra_headers,
                background,
            } => {
                let params = commands::emulation::EmulateParams {
                    viewport: viewport.clone(),
                    device_scale_factor: *device_scale_factor,
                    mobile: *mobile,
                    geolocation: geolocation.clone(),
                    accuracy: *accuracy,
                    clear_viewport: false,
                    clear_geolocation: false,
                    clear_all: false,
                    block_url: cli.block_url.clone(),
                    unblock_url: cli.unblock_url.clone(),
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
                    &mut client,
                    url,
                    params,
                    extra_headers.as_deref(),
                    *background,
                )
                .await
            }
            Commands::SwLogs {
                duration,
                extension_id,
            } => {
                commands::sw_logs::collect_sw_logs(
                    &mut client,
                    *duration,
                    extension_id.as_deref(),
                    cli.output_format(),
                )
                .await
            }
            Commands::SwNetwork {
                duration,
                extension_id,
                r#type,
                request_headers,
                response_headers,
            } => {
                commands::sw_logs::collect_sw_network(
                    &mut client,
                    *duration,
                    extension_id.as_deref(),
                    r#type,
                    commands::network::Headers {
                        request: *request_headers,
                        response: *response_headers,
                    },
                    cli.output_format(),
                )
                .await
            }
            _ => unreachable!(),
        };
    }

    let (target_id_arg, page_idx_arg) = match &cli.command {
        Commands::ClosePage { id_or_index } | Commands::SelectPage { id_or_index } => {
            if let Some(s) = id_or_index {
                if let Ok(idx) = s.parse::<usize>() {
                    (None, Some(idx))
                } else {
                    (Some(s.as_str()), None)
                }
            } else {
                (cli.target.as_deref(), cli.page)
            }
        }
        _ => (cli.target.as_deref(), cli.page),
    };

    let target = client.resolve_page(target_id_arg, page_idx_arg).await?;
    let target_id = target.target_id.clone();

    // Special case for browser-level commands that target a specific page but don't need a session
    if matches!(
        cli.command,
        Commands::ClosePage { .. } | Commands::SelectPage { .. }
    ) {
        return match &cli.command {
            Commands::ClosePage { .. } => {
                commands::pages::close_page(&mut client, &target_id).await
            }
            Commands::SelectPage { .. } => {
                commands::pages::select_page(&mut client, &target_id).await
            }
            _ => unreachable!(),
        };
    }

    if target.unloaded {
        let leaving = matches!(&cli.command, Commands::Navigate { url: Some(_), .. });
        commands::pages::load_unloaded(&mut client, &target_id, leaving).await?;
    }
    let session_id = client.attach_to_target(&target_id).await?;

    // Extract dialog_action if set (only available on Evaluate command, but
    // apply it for all commands in direct mode to match daemon behavior)
    client.dialog_action = match &cli.command {
        Commands::Evaluate { dialog_action, .. } => dialog_action.clone(),
        _ => None,
    };

    // Enable Page domain to receive dialog events for proactive rejection.
    // Must run before any navigation or interaction triggers a dialog.
    client
        .send_to_target(&session_id, "Page.enable", json!({}))
        .await?;

    // Apply the global --block-url/--unblock-url flags in direct mode.
    // Order: skip for emulate (it handles blocks itself), close/select (no session).
    if !matches!(
        cli.command,
        Commands::Emulate { .. } | Commands::ClosePage { .. } | Commands::SelectPage { .. }
    ) && (!cli.block_url.is_empty() || !cli.unblock_url.is_empty())
    {
        for p in &cli.block_url {
            if !client.blocklist.contains(p) {
                client.blocklist.push(p.clone());
            }
        }
        client.blocklist.retain(|b| !cli.unblock_url.contains(b));
        client.apply_network_rules_internal(&session_id).await?;
    }

    let result = match &cli.command {
        Commands::Navigate {
            url,
            back,
            forward,
            reload,
            extra_headers,
            viewport,
            device_scale_factor,
            mobile,
            geolocation,
            accuracy,
            clear_all,
            output,
        } => {
            let params = commands::emulation::EmulateParams {
                viewport: viewport.clone(),
                device_scale_factor: *device_scale_factor,
                mobile: *mobile,
                geolocation: geolocation.clone(),
                accuracy: *accuracy,
                clear_viewport: false,
                clear_geolocation: false,
                clear_all: *clear_all,
                block_url: cli.block_url.clone(),
                unblock_url: cli.unblock_url.clone(),
                clear_blocks: false,
                ..Default::default()
            };
            params.validate()?;

            // Apply emulation before navigation if requested
            if params.has_emulation() {
                commands::emulation::emulate(&mut client, &session_id, cli.output_format(), params)
                    .await?;
            }

            commands::navigate::navigate(
                &mut client,
                &session_id,
                url.as_deref(),
                *back,
                *forward,
                *reload,
                extra_headers.as_deref(),
                output.as_deref(),
            )
            .await
        }
        Commands::Screenshot {
            output,
            format,
            full_page,
            quality,
            max_width,
            max_height,
        } => {
            commands::screenshot::take_screenshot(
                &mut client,
                &session_id,
                commands::screenshot::ScreenshotOptions {
                    output: output.clone(),
                    format: format.clone(),
                    full_page: *full_page,
                    quality: *quality,
                    max_width: *max_width,
                    max_height: *max_height,
                },
            )
            .await
        }
        Commands::TakeHeapSnapshot { output } => {
            commands::memory::take_heapsnapshot(
                &mut client,
                &session_id,
                output,
                cli.output_format(),
            )
            .await
        }
        Commands::Evaluate {
            expression,
            dialog_action: _,
            output,
            track_navigation,
        } => {
            commands::evaluate::evaluate(
                &mut client,
                &session_id,
                expression,
                cli.output_format(),
                output.as_deref(),
                *track_navigation,
            )
            .await
        }
        Commands::Click { selector, button } => {
            commands::input::click(&mut client, &session_id, selector, *button).await
        }
        Commands::ClickAt { x, y, button } => {
            commands::input::click_at(&mut client, &session_id, *x, *y, *button).await
        }
        Commands::Fill { selector, value } => {
            let cwd = cli_cwd();
            commands::input::fill(&mut client, &session_id, selector, value, cwd.as_deref()).await
        }
        Commands::TypeText { text, submit_key } => {
            commands::input::type_text_with_dialog_next(
                &mut client,
                &session_id,
                text,
                submit_key.as_deref(),
                commands::executor::DIRECT_DIALOG_NEXT,
            )
            .await
        }
        Commands::PressKey { key } => {
            commands::input::press_key(&mut client, &session_id, key).await
        }
        Commands::Hover { selector } => {
            commands::input::hover(&mut client, &session_id, selector).await
        }
        Commands::Snapshot { output } => {
            commands::snapshot::take_snapshot(
                &mut client,
                &session_id,
                cli.output_format(),
                output.as_deref(),
            )
            .await
        }
        Commands::ReadPage { output } => {
            commands::read_page::read_page(
                &mut client,
                &session_id,
                cli.output_format(),
                output.as_deref(),
            )
            .await
        }
        Commands::Emulate {
            viewport,
            device_scale_factor,
            mobile,
            geolocation,
            accuracy,
            clear_viewport,
            clear_geolocation,
            clear_all,
            clear_blocks,
            media,
            media_feature,
            clear_media,
            show_clicks,
            hide_clicks,
        } => {
            let params = commands::emulation::EmulateParams {
                viewport: viewport.clone(),
                device_scale_factor: *device_scale_factor,
                mobile: *mobile,
                geolocation: geolocation.clone(),
                accuracy: *accuracy,
                clear_viewport: *clear_viewport,
                clear_geolocation: *clear_geolocation,
                clear_all: *clear_all,
                // block/unblock come from the global flags, not the subcommand.
                block_url: cli.block_url.clone(),
                unblock_url: cli.unblock_url.clone(),
                clear_blocks: *clear_blocks,
                media: media.clone(),
                media_features: media_feature.clone(),
                clear_media: *clear_media,
                show_clicks: *show_clicks,
                hide_clicks: *hide_clicks,
            };
            params.validate()?;
            commands::emulation::emulate(&mut client, &session_id, cli.output_format(), params)
                .await
        }
        // Mocks need the daemon's long-lived session, so in direct mode these
        // explain why they can't apply (`require_persistent_session`).
        Commands::MockNetwork {
            pattern,
            status,
            headers,
            body,
            body_file,
            abort,
            resource_type,
        } => match pattern {
            None => {
                // A direct client's `network_mocks` is always empty; the
                // daemon may still hold and apply mocks for this tab. Listing
                // that emptiness would be a false "no mocks" answer.
                if client.persistent_session.as_deref() != Some(session_id.as_str()) {
                    anyhow::bail!(
                        "Listing network mocks needs the daemon's long-lived session for this \
                         tab, which this command is not running in (no daemon, or it could not \
                         attach). Run it again once the daemon is up."
                    );
                }
                commands::network_mock::list_network_mocks(&client, cli.output_format())
            }
            Some(pattern) => {
                let request = commands::network_mock::MockRequest {
                    pattern,
                    status: *status,
                    headers: headers.clone(),
                    body: body.as_deref(),
                    body_file: body_file.as_deref(),
                    abort: *abort,
                    resource_type: resource_type.as_deref(),
                };
                commands::network_mock::mock_network(&mut client, &session_id, request).await
            }
        },
        Commands::RemoveNetworkMock { pattern } => {
            commands::network_mock::remove_network_mock(
                &mut client,
                &session_id,
                pattern.as_deref(),
            )
            .await
        }
        Commands::CssStyles {
            selector,
            computed,
            ua_rules,
        } => {
            let opts = commands::css::CssOptions {
                computed: computed.clone(),
                ua_rules: *ua_rules,
            };
            commands::css::css_styles(
                &mut client,
                &session_id,
                selector,
                opts,
                cli.output_format(),
            )
            .await
        }
        Commands::ConfigureWebauthn {
            protocol,
            transport,
            has_resident_key,
            has_user_verification,
            is_user_verified,
            remove,
        } => {
            // This session detaches at exit and would take an authenticator
            // with it, so configure_webauthn refuses to add one here and says
            // why; --remove still works.
            let params = commands::webauthn::WebAuthnParams {
                protocol: protocol.clone(),
                transport: transport.clone(),
                has_resident_key: *has_resident_key,
                has_user_verification: *has_user_verification,
                is_user_verified: *is_user_verified,
                remove: *remove,
            };
            // Without the daemon there is no saved state to clear.
            commands::webauthn::configure_webauthn(
                &mut client,
                &session_id,
                None,
                params,
                cli.output_format(),
            )
            .await
        }
        Commands::WaitFor { text, timeout } => {
            commands::pages::wait_for(&mut client, &session_id, text, *timeout).await
        }
        Commands::List3pTools => {
            commands::third_party::list_3p_tools(&mut client, &session_id, cli.output_format())
                .await
        }
        Commands::Execute3pTool { name, params } => {
            commands::third_party::execute_3p_tool(
                &mut client,
                &session_id,
                name,
                params.as_deref(),
                cli.output_format(),
            )
            .await
        }
        Commands::Console { duration, r#type } => {
            commands::console::collect_console(
                &mut client,
                &session_id,
                *duration,
                r#type.clone(),
                cli.output_format(),
            )
            .await
        }
        Commands::Cookies {
            urls,
            names,
            header,
        } => {
            commands::cookies::cookies(
                &mut client,
                &session_id,
                urls,
                names,
                *header,
                cli.output_format(),
            )
            .await
        }
        Commands::SetCookie { .. } => {
            let cookies = commands::cookies::params_from_args(&set_cookie_args(&cli.command)?)?;
            commands::cookies::set_cookies(&mut client, &session_id, cookies, cli.output_format())
                .await
        }
        Commands::DeleteCookie { name, domain, path } => {
            commands::cookies::delete_cookies(
                &mut client,
                &session_id,
                name,
                domain.as_deref(),
                path.as_deref(),
                cli.output_format(),
            )
            .await
        }
        Commands::Network {
            duration,
            r#type,
            request_headers,
            response_headers,
        } => {
            commands::network::collect_network(
                &mut client,
                &session_id,
                *duration,
                r#type.clone(),
                commands::network::Headers {
                    request: *request_headers,
                    response: *response_headers,
                },
                cli.output_format(),
            )
            .await
        }
        Commands::RunScript {
            file_path,
            script_args,
            raw_args,
            output,
            track_navigation,
        } => {
            commands::evaluate::run_script(
                &mut client,
                &session_id,
                file_path,
                &parse_args(script_args, raw_args)?,
                cli.output_format(),
                output.as_deref(),
                *track_navigation,
            )
            .await
        }
        Commands::Adapter {
            file_path,
            function_name,
            script_args,
            raw_args,
            output,
            track_navigation,
        } => {
            commands::evaluate::run_adapter(
                &mut client,
                &session_id,
                file_path,
                function_name,
                &parse_args(script_args, raw_args)?,
                cli.output_format(),
                output.as_deref(),
                *track_navigation,
            )
            .await
        }
        _ => unreachable!(),
    };
    // As with the daemon, an input whose own action opened a dialog worked,
    // and a retry would repeat it.
    let result = result.or_else(|e| {
        commands::executor::dialog_opened_by_input(
            cli.command_name(),
            client.input_sent,
            e,
            commands::executor::DIRECT_DIALOG_NEXT,
        )
    });

    let _ = client.detach_from_target(&session_id).await;
    let name = friendly::to_friendly(&target_id);
    let heap_ids_note = direct_heap_ids_note(&cli.command);
    result.map(|mut r| {
        r.same_document = r
            .navigated_to
            .as_deref()
            .is_some_and(|url| client.moved_within_document(url));
        r.target_id = Some(name);
        r.notes.extend(heap_ids_note);
        if target.unloaded {
            r.notes.push(commands::pages::LOADED_NOTE.to_string());
        }
        r
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An agent running `caffeinate` in the background learns that the
    /// connection died only from how it exits, so both ways of losing it must
    /// say so and carry their own code.
    #[test]
    fn test_caffeinate_stops_only_once_the_connection_is_lost() {
        let response =
            |success: bool, error: &str, error_code: Option<u32>| protocol::DaemonResponse {
                success,
                output: String::new(),
                error: error.to_string(),
                navigated_to: None,
                target_id: None,
                error_code,
                ..Default::default()
            };
        let code_of = |e: &anyhow::Error| e.downcast_ref::<error::CliError>().map(|ce| ce.code());
        let alive_for = std::time::Duration::from_secs(2 * 3600 + 13 * 60);

        let fine = response(true, "", None);
        assert!(caffeinate_stop_reason(Ok(&fine), "Chrome", alive_for).is_none());

        let lost = response(
            false,
            "WebSocket closed by server\nLost the connection to Chrome, so the daemon has \
             exited. Run a read-only command such as `list-pages` to reconnect, then verify \
             whether the original action took effect before repeating it. Chrome may ask you to \
             approve the new connection.",
            Some(error::ErrorCode::WebSocketDisconnected.code()),
        );
        assert!(lost_connection(&lost));
        let lost = caffeinate_stop_reason(Ok(&lost), "Chrome", alive_for).unwrap();
        assert_eq!(
            code_of(&lost),
            Some(error::ErrorCode::WebSocketDisconnected)
        );
        let text = lost.to_string();
        assert!(
            text.contains("Lost the connection to Chrome after 2h13m (WebSocket closed by server)"),
            "{text}"
        );
        // Reconnecting for an ordinary command is advice the daemon appends;
        // caffeinate replaces it so its caller never loops or repeats an action.
        assert!(!text.contains("list-pages"), "{text}");
        assert!(!text.contains("before repeating it"), "{text}");

        let gone = anyhow::anyhow!("Connection refused");
        let gone = caffeinate_stop_reason(Err(&gone), "Chrome", alive_for).unwrap();
        assert_eq!(code_of(&gone), Some(error::ErrorCode::Daemon));
        assert!(
            gone.to_string()
                .contains("Lost the connection to Chrome after 2h13m"),
            "{gone}"
        );

        // Only the typed code counts, not a page's imitation of the text.
        assert!(!lost_connection(&response(
            false,
            "Lost the connection to Chrome!",
            Some(error::ErrorCode::Daemon.code())
        )));
    }

    /// The daemon keeps its own startup directory, so the CLI's goes along with
    /// the request, outside the args: a daemon from an older binary rejects
    /// unknown args, which would break every `fill`, but ignores unknown fields.
    #[test]
    fn test_build_request_sends_the_cli_directory_outside_the_args() {
        let cli = Cli::try_parse_from(["chrome-devtools", "fill", "#one", "../b.txt"]).unwrap();
        let request = build_request(&cli).unwrap();
        assert_eq!(
            request.args,
            json!({"selector": "#one", "value": "../b.txt"})
        );
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(request.cwd.as_deref(), cwd.to_str());
    }

    #[test]
    fn only_a_daemon_of_another_version_is_reported() {
        assert_eq!(
            daemon_version_warning(Some(env!("CARGO_PKG_VERSION"))),
            None
        );
        let older = daemon_version_warning(None).unwrap();
        assert!(older.contains("runs an older version"), "{older}");
        let other = daemon_version_warning(Some("0.1.0")).unwrap();
        assert!(other.contains("runs version 0.1.0"), "{other}");
        assert!(other.contains("leave that decision to a person"), "{other}");
    }

    /// Text that starts with `-` is ordinary input: a southern latitude, a
    /// negative coordinate, a price. Without this, `fill '#q' -hello` printed
    /// help and exited 0 (clap read `-h`), so an agent saw success while nothing
    /// was typed.
    #[test]
    fn values_starting_with_a_dash_reach_the_command() {
        let args_of = |argv: &[&str]| {
            let mut full = vec!["chrome-devtools"];
            full.extend_from_slice(argv);
            let cli = Cli::try_parse_from(full).unwrap_or_else(|e| panic!("{argv:?}: {e}"));
            build_request(&cli).unwrap().args
        };
        assert_eq!(args_of(&["fill", "#q", "-hello"])["value"], "-hello");
        assert_eq!(args_of(&["fill", "#q", "-5"])["value"], "-5");
        assert_eq!(args_of(&["type-text", "-hello"])["text"], "-hello");
        assert_eq!(args_of(&["evaluate", "-1"])["expression"], "-1");
        assert_eq!(args_of(&["wait-for", "-50% off"])["text"], "-50% off");
        assert_eq!(args_of(&["click-at", "-5", "10"])["x"], -5.0);
        for cmd in ["emulate", "navigate", "new-page"] {
            let mut argv = vec![cmd, "--geolocation", "-33.86,151.2"];
            if cmd != "emulate" {
                argv.push("https://example.com");
            }
            assert_eq!(args_of(&argv)["geolocation"], "-33.86,151.2", "{cmd}");
        }
    }

    /// Attached `-o` is still the output option next to an expression.
    #[test]
    fn attached_output_option_is_not_the_expression() {
        let normalize = |argv: &[&str]| {
            let mut full = vec![OsString::from("chrome-devtools")];
            full.extend(argv.iter().map(OsString::from));
            normalize_cli_args(&mut full);
            build_request(&Cli::try_parse_from(full).unwrap())
                .unwrap()
                .args
        };
        for attached in ["-oout.json", "-o=out.json"] {
            let args = normalize(&["evaluate", attached, "1 + 1"]);
            assert_eq!(args["expression"], "1 + 1", "{attached}");
            assert!(
                args["output"].as_str().unwrap().ends_with("out.json"),
                "{attached}"
            );
        }
        // A lone `-o`-prefixed token is JavaScript, not an output option,
        // including when only a flag follows it.
        assert_eq!(normalize(&["evaluate", "-offset"])["expression"], "-offset");
        assert_eq!(
            normalize(&["evaluate", "-oout.json"])["expression"],
            "-oout.json"
        );
        let with_flag = normalize(&["evaluate", "-offset", "--track-navigation"]);
        assert_eq!(with_flag["expression"], "-offset");
        assert!(with_flag["output"].is_null());
        assert_eq!(with_flag["track_navigation"], true);
        // A negative number after an attached output option is still the
        // expression, not a flag.
        let negative = normalize(&["evaluate", "-oout.json", "-1"]);
        assert_eq!(negative["expression"], "-1");
        assert!(negative["output"].as_str().unwrap().ends_with("out.json"));
        // A non-numeric leading-dash expression after the attached option is
        // split too; clap would otherwise read `-oout.json` as the expression.
        let dash_expr = normalize(&["evaluate", "-oout.json", "-Math.abs(2)"]);
        assert_eq!(dash_expr["expression"], "-Math.abs(2)");
        assert!(dash_expr["output"].as_str().unwrap().ends_with("out.json"));
        // Real `evaluate` flags between the two are still skipped.
        let dash_expr_with_flags = normalize(&[
            "evaluate",
            "-oout.json",
            "--track-navigation",
            "--dialog-action",
            "accept",
            "--json",
            "-Math.abs(2)",
        ]);
        assert_eq!(dash_expr_with_flags["expression"], "-Math.abs(2)");
        assert!(dash_expr_with_flags["output"]
            .as_str()
            .unwrap()
            .ends_with("out.json"));
        assert_eq!(dash_expr_with_flags["track_navigation"], true);
        assert_eq!(dash_expr_with_flags["dialog_action"], "accept");
        // The explicit `--` form still passes a leading dash through.
        assert_eq!(normalize(&["evaluate", "--", "-1"])["expression"], "-1");
        // A flag before the attached `-o`, or between it and the expression,
        // must not stop the rewrite.
        for argv in [
            vec!["evaluate", "--track-navigation", "-oout.json", "1 + 1"],
            vec!["evaluate", "-oout.json", "--track-navigation", "1 + 1"],
        ] {
            let args = normalize(&argv);
            assert_eq!(args["expression"], "1 + 1", "{argv:?}");
            assert!(
                args["output"].as_str().unwrap().ends_with("out.json"),
                "{argv:?}"
            );
            assert_eq!(args["track_navigation"], true, "{argv:?}");
        }
        // A leading-dash expression after `--` is passed through, but the
        // attached `-o` before it is still split.
        let args = normalize(&["evaluate", "-oout.json", "--", "-offset"]);
        assert_eq!(args["expression"], "-offset");
        assert!(args["output"].as_str().unwrap().ends_with("out.json"));
        // An explicit `-o=` keeps a dash-prefixed filename: clap would take
        // `-o=-result.json` as the expression and reject the real one.
        let dash_path = normalize(&["evaluate", "-o=-result.json", "1 + 1"]);
        assert_eq!(dash_path["expression"], "1 + 1");
        assert!(dash_path["output"]
            .as_str()
            .unwrap()
            .ends_with("-result.json"));
        // A bare `-o-offset` without `=` is still JavaScript.
        assert_eq!(
            normalize(&["evaluate", "-o-offset"])["expression"],
            "-o-offset"
        );
        // Global options before the subcommand must not hide it.
        let args = normalize(&["--target", "warm-squid", "evaluate", "-oout.json", "1 + 1"]);
        assert_eq!(args["expression"], "1 + 1");
        assert!(args["output"].as_str().unwrap().ends_with("out.json"));
    }

    /// Attached global short options before the expression must be split too.
    /// Clap 4.6 otherwise reads `-p0` as the hyphen-valued expression and
    /// rejects the real script as an extra argument.
    #[test]
    fn attached_global_short_options_before_the_expression_are_split() {
        let parse = |argv: &[&str]| {
            let mut full = vec![OsString::from("chrome-devtools")];
            full.extend(argv.iter().map(OsString::from));
            normalize_cli_args(&mut full);
            Cli::try_parse_from(full).unwrap()
        };
        let expression = |cli: &Cli| match &cli.command {
            Commands::Evaluate { expression, .. } => expression.clone(),
            _ => panic!("expected evaluate"),
        };
        let output = |cli: &Cli| match &cli.command {
            Commands::Evaluate { output, .. } => output.clone().unwrap_or_default(),
            _ => unreachable!(),
        };

        let cli = parse(&["evaluate", "-p0", "1+1"]);
        assert_eq!(cli.page, Some(0));
        assert_eq!(expression(&cli), "1+1");

        let cli = parse(&["evaluate", "-twin", "1+1"]);
        assert_eq!(cli.target.as_deref(), Some("win"));
        assert_eq!(expression(&cli), "1+1");

        // Several attached options, in either order, all get split.
        let cli = parse(&["evaluate", "-oout.json", "-p0", "-twin", "1+1"]);
        assert_eq!(cli.page, Some(0));
        assert_eq!(cli.target.as_deref(), Some("win"));
        assert_eq!(expression(&cli), "1+1");
        assert!(output(&cli).ends_with("out.json"));

        // When no separate expression follows, the last non-explicit attached
        // token is reserved as the expression (`-price`), while earlier options
        // still split. Explicit `=` forms stay option syntax and are not run as JS.
        let cli = parse(&["evaluate", "-oout.json", "-price"]);
        assert_eq!(expression(&cli), "-price");
        assert!(output(&cli).ends_with("out.json"));
        let mut explicit_missing = vec![
            OsString::from("chrome-devtools"),
            OsString::from("evaluate"),
            OsString::from("-o=out.json"),
            OsString::from("-p=0"),
        ];
        normalize_cli_args(&mut explicit_missing);
        assert!(Cli::try_parse_from(explicit_missing).is_err());

        let cli = parse(&["evaluate", "-p0", "-oout.json", "-twin", "1+1"]);
        assert_eq!(cli.page, Some(0));
        assert_eq!(cli.target.as_deref(), Some("win"));
        assert_eq!(expression(&cli), "1+1");
        assert!(output(&cli).ends_with("out.json"));

        // A literal `-p0` after `--` is script data, not an option.
        let cli = parse(&["evaluate", "--", "-p0"]);
        assert_eq!(expression(&cli), "-p0");
        assert_eq!(cli.page, None);
    }

    /// The normalizer inspects only text tokens; non-UTF-8 names and values
    /// reach Clap unchanged instead of panicking on `std::env::args()`.
    #[test]
    #[cfg(unix)]
    fn normalization_preserves_non_utf8_arguments() {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![b'/', 0xff]);
        let mut full = vec![bad.clone(), OsString::from("list-daemons"), bad.clone()];
        normalize_cli_args(&mut full);
        assert_eq!(full[0], bad);
        assert_eq!(full[1], OsString::from("list-daemons"));
        assert_eq!(full[2], bad);
    }

    /// A token after `--` belongs to the script, not to the CLI: `evaluate`
    /// there must not have its `-orange` rewritten into an output option.
    #[test]
    fn arguments_after_the_separator_are_never_rewritten() {
        let normalize = |argv: &[&str]| {
            let mut full = vec![OsString::from("chrome-devtools")];
            full.extend(argv.iter().map(OsString::from));
            normalize_cli_args(&mut full);
            Cli::try_parse_from(full).unwrap().command
        };
        match normalize(&["run-script", "probe.js", "--", "evaluate", "-orange"]) {
            Commands::RunScript { raw_args, .. } => {
                assert_eq!(raw_args, ["evaluate", "-orange"]);
            }
            _ => panic!("expected run-script, got a different command"),
        }
    }

    #[test]
    fn direct_capture_warns_about_unstable_heap_ids() {
        let note = |command| direct_heap_ids_note(&command);
        assert!(note(Commands::TakeHeapSnapshot {
            output: "heap.heapsnapshot".to_string()
        })
        .is_some_and(|n| n.contains("IDs may not match earlier snapshots")));
        assert!(note(Commands::ListPages).is_none());
    }

    #[test]
    fn cookies_requests_carry_urls_names_and_header() {
        let cli = Cli::try_parse_from([
            "chrome-devtools",
            "cookies",
            "--url",
            "https://a.test/",
            "--url",
            "https://b.test/x",
            "--name",
            "sid",
            "--header",
        ])
        .unwrap();
        let request = build_request(&cli).unwrap();
        assert_eq!(request.command, "cookies");
        assert_eq!(
            request.args,
            json!({"urls": ["https://a.test/", "https://b.test/x"], "names": ["sid"], "header": true})
        );
    }

    fn set_cookie_request(args: &[&str]) -> Result<DaemonRequest> {
        let full: Vec<&str> = ["chrome-devtools", "set-cookie"]
            .iter()
            .chain(args)
            .copied()
            .collect();
        build_request(&Cli::try_parse_from(full)?)
    }

    /// The cookies the daemon sets for a `set-cookie` command line.
    fn set_cookie_params(args: &[&str]) -> Vec<serde_json::Value> {
        let request = set_cookie_request(args).unwrap();
        assert_eq!(request.command, "set-cookie");
        commands::cookies::params_from_args(&request.args).unwrap()
    }

    #[test]
    fn set_cookie_flags_become_the_cookie_chrome_takes() {
        let params = set_cookie_params(&[
            "--name",
            "sid",
            "--value",
            "s3",
            "--domain",
            ".a.test",
            "--expires",
            "2027-01-01T00:00:00Z",
            "--http-only",
            "--secure",
            "--same-site",
            "lax",
        ]);
        assert_eq!(
            params,
            vec![json!({
                "name": "sid", "value": "s3", "domain": ".a.test", "path": "/",
                "expires": 1_798_761_600.0, "httpOnly": true, "secure": true, "sameSite": "Lax",
            })]
        );
        // Without --domain, set_cookies fills in the page's host.
        assert_eq!(
            set_cookie_params(&["--name", "a", "--value=-1"]),
            vec![
                json!({"name": "a", "value": "-1", "path": "/", "httpOnly": false, "secure": false})
            ]
        );
    }

    #[test]
    fn set_cookie_reads_from_json_with_a_retarget() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("cookies.json");
        std::fs::write(
            &file,
            r#"[{"name":"sid","value":"v","domain":".a.test","path":"/","session":true,"expires":-1}]"#,
        )
        .unwrap();
        let path = file.to_str().unwrap();
        // The daemon gets the file's text, never a path it would resolve
        // against its own working directory.
        let request = set_cookie_request(&["--from-json", path]).unwrap();
        assert!(request.args["from_json"]
            .as_str()
            .unwrap()
            .contains("\"sid\""));
        assert_eq!(
            set_cookie_params(&["--from-json", path, "--domain", "b.test"]),
            vec![json!({"name": "sid", "value": "v", "domain": ".b.test", "path": "/"})]
        );
    }

    #[test]
    fn set_cookie_refuses_mixed_or_missing_arguments() {
        for args in [
            &["--name", "a"][..],
            &["--value", "1"][..],
            &["--from-json", "x.json", "--name", "a"][..],
            &["--from-json", "x.json", "--secure"][..],
            &["--from-json", "x.json", "--path", "/app"][..],
            &["--name", "a", "--value", "1", "--expires", "2027-01-01"][..],
            &["--name", "a", "--value", "1", "--same-site", "relaxed"][..],
        ] {
            assert!(set_cookie_request(args).is_err(), "{args:?}");
        }
        let err = set_cookie_request(&["--from-json", "/nonexistent/c.json"]).unwrap_err();
        assert!(err.to_string().contains("could not read"), "{err}");
    }

    #[test]
    fn delete_cookie_requests_carry_name_domain_and_path() {
        let cli = Cli::try_parse_from([
            "chrome-devtools",
            "delete-cookie",
            "--name",
            "sid",
            "--domain",
            ".a.test",
        ])
        .unwrap();
        let request = build_request(&cli).unwrap();
        assert_eq!(request.command, "delete-cookie");
        assert_eq!(
            request.args,
            json!({"name": "sid", "domain": ".a.test", "path": null})
        );
    }

    /// A daemon that predates an option rejects its key, so a request that
    /// doesn't use the option must not carry it.
    #[test]
    fn unused_new_options_stay_out_of_requests() {
        let args_of = |argv: &[&str]| {
            let mut full = vec!["chrome-devtools"];
            full.extend_from_slice(argv);
            build_request(&Cli::try_parse_from(full).unwrap())
                .unwrap()
                .args
        };
        let plain = args_of(&["new-page", "https://a.test"]);
        assert!(plain.get("background").is_none(), "{plain}");
        assert_eq!(
            args_of(&["new-page", "--background", "https://a.test"])["background"],
            true
        );
        let emulate = args_of(&["emulate", "--viewport", "400x300"]);
        for key in [
            "media",
            "media_feature",
            "clear_media",
            "show_clicks",
            "hide_clicks",
        ] {
            assert!(emulate.get(key).is_none(), "{key}: {emulate}");
        }
        let dark = args_of(&["emulate", "--media-feature", "prefers-color-scheme=dark"]);
        assert_eq!(dark["media_feature"][0], "prefers-color-scheme=dark");
        assert!(args_of(&["click", "#a"]).get("button").is_none());
        assert_eq!(
            args_of(&["click", "#a", "--button", "right"])["button"],
            "right"
        );
        assert!(args_of(&["click-at", "1", "2"]).get("button").is_none());
        assert_eq!(
            args_of(&["click-at", "1", "2", "--button", "middle"])["button"],
            "middle"
        );
        let network = args_of(&["network"]);
        assert!(network.get("request_headers").is_none(), "{network}");
        assert!(network.get("response_headers").is_none(), "{network}");
        let with_headers = args_of(&["network", "--request-headers", "--response-headers"]);
        assert_eq!(
            (
                with_headers["request_headers"].clone(),
                with_headers["response_headers"].clone()
            ),
            (json!(true), json!(true))
        );
    }

    /// A body can be any text, so one that took the next flag would go
    /// unnoticed: `--body --abort` mocked a 200 whose body was "--abort".
    /// Text that starts with a dash goes attached, as `--body=--abort`.
    #[test]
    fn a_mock_body_never_takes_the_next_flag() {
        let parse = |argv: &[&str]| {
            let mut full = vec!["chrome-devtools", "mock-network", "*/api/*"];
            full.extend_from_slice(argv);
            Cli::try_parse_from(full)
        };
        for next in ["--abort", "--json", "-hello"] {
            let err = parse(&["--body", next])
                .err()
                .unwrap_or_else(|| panic!("--body {next} must be rejected"));
            assert_eq!(err.kind(), ErrorKind::InvalidValue, "{next}");
        }
        let args = build_request(&parse(&["--body=--abort"]).unwrap())
            .unwrap()
            .args;
        assert_eq!(args["body"], "--abort");
        assert_eq!(args["abort"], false);
    }

    #[test]
    fn port_conflicts_with_ws_endpoint() {
        // Both name the endpoint outright, so honouring either one silently could attach to a browser the other did not mean.
        let err = Cli::try_parse_from([
            "chrome-devtools",
            "--port",
            "9222",
            "--ws-endpoint",
            "ws://127.0.0.1:9333/devtools/browser",
            "list-pages",
        ])
        .err()
        .expect("--port with --ws-endpoint must be rejected");
        assert_eq!(err.kind(), ErrorKind::ArgumentConflict);
    }

    #[cfg(unix)]
    #[test]
    fn test_parse_pid_file_contents_valid_with_whitespace() {
        assert_eq!(parse_pid_file_contents("12345"), Some(12345));
        assert_eq!(parse_pid_file_contents("  12345\n"), Some(12345));
        assert_eq!(parse_pid_file_contents("1"), Some(1));
        assert_eq!(
            parse_pid_file_contents(&i32::MAX.to_string()),
            Some(i32::MAX)
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_parse_pid_file_contents_rejects_zero() {
        assert_eq!(parse_pid_file_contents("0"), None);
        assert_eq!(parse_pid_file_contents(" 0 "), None);
    }

    #[cfg(unix)]
    #[test]
    fn test_parse_pid_file_contents_rejects_pid_t_overflow() {
        // Would wrap negative through `as libc::pid_t` and signal group -pid.
        assert_eq!(
            parse_pid_file_contents(&(i32::MAX as u32 + 1).to_string()),
            None
        );
        assert_eq!(parse_pid_file_contents(&u32::MAX.to_string()), None);
        assert_eq!(parse_pid_file_contents(&u64::MAX.to_string()), None);
    }

    #[cfg(unix)]
    #[test]
    fn test_parse_pid_file_contents_rejects_non_numeric() {
        assert_eq!(parse_pid_file_contents("-5"), None);
        assert_eq!(parse_pid_file_contents("abc"), None);
        assert_eq!(parse_pid_file_contents("12 34"), None);
        assert_eq!(parse_pid_file_contents(""), None);
        assert_eq!(parse_pid_file_contents("   \n"), None);
    }

    #[cfg(unix)]
    #[test]
    fn test_read_pid_file_checked_rejects_oversized_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("oversized.pid");
        // A parseable PID padded with whitespace to fill the first 64 bytes,
        // then more content. Truncating at the cap would yield "12345" plus
        // whitespace — a PID that parses cleanly and would reach kill().
        let mut contents = "12345".to_string();
        contents.push_str(&" ".repeat(MAX_PID_FILE_LEN as usize - contents.len()));
        assert_eq!(contents.len() as u64, MAX_PID_FILE_LEN);
        assert_eq!(parse_pid_file_contents(&contents), Some(12345));
        contents.push_str("99999\n");
        std::fs::write(&path, &contents).unwrap();

        let err = read_pid_file_checked(&path).unwrap_err();
        assert!(!pid_file_missing(&err));
        assert!(
            format!("{err:#}").contains("larger than"),
            "unexpected error: {err:#}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_read_pid_file_checked_accepts_file_at_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("padded.pid");
        // Exactly at the cap must still be accepted — the extra byte the
        // reader requests is only there to detect overflow.
        let contents = format!("12345{}", " ".repeat(MAX_PID_FILE_LEN as usize - 5));
        std::fs::write(&path, &contents).unwrap();

        let read = read_pid_file_checked(&path).unwrap();
        assert_eq!(read, contents);
        assert_eq!(parse_pid_file_contents(&read), Some(12345));
    }

    #[cfg(unix)]
    #[test]
    fn test_read_pid_file_checked_missing_file_is_distinguishable() {
        let dir = tempfile::tempdir().unwrap();
        let err = read_pid_file_checked(&dir.path().join("absent.pid")).unwrap_err();
        assert!(pid_file_missing(&err), "unexpected error: {err:#}");
    }

    #[test]
    #[allow(clippy::approx_constant)]
    fn test_parse_args() {
        let args = vec![
            "str_val=hello".to_string(),
            "int_val=42".to_string(),
            "float_val=3.14".to_string(),
            "bool_true=true".to_string(),
            "bool_false=False".to_string(),
            "null_val=null".to_string(),
        ];
        let parsed = parse_args(&args, &[]).unwrap();
        let obj = parsed.as_object().unwrap();
        assert_eq!(obj.get("str_val").unwrap().as_str().unwrap(), "hello");
        assert_eq!(obj.get("int_val").unwrap().as_i64().unwrap(), 42);
        assert_eq!(obj.get("float_val").unwrap().as_f64().unwrap(), 3.14);
        assert!(obj.get("bool_true").unwrap().as_bool().unwrap());
        assert!(obj.get("null_val").unwrap().is_null());
        assert!(!obj.get("bool_false").unwrap().as_bool().unwrap());
    }

    #[test]
    fn test_format_uptime_units() {
        assert_eq!(format_uptime(0), "0s");
        assert_eq!(format_uptime(8), "8s");
        assert_eq!(format_uptime(72), "1m12s");
        assert_eq!(format_uptime(3600), "1h0m");
        assert_eq!(format_uptime(7500), "2h5m");
    }

    #[test]
    fn test_short_endpoint_drops_guid_path() {
        assert_eq!(
            short_endpoint("ws://127.0.0.1:56912/devtools/browser/1fff9d85"),
            "127.0.0.1:56912"
        );
        // Degrades to the input rather than empty when the shape is unexpected.
        assert_eq!(short_endpoint("127.0.0.1:9222"), "127.0.0.1:9222");
        assert_eq!(short_endpoint(""), "");
    }

    fn daemon_info(ws_url: &str, pid: u32, started_unix: u64) -> protocol::DaemonInfo {
        protocol::DaemonInfo {
            browser: "chrome".into(),
            ws_url: ws_url.into(),
            pid,
            started_unix,
            version: None,
        }
    }

    /// Candidates as the temp directory lists them: each under its own key.
    fn candidates(infos: &[protocol::DaemonInfo]) -> Vec<(String, protocol::DaemonInfo)> {
        infos
            .iter()
            .map(|i| (protocol::instance_key(&i.ws_url), i.clone()))
            .collect()
    }

    const BARE: &str = "ws://127.0.0.1:9222/devtools/browser";
    const WITH_UUID: &str = "ws://127.0.0.1:9222/devtools/browser/uuid-one";

    #[test]
    fn pick_prefers_the_exact_endpoint() {
        let all = candidates(&[daemon_info(WITH_UUID, 1, 100), daemon_info(BARE, 2, 500)]);
        assert_eq!(
            pick_running_endpoint(BARE, &all, |_| true).as_deref(),
            Some(BARE)
        );
        assert_eq!(
            pick_running_endpoint(WITH_UUID, &all, |_| true).as_deref(),
            Some(WITH_UUID)
        );
    }

    /// Today's case: the caffeinated daemon has the UUID, `--port` does not.
    #[test]
    fn pick_takes_a_live_alias_when_the_exact_daemon_is_gone() {
        let all = candidates(&[daemon_info(WITH_UUID, 1, 100), daemon_info(BARE, 2, 500)]);
        let exact_key = protocol::instance_key(BARE);
        assert_eq!(
            pick_running_endpoint(BARE, &all, |k| k != exact_key).as_deref(),
            Some(WITH_UUID)
        );
        let only_alias = candidates(&[daemon_info(WITH_UUID, 1, 100)]);
        assert_eq!(
            pick_running_endpoint(BARE, &only_alias, |_| true).as_deref(),
            Some(WITH_UUID)
        );
    }

    #[test]
    fn pick_skips_dead_and_unrelated_daemons() {
        let headless = "ws://127.0.0.1:50123/devtools/browser/headless";
        let remote = "wss://kitesurf.dev/devtools/browser";
        let restarted = "ws://127.0.0.1:9222/devtools/browser/uuid-two";
        let all = candidates(&[
            daemon_info(headless, 1, 100),
            daemon_info(remote, 2, 100),
            daemon_info(restarted, 3, 100),
            daemon_info(BARE, 4, 100),
        ]);
        let bare_key = protocol::instance_key(BARE);
        // Its only alias is dead, and the rest are other browsers.
        assert_eq!(
            pick_running_endpoint(WITH_UUID, &all, |k| k != bare_key),
            None
        );
        assert_eq!(pick_running_endpoint(WITH_UUID, &all, |_| false), None);
        // An info file filed under a key that is not its endpoint's.
        let misfiled = vec![("0000000000000000".to_string(), daemon_info(WITH_UUID, 5, 1))];
        assert_eq!(pick_running_endpoint(BARE, &misfiled, |_| true), None);
    }

    /// After a restart on the same port, the old session's daemon still listens
    /// until it next talks to the browser, and the port alone matches both.
    #[test]
    fn pick_prefers_the_newest_alias() {
        let restarted = "ws://127.0.0.1:9222/devtools/browser/uuid-two";
        let all = candidates(&[
            daemon_info(WITH_UUID, 1, 100),
            daemon_info(restarted, 2, 900),
        ]);
        assert_eq!(
            pick_running_endpoint(BARE, &all, |_| true).as_deref(),
            Some(restarted)
        );
    }

    #[test]
    fn new_connection_hint_names_the_running_daemons_and_the_source() {
        let others = [daemon_info(WITH_UUID, 36850, 1_000)];
        let hint = new_connection_hint(
            &others,
            1_000 + 5 * 3600 + 17 * 60,
            "ws://127.0.0.1:50123/devtools/browser",
            "CHROME_PORT=50123 in the environment",
        )
        .unwrap();
        assert!(
            hint.contains("chrome at 127.0.0.1:9222 (PID 36850, up 5h17m)"),
            "{hint}"
        );
        assert!(
            hint.contains("ws://127.0.0.1:50123/devtools/browser from CHROME_PORT=50123"),
            "{hint}"
        );
        assert_eq!(
            new_connection_hint(&[], 0, "ws://127.0.0.1:1/devtools/browser", "--port 1"),
            None
        );
    }

    /// Parsed with the five settings' environment variables unbound, so a
    /// `CHROME_PORT` exported where the tests run cannot change the answer.
    fn source_of(args: &[&str]) -> String {
        let argv = std::iter::once("chrome-devtools").chain(args.iter().copied());
        let command = ["ws_endpoint", "port", "user_data_dir", "browser", "channel"]
            .into_iter()
            .fold(Cli::command(), |c, id| {
                c.mut_arg(id, |a| a.env(None::<&'static str>))
            });
        let matches = command.try_get_matches_from(argv).unwrap();
        let cli = Cli::from_arg_matches(&matches).unwrap();
        endpoint_source(&cli, &matches)
    }

    /// The flags are global, so they may follow the subcommand. The endpoint's
    /// value is left out, since the hint shows it redacted already.
    #[test]
    fn endpoint_source_names_the_flags_wherever_they_were_written() {
        assert_eq!(source_of(&["--port", "9333", "list-pages"]), "--port 9333");
        assert_eq!(source_of(&["list-pages", "--port", "9333"]), "--port 9333");
        assert_eq!(
            source_of(&["list-pages", "--browser", "edge", "--channel", "beta"]),
            "--browser edge, --channel beta"
        );
        assert_eq!(
            source_of(&["--ws-endpoint", "wss://h.test/x?token=k", "list-pages"]),
            "--ws-endpoint"
        );
        assert_eq!(
            source_of(&["list-pages"]),
            "auto-connect with no connection flags"
        );
    }

    /// --ws-endpoint is taken verbatim, so a wss:// URL reaches this function
    /// and must not render as the bare scheme "wss:".
    #[test]
    fn test_short_endpoint_handles_secure_scheme() {
        assert_eq!(
            short_endpoint("wss://example.test:9222/devtools/browser/abc"),
            "example.test:9222"
        );
        assert_eq!(
            short_endpoint("wss://example.test:9222"),
            "example.test:9222"
        );
    }

    /// list-daemons rows and the new-connection hint both print other
    /// daemons' endpoints, which a hosted service may give an API key.
    #[test]
    fn short_endpoint_hides_credentials() {
        for (url, shown) in [
            ("wss://user:key@h.test/devtools/browser", "***@h.test"),
            ("wss://h.test?token=secret", "h.test?***"),
            ("wss://h.test/devtools/browser?apiKey=secret", "h.test"),
        ] {
            assert_eq!(short_endpoint(url), shown, "{url}");
        }
        let hint = new_connection_hint(
            &[daemon_info(
                "wss://user:pw-s3cr3t@h.test/x?token=tk-s3cr3t",
                7,
                0,
            )],
            0,
            "ws://127.0.0.1:1/devtools/browser",
            "--port 1",
        )
        .unwrap();
        assert!(!hint.contains("s3cr3t"), "{hint}");
    }

    /// `kill-daemon` must not signal while it cannot hold the startup lock:
    /// without it, the PID it read and the listener it probed can belong to
    /// different daemons. `flock` is per open-file-description, so a second
    /// handle in this process contends exactly as a starting daemon would.
    ///
    /// Uses a scratch lock file rather than the real one, so a daemon starting
    /// on this machine mid-test cannot hold it and flake the assertion. Nothing
    /// here is ever signalled: the lock is unavailable, so the function returns
    /// before reaching `kill`.
    #[cfg(unix)]
    #[tokio::test]
    async fn test_stop_daemon_at_will_not_signal_without_the_startup_lock() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join("d.pid");
        let info_path = dir.path().join("d.info");
        let sock_path = dir.path().join("d.sock");
        std::fs::write(&pid_path, std::process::id().to_string()).unwrap();
        std::fs::write(&info_path, "{}").unwrap();

        let lock_path = dir.path().join("d.lock");
        let holder = daemon::open_lock_file_at(&lock_path).unwrap();
        holder.try_lock().unwrap();

        let err = stop_daemon_at(&lock_path, &pid_path, &info_path, &sock_path)
            .await
            .expect_err("must refuse while the startup lock is held elsewhere");
        let msg = err.to_string();
        assert!(msg.contains("startup lock"), "{msg}");
        assert!(msg.contains("nothing was signalled"), "{msg}");

        // Failing closed also means leaving state alone for the retry.
        assert!(pid_path.exists(), "PID file must survive a refused stop");
        assert!(info_path.exists(), "info file must survive a refused stop");
    }

    /// The guard that keeps SIGTERM off a PID the daemon no longer owns.
    #[cfg(unix)]
    #[test]
    fn test_daemon_listening_at_requires_a_live_listener() {
        let dir = tempfile::tempdir().unwrap();

        // Nothing bound: a bare path, and a plain file where a socket should be.
        assert!(!daemon_listening_at(&dir.path().join("absent.sock")));
        let regular = dir.path().join("regular.sock");
        std::fs::write(&regular, "").unwrap();
        assert!(!daemon_listening_at(&regular));

        // A real listener at the path is what proves a daemon is alive.
        let live = dir.path().join("live.sock");
        let listener = std::os::unix::net::UnixListener::bind(&live).unwrap();
        assert!(daemon_listening_at(&live));

        // Once it goes away the socket file remains but connects are refused —
        // exactly the SIGKILLed-daemon case that must not be signalled.
        drop(listener);
        assert!(live.exists(), "socket file outlives the listener");
        assert!(!daemon_listening_at(&live));
    }

    /// A live process must read as running; PID 0 is never probed because
    /// `kill(0, …)` addresses the caller's own process group.
    #[cfg(unix)]
    #[test]
    fn test_daemon_pid_alive_detects_self_and_absence() {
        let me = i32::try_from(std::process::id()).unwrap();
        assert!(daemon_pid_alive(me), "this process is alive");
        // PID 1 exists on every Unix; a very high PID almost certainly does not.
        assert!(
            !daemon_pid_alive(0x7FFF_FFFE),
            "implausible PID is not alive"
        );
    }

    #[test]
    fn test_kill_daemon_decision_force_always_proceeds() {
        assert_eq!(
            kill_daemon_decision(true, true),
            KillDaemonDecision::Proceed
        );
        assert_eq!(
            kill_daemon_decision(true, false),
            KillDaemonDecision::Proceed
        );
    }

    #[test]
    fn test_kill_daemon_decision_can_prompt_prompts() {
        // Both stdin and stderr are terminals: ask the human.
        assert_eq!(
            kill_daemon_decision(false, true),
            KillDaemonDecision::PromptUser
        );
    }

    #[test]
    fn test_kill_daemon_decision_non_tty_refuses() {
        // This is the agent/non-interactive case: refuse rather than silently
        // kill a daemon holding an already-approved Chrome connection.
        assert_eq!(
            kill_daemon_decision(false, false),
            KillDaemonDecision::RefuseNonInteractive
        );
    }

    #[test]
    fn test_parse_args_preserves_leading_zeros() {
        // ZIP codes, phone numbers, and signed tokens must not be rewritten as
        // canonical integers (which would drop leading zeros or the '+').
        let args = vec![
            "zip=01234".to_string(),
            "phone=+12025550123".to_string(),
            "zero=0".to_string(),
            "neg=-5".to_string(),
            "plain=42".to_string(),
        ];
        let parsed = parse_args(&args, &[]).unwrap();
        let obj = parsed.as_object().unwrap();
        assert_eq!(obj.get("zip").unwrap().as_str().unwrap(), "01234");
        assert_eq!(obj.get("phone").unwrap().as_str().unwrap(), "+12025550123");
        assert_eq!(obj.get("zero").unwrap().as_i64().unwrap(), 0);
        assert_eq!(obj.get("neg").unwrap().as_i64().unwrap(), -5);
        assert_eq!(obj.get("plain").unwrap().as_i64().unwrap(), 42);
    }

    #[test]
    fn test_parse_args_preserves_non_canonical_floats() {
        // Non-canonical float representations must remain strings verbatim
        let args = vec![
            "val1=01.50".to_string(),
            "val2=1e3".to_string(),
            "val3=+3.5".to_string(),
            "val4=3.5".to_string(), // Canonical should still parse as float number
            "val5=1.0".to_string(), // Canonical trailing ".0" should still parse as a number
        ];
        let parsed = parse_args(&args, &[]).unwrap();
        let obj = parsed.as_object().unwrap();
        assert_eq!(obj.get("val1").unwrap().as_str().unwrap(), "01.50");
        assert_eq!(obj.get("val2").unwrap().as_str().unwrap(), "1e3");
        assert_eq!(obj.get("val3").unwrap().as_str().unwrap(), "+3.5");
        assert_eq!(obj.get("val4").unwrap().as_f64().unwrap(), 3.5);
        assert_eq!(obj.get("val5").unwrap().as_f64().unwrap(), 1.0);
    }

    #[test]
    fn test_parse_args_rejects_malformed() {
        // Missing '=' is now a hard error instead of being silently dropped.
        assert!(parse_args(&["no_equals".to_string()], &[]).is_err());
        // Empty keys are rejected.
        assert!(parse_args(&["=value".to_string()], &[]).is_err());
        assert!(parse_args(&["   =value".to_string()], &[]).is_err());
    }

    #[test]
    fn test_parse_args_with_raw_args() {
        // Standard trailing argument gets mapped to "query" and "_0"
        let parsed = parse_args(&[], &["what is a witch".to_string()]).unwrap();
        let obj = parsed.as_object().unwrap();
        assert_eq!(
            obj.get("query").unwrap().as_str().unwrap(),
            "what is a witch"
        );
        assert_eq!(obj.get("_0").unwrap().as_str().unwrap(), "what is a witch");

        // Mixture of key=value trailing args and raw positional args
        let parsed = parse_args(
            &["user=admin".to_string()],
            &[
                "what is a witch".to_string(),
                "limit=10".to_string(),
                "second_arg".to_string(),
            ],
        )
        .unwrap();
        let obj = parsed.as_object().unwrap();
        assert_eq!(obj.get("user").unwrap().as_str().unwrap(), "admin");
        assert_eq!(
            obj.get("query").unwrap().as_str().unwrap(),
            "what is a witch"
        );
        assert_eq!(obj.get("_0").unwrap().as_str().unwrap(), "what is a witch");
        assert_eq!(obj.get("limit").unwrap().as_i64().unwrap(), 10);
        assert_eq!(obj.get("_1").unwrap().as_str().unwrap(), "second_arg");
    }

    #[test]
    fn test_parse_args_raw_args_preserves_urls_with_query_params() {
        // A positional URL containing `=` (query params) must not be
        // misparsed as a key=value pair.
        let parsed = parse_args(
            &[],
            &[
                "https://x.com/search?q=rust".to_string(),
                "limit=10".to_string(),
            ],
        )
        .unwrap();
        let obj = parsed.as_object().unwrap();
        assert_eq!(
            obj.get("query").unwrap().as_str().unwrap(),
            "https://x.com/search?q=rust"
        );
        assert_eq!(
            obj.get("_0").unwrap().as_str().unwrap(),
            "https://x.com/search?q=rust"
        );
        assert_eq!(obj.get("limit").unwrap().as_i64().unwrap(), 10);
    }
}
