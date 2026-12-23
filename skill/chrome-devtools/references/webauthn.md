# Passkeys and Security Keys (`configure-webauthn`)

Add a virtual authenticator **before** the page calls `navigator.credentials`,
and make sure the tab is in front: Chrome rejects WebAuthn from a background tab
with `NotAllowedError` (`configure-webauthn` warns when the tab is hidden).

```bash
chrome-devtools select-page warm-squid
chrome-devtools --target warm-squid configure-webauthn
# Added a virtual authenticator.
# Virtual authenticator: protocol=ctap2, transport=internal, hasResidentKey=true, hasUserVerification=true, isUserVerified=true
# No credentials.

# ... drive the page's "create passkey" / "sign in with passkey" buttons ...

chrome-devtools --target warm-squid configure-webauthn                         # show it and its credentials
# Credentials (1):
# - credentialId=oBjq...FJs, rpId=localhost, discoverable=true, signCount=2, userName=alice
chrome-devtools --target warm-squid configure-webauthn --is-user-verified false # next verification fails; credentials kept
chrome-devtools --target warm-squid configure-webauthn --protocol u2f --transport usb   # replaces it: credentials deleted
chrome-devtools --target warm-squid configure-webauthn --remove
```

- Omitted flags keep their current values, except on a switch to `u2f`: `u2f` has neither resident keys nor user verification, so switching to it turns both off even when omitted. Defaults: `ctap2`, `internal` (a platform authenticator like Touch ID), resident keys and user verification on. `--has-resident-key true` or `--has-user-verification true` fails on a `u2f` authenticator, also one set up earlier: add `--protocol ctap2` to switch.
- The authenticator lives on the daemon's session for the tab (Chrome removes it when the session that added it detaches), so it lasts across commands on that tab until `--remove`, the tab closes, or the daemon exits.
- **Working on another tab drops its credentials.** When the CLI comes back to the tab, it re-creates the authenticator with the same options but empty. Finish a register-then-sign-in flow on one tab.
- `credentialId` is shown as the page sees it (`PublicKeyCredential.id`). Private keys are never printed.
