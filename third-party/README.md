# Third-party code with changes

Crates that NeoDesk needs a fix in before their authors release one. `Cargo.toml` uses them through `[patch.crates-io]`.
Each is the published crate; every change is marked with a `NeoDesk:` comment. Remove a crate here as soon as a release has the fix.

| Crate | Version | License | Change |
|---|---|---|---|
| `polling` | 3.11.0 | Apache-2.0 OR MIT | Backport upstream `smol-rs/polling` 3.12.0 + `#285` (`a61c3c40`), PR `#286` (edge-triggered notifier cleared only when `NOTIFY_KEY` fires), and PR `#287` (edge-triggered `timerfd` registered once without per-wait `epoll_ctl`) to eliminate wasted syscalls per `calloop` wakeup in `neodesk-comp` (#520). Remove once a release ships `#285`, `#286`, and `#287`. |
| `wayland-backend` | 0.3.17 | MIT | `send_event` returns `InvalidId` for an app that is being torn down; it panicked, which ended the whole desktop (#345, Smithay/wayland-rs#1004) |
