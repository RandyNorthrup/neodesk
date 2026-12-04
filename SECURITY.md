# Security policy

## Reporting a vulnerability

Once the repository is published, report vulnerabilities privately through GitHub's **Report a vulnerability**
button on its Security tab (private vulnerability reporting); it is not published yet. Do not open a public issue. Include the NeoDesk version, what you
did, what happened and, if possible, a minimal reproduction. You will get a reply when the maintainer has
reviewed it; fixes are released as a new version with a CHANGELOG entry.

## Scope notes

- NeoDesk runs as your user. The only privileged component, `neodesk-helper`, is started through polkit and asks for
  administrator authentication every time; it accepts only a fixed set of actions with validated arguments.
- NeoDesk's sockets live in `$XDG_RUNTIME_DIR` with mode 0600.
- With web suggestions enabled, the launcher sends what you type to Google's suggestion service. When a Wi-Fi
  network asks you to sign in, NeoDesk opens `http://neverssl.com/` so the network can show its sign-in page.
  Calendar & reminders sync connects only to the provider accounts you explicitly link (Apple iCloud, Google,
  Microsoft) over HTTPS.
- Cryptography & post-quantum agility: NeoDesk implements no custom cryptography and vendors no private TLS stack.
  All HTTPS traffic uses the system `libsoup3` / `glib-networking` / `gnutls` / `OpenSSL` libraries so TLS 1.3 and
  hybrid post-quantum key exchange (CNSA 2.0 / ML-KEM) are inherited automatically from OS updates. Saved Wi-Fi,
  VPN, and calendar secrets are stored in the system login keyring via `libsecret` rather than plaintext config files.
