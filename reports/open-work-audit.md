# NeoDesk open-work audit

Date: 2026-12-11. Branch: `fix/dock-shell-perf-freezes`.

Scope: the owner selected audit first. This file changes no product code. It maps `PLAN.md`,
`PROJECT_BRIEF.md`, Antigravity notes, Claude memory, code and reports to done, partial or
missing. A status is done only when an inspected body proves it. Prose progress, screenshots and
note claims do not upgrade a status.

## Bottom line

The desktop has much real code, but the plan cannot prove completion. `PLAN.md:454` states that
no task is verified. All 22 ledger tasks have empty evidence. The five headline goals — enterprise
grade, real tests with no mocks, beating every distro in performance and gaming and security,
native Windows apps, and a simple proven UI — are not proven. Three are contradicted by measured
or inspected bodies.

## Plan state

- The ledger holds 37 requirements and 147 acceptance items. None carries a status field.
- The ledger holds 22 tasks: 17 implemented, 3 active and 2 planned. Every task has `evidence=[]`.
- Active tasks: `TASK-M6-SHELL` (`PLAN.md:3385`), `TASK-M11-RELEASE` (`PLAN.md:3680`) and
  `TASK-BAR` (`PLAN.md:4010`).
- Planned tasks: `TASK-ENVIRONMENT` (`PLAN.md:4112`) and `TASK-FILES` (`PLAN.md:4284`).
- `EV-READY-1` (`PLAN.md:4366`) is a readiness pass over 70 acceptance items. It is not task
  evidence.
- Manual checks are not recorded for `AC-DOCK-6`, `AC-LAUNCH-8`, `AC-A11Y-2`, `AC-PKG-2`,
  `AC-BAR-5` and `AC-MIG-2` (`PLAN.md:505-506`). `AC-REL-1` was never run.
- The open-questions section is closed (`PLAN.md:81-87`). Two brief decisions remain open and
  non-blocking: AUR publication and exact pinned versions (`PROJECT_BRIEF.md:383,401`).

## Requested window batch

| Item | Status | Evidence |
| --- | --- | --- |
| Windows never float | Missing, contradicted | New windows default to tiled (`crates/neodesk-comp/src/state.rs:656`) and `relayout_workspace` tiles them. But `@toggle-floating` flips a window, move and resize grabs set `floating=true`, the scratchpad floats, and `SnapWindow` IPC sets floating. The headless test asserts snapped windows float (`crates/neodesk-comp/tests/headless_compositor.rs:437`). |
| Smaller gaps | Partial | Gaps are hard-coded: `GAPS_IN=4` each side, `GAPS_OUT=8`, `BORDER_SIZE=2` (`crates/neodesk-comp/src/layout.rs:15`). Neither Python config nor Rust config has a gap key. No Settings control exists. No note records a window-gaps decision. |
| Cursor size and theming | Partial | Size and theme work through `XCURSOR_SIZE` and `XCURSOR_THEME` (`crates/neodesk-comp/src/cursor.rs:122`). Settings writes them through GSettings and environment, not `config.toml`. Theme rendering sets only the Kitty cursor colour (`crates/neodesk-core/src/theme/render/kitty.rs:20`). |
| Workspace thumbnails | Done in code, broken live per owner | The bar store, capture path and layout tests exist (`crates/neodesk-bar/src/thumbnails.rs:397`, `crates/neodesk-comp/src/protocols.rs:264`). Antigravity history still reports broken previews and wrong placement (`history.jsonl:174,215,235`). Live proof is missing. |

Decision already given by the owner: windows must not float ever. The next batch must therefore
remove or rework toggle-floating, move/resize floating, scratchpad floating and floating snap.
It must also make gaps configurable and smaller by default. This changes `PROJECT_BRIEF.md`
tiling language, because the brief still keeps Hyprland and calls a compositor a non-goal
(`PROJECT_BRIEF.md:58`), while the approved pivot built `neodesk-comp` on Smithay
(Antigravity `full_desktop_roadmap.md:121`). The brief and plan must be reconciled first.

## Settings and themes

- Done: blur (`appearance.glass_blur`) reaches Settings and the native compositor. Bar and
  Explorer thumbnail settings are complete.
- Partial: cursor has a Settings page but no typed `config.toml` key. Native blur tuning values
  are hard-coded in `crates/neodesk-comp/src/blur.rs:39`.
- Missing: no user setting exists for gaps, native-compositor selection or Game Mode.
  Compositor selection reads only `NEODESK_COMP_SOCKET`
  (`crates/neodesk-core/src/compositor/mod.rs:182`). Game Mode exists as IPC
  (`crates/neodesk-core/src/compositor/neodesk.rs:275`) with no Settings entry.
- Themes: all five themes exist and have render, token and golden coverage for every theme
  (`crates/neodesk-core/tests/theme_conformance.rs:52,111`). Full apply and restore coverage is
  not per-theme (`crates/neodesk-core/tests/theme_apply.rs:158`). Powder Blue is weakest.

## Benchmarks and claims

Measured and current enough to cite:

- Compositor startup: 11.07 ms. IPC ping: p50 46.0 µs and p95 72.2 µs. Compositor idle: 0.0%
  CPU and 11.03 MiB RSS, headless (`reports/benchmarks-os.json:43-63`).
- Game Mode toggle IPC: p50 65.3 µs and p95 116.9 µs (`reports/benchmarks-os.json:56`). This is
  an IPC toggle time. It is not gaming latency.
