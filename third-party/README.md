# Third-party code with changes

Crates that NeoDesk needs a fix in before their authors release one. `Cargo.toml` uses them through `[patch.crates-io]`.
Each is the published crate; every change is marked with a `NeoDesk:` comment. Remove a crate here as soon as a release has the fix.

| Crate | Version | License | Change |
|---|---|---|---|
| `wayland-backend` | 0.3.17 | MIT | `send_event` returns `InvalidId` for an app that is being torn down; it panicked, which ended the whole desktop (#345, Smithay/wayland-rs#1004) |
