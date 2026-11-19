# Readiness review — WORK-V010 (scope revision 1)

Date: 2026-11-19. Reviewer: coding agent. Inputs: PROJECT_BRIEF.md (confirmed 2026-11-19), AGENTS.md revision 1,
PLAN.md ledger (31 requirements, 70 acceptance criteria, 16 tasks).

## Checks performed

| Check | Result |
|---|---|
| Every brief journey (1–10) and success measure maps to a requirement | Pass — journeys 1–5 → REQ-LAUNCH-*, REQ-INDEX; 6 → REQ-DOCK-*; 7 → REQ-ALLAPPS; 8 → REQ-SET-INSTALLED/DEFAULTS/APPEARANCE; 9 → all REQ-SET-*; 10 → REQ-PACKAGE. Speed measures → REQ-LAUNCH-SPEED, REQ-INDEX, AC-DOCK-6, AC-THEME-2 |
| Every Settings page in the brief has a requirement with Basic and Advanced criteria | Pass — 14 pages + shell + Installed apps + Default apps; About has no Advanced section by design |
| Criteria are observable (given/when/then) with failure and boundary cases | Pass — invalid config, hostile calculator input, slow/hostile suggestion endpoint, corrupt index, helper refusals, reduced motion, 1–16 pins |
| Manual criteria justified | Pass — only reference-hardware timing, Orca speech, second-machine install and owner daily use |
| No contradictions with brief non-goals | Pass — no compositor work, no light themes, no telemetry, no Shift+click menus |
| Task dependency order | Pass — config → theme/helper → UI kit → indexer → launcher → dock/all apps → settings shell → page groups → apps → release |
| Every criterion owned by an active task; created paths unique | Pass (generator cross-checks, validator schema/record-graph/owned-paths) |

## Findings fixed before recording readiness

1. AC-MIG-1 did not cover Waybar on-click actions or retiring the prototype flyout, password-agent, captive-portal
   and file-index services; the criterion now requires both and a byte-identical rollback.
2. The `justfile` (gate entry point named in PLAN.md) was missing from TASK-M0-SCAFFOLD's changes; added.

## Risks carried into implementation (not blocking)

- Solo Super-tap detection relies on a Hyprland release bind; AC-DOCK-2's negative case (Super+key must not wake)
  is the guard. If Hyprland cannot express it, the compositor backend must implement it another way.
- pygobject-stubs compatibility with PyGObject 3.58 is unverified until M0 (PLAN open question).
- Battery charge limit support on the T2 kernel is unknown; the control is shown only where supported.

Verdict: ready for implementation.