- CLI, indexer status and Explorer sort were measured with no budget violations
  (`reports/benchmarks-os.json:3-80`).

Stale or contradicted claims:

- The README claims sub-10 ms startup, about 40 µs IPC and about 9.7 MiB RSS
  (`README.md:164`). The measured body says 11.07 ms, 46.0/72.2 µs and 11.03 MiB. The README
  and changelog text must change, or the code must earn the old numbers again.
- Full-desktop idle at 0.00–0.20% is contradicted at default settings. The shell measured 4.2%
  CPU (`reports/shell-measurements.json:27`). The orb-still result of 0.05% holds only with
  animations off (`reports/idle-cpu-2026-11-23.json:15`).
- Shell and Settings latencies date from 2026-11-22/23 and compare only with NeoDesk's own
  Python predecessor. They predate the December compositor changes.
- `reports/benchmarks-os.json` has no date, machine or load field. Current-code proof is weak.
- The bench labels a JSON plan time as a GUI cold start (`benchmarks/bench_os.py:272`). No GUI
  cold start was measured.

Missing measurements and harnesses:

- No distro-vs-distro harness exists. `benchmarks/bench_os.py:282` measures only NeoDesk
  binaries. It has no GNOME, KDE, Hyprland or other-distro target.
- No gaming latency exists: no game workload, no frame-time 1% or 0.1% lows, and no
  input-to-photon result.
- No boot-phase result exists: no kernel, boot loader, greeter or time-to-desktop measure.
- No security comparator, penetration test or FIPS validation body was found. The inventory
  grades Security B (Antigravity `full_desktop_inventory.md:20`).

Until those harnesses run on an idle machine, "beats every distro" is a goal, not a result.

## Tests, enterprise grade and Windows apps

- Mocked buses and services exist in integration and UI tests. That conflicts with the owner's
  no-mocks standard, even where the project harness uses them by design.
- Mutation score is 0.8057, just above the 0.80 floor, with many untested mutants
  (`reports/mutation.json`). Red drills record 358 ok and 3 not-ok (`reports/red-drills.json`).
- The 24-hour soak and chaos drills were not executed (Antigravity
  `full_desktop_inventory.md:82`).
- Portal coverage is partial in the inventory: only FileChooser is done, and accessibility
  sticky, slow-keys, bounce and magnifier are unimplemented
  (`full_desktop_inventory.md:96`). This inventory dates from 2026-12-06, so each item needs a
  fresh code check before work starts.
- Windows apps run through a Wine layer (`crates/neodesk-compat-core/src/prefix.rs:24`,
  `recipes.rs:64`). Tests prove recipe matching, not that an app runs. The compat research itself
  admits about 85–90% desktop coverage and hard limits for Office 365, Adobe CC and
  kernel-anticheat games (Antigravity `universal_os_compat_research.md:33`). "Native Windows
  apps at 100%" is therefore not a true claim today and must not be printed as one.
- No usability or task-completion study was found. A developer visual check is not proof that
  the UI is simple or intuitive.

## Notes coverage

- Antigravity content lives in `~/.gemini/antigravity-cli/`. The brain holds the desktop
  roadmap, inventory, compositor blueprint, installer blueprint and compat research. The
  non-CLI `~/.gemini/antigravity/brain/` and `conversations/` folders are empty.
- The latest Antigravity user notes ask for an inner window margin (`history.jsonl:238`), a
  working cursor (`history.jsonl:204`), restored window behaviour (`history.jsonl:230`) and
  working workspace thumbnails (`history.jsonl:235`). No window-gaps decision exists.
- Claude memory confirms the rules that bind the next batches: fix the root cause, fix exactly
  the reported scope, inspect screenshots before calling UI work done, judge latency only on a
  quiet machine, and keep the owner screen untouched.
- No cursor decision exists in Claude memory. Cursor intent comes from code and Settings only.

## Prioritised batches

1. **Truth batch.** Fix README, changelog and wiki numbers to match measured bodies. Add date,
   machine and load to every benchmark report. Re-run core benchmarks on an idle machine.
2. **Never-float batch.** Reconcile `PROJECT_BRIEF.md` and `PLAN.md` with the Smithay pivot and
   the never-float rule. Remove floating paths in the compositor. Replace the floating snap test
   with tiled-snap proof. Add real headless tests for move, resize, scratchpad and snap.
3. **Gaps, cursor and settings batch.** Add validated gap, cursor, compositor and Game Mode
   settings. Wire Settings pages. Make gaps smaller by default. Make theme apply write cursor
   theme and size for clients and the native compositor.
4. **Thumbnail and theme proof batch.** Reproduce the live thumbnail failure in a real headless
   compositor run. Fix placement and size at the root. Add per-theme apply and restore tests for
   all five themes.
5. **Comparator batch.** Build opt-in distro, gaming and boot harnesses with real workloads.
   Publish only measured wins. Retract or reword every unmeasured beat-all claim until then.
6. **Certification batch.** Record evidence in the ledger, close the 3 failing red drills,
   triage mutation survivors, replace mock-only paths where the owner standard requires real
   services, and run the soak and chaos set on the host.

## Audit limits

The workflow synthesis could not read one handoff file, so this parent report re-read every
indexed child body before writing. The 248 MB Antigravity conversation database was not dumped
in full; brain files, summaries and history cover its decisions. Protobuf side files were not
readable as text. Settings absence claims rest on schema, page listings and search, not a live
UI run.
