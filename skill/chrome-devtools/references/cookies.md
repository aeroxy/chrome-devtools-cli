# Cookie and Login Debugging

For "logged out after reload", "redirected to the login page", or a request that fails with 401/403:

```bash
# The cookies Chrome stores for the page's URL, HttpOnly and partitioned ones
# included: names, domains, paths, expiry and flags, values hidden
chrome-devtools --target warm-squid cookies
chrome-devtools --target warm-squid cookies --url https://example.com/api/

# With values, for a tool that needs the session (a tunnel client, curl):
# one Cookie header (for one URL: the page's or a single --url), or every field as JSON
chrome-devtools --target warm-squid cookies --header
chrome-devtools --target warm-squid cookies --name sid --header
chrome-devtools --target warm-squid --json cookies

# Watch what the reload sends and gets back: redirect hops are listed with their 3xx
# status, and the header flags show the Cookie each request carried and the
# Set-Cookie each response answered with
chrome-devtools --target warm-squid navigate --reload
chrome-devtools --target warm-squid network --type Document --type Fetch --type XHR --request-headers --response-headers

# Write cookies, HttpOnly ones included. Back up first: set-cookie replaces a
# cookie with the same name, domain and path, and delete-cookie can't be undone.
# The backup holds every value, so it goes in a directory only you can read.
# Change nothing unless this prints "backed up": a failed export leaves an empty file
backup_dir=$(mktemp -d) && chrome-devtools --target warm-squid --json cookies > "$backup_dir/cookies.json" && echo "backed up"
chrome-devtools --target warm-squid set-cookie --name sid --value abc --http-only --secure      # the page's host only
chrome-devtools --target warm-squid set-cookie --name sid --value abc --domain .example.com    # example.com and its subdomains
chrome-devtools --target warm-squid set-cookie --name theme --value dark --expires 2027-01-01T00:00:00Z --same-site lax
chrome-devtools --target warm-squid delete-cookie --name sid                                   # the ones `cookies --name sid` lists
# Restore, and delete the backup only once that worked
chrome-devtools --target warm-squid set-cookie --from-json "$backup_dir/cookies.json" && rm -r "$backup_dir"

# Copy a session to another site: each cookie moves to the new host and keeps its scope
chrome-devtools --target warm-squid --json cookies | chrome-devtools --target warm-squid set-cookie --from-json - --domain staging.example.com
```

- **Use `cookies`, `set-cookie` and `delete-cookie`, not `document.cookie`**: page JavaScript can't see or write HttpOnly cookies (the session cookie is usually one), and deleting them from JS fails silently. These commands go over the daemon's approved connection, so the browser asks for no new approval; don't open your own DevTools connection for them.
- **The leading dot decides the scope**, as `cookies` prints it: `--domain .example.com` covers example.com and its subdomains, `--domain example.com` that host only (unlike `Set-Cookie: Domain=`). Without `--domain`, a cookie is for the page's host only. Every report spells out which hosts a cookie reaches; read it. When `delete-cookie --domain` matches nothing, its note lists the domains that cookie name does have.
- **A backup holds every value**: keep it in a private directory (`mktemp -d`, as above), delete it when done, and never commit it.
- Cookies belong to the browser profile, not the tab: writing through one tab changes what every tab on that site sends. `--target` picks only the page whose host is the default.
- `set-cookie` skips an expired cookie with a note, since Chrome would delete it rather than set it. If Chrome refuses a cookie, the command exits non-zero naming it; the others it listed stay set.
- **Values are credentials.** The default table shows only their lengths. Print them (`--header`, `--json`, `--toon`) only when a tool needs them, and don't echo them back to the user or into files without a reason.
- Partitioned cookies come back only for the site the page is on, whatever `--url` says. A cross-site iframe's cookies show up from the embedding tab with `--url` set to the iframe's origin; a cookie partitioned under another site needs a tab on that site, so its absence doesn't prove Chrome has none. That includes one `set-cookie --from-json --domain` just moved to a new site: check it from a tab there.
- It looks cookies up by URL, so it lists a `SameSite` cookie that a cross-site request to that URL wouldn't carry. What one request actually sent is in `network --request-headers`.
- Check each suspect cookie's `domain` and `path` (does it cover the failing URL?), `secure` (Chrome normally requires HTTPS, but matches Secure cookies on `http://localhost`), `sameSite` (`Strict`/`Lax` cookies are not sent on many cross-site requests) and `expires`; the request headers in `network --request-headers` show which cookies were actually sent.
- `network --request-headers --response-headers` shows which cookies a request actually carried and which `Set-Cookie` headers came back, but not why Chrome rejected a cookie. When that's the question, ask the human to look at the Application and Network panels in DevTools.
- For a clean, logged-out session, use a throwaway profile ([connecting.md](connecting.md)) rather than deleting the user's cookies. To seed a login there, copy the cookies over with `--json cookies` from the user's browser and `set-cookie --from-json` into the throwaway one, and only when the user asks for it.
