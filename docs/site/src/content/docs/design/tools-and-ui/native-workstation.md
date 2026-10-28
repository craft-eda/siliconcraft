---
title: Native workstation
description: Shared native interface components, fixture panels and visual review.
---

## Decision

The native workstation composes the shared Craft UI, menu, keymap and window
crates through `sc-craft-adapter`. The shared workspace and transactions own
panel arrangement. The shared docking renderer owns dock groups, tabs, iconic
flyouts and native floating windows for every arrangement. There is no separate
default dock renderer. The toolbar supports column switching, floating and
redocking. A tool hint strip sits above the status bar.

`sc-ui` owns fixture selection, report data and UI preferences. `sc-render` owns
world-to-screen transforms, drawing, layer visibility and picking. The current
app uses deterministic illustrative data. It has no engine or live-session
connection, and unavailable routing controls remain disabled.

The initial chrome uses the shared Medium Dark palette. Stored brightness is
explicit; all four shared brightness modes are available. The selected brightness
selects the matching egui theme, so OS appearance cannot mix light widgets with
dark panels. Inter and JetBrains Mono are bundled with their font notices.
Single-line input text and placeholders are left-aligned and vertically centered.
Hierarchy uses a 300 by 900 point preferred surface, clamped to the workspace.
The shared anchored flyout has fixed dimensions; detached native windows can be
resized and their geometry is saved.

The layout canvas uses its own geometry palette. Timing reports use blue clock
contributions, seafoam cells, mint nets, neutral adjustments and red violated
slack. Tool selection uses the shared coral accent. Report selection uses a
neutral row fill with an accent edge and unchanged text colour.

Timing arithmetic uses integer picoseconds. Path rows determine arrival,
required time and slack. The overview contains two independently scaled
magnitude budgets with individual data-path elements. Exact values belong in
hover tooltips and the result table, without a duplicate top summary. Table-row
delay bars remain separate from the overview.

## Evidence

The shared library is pinned at `b4afa6d22ae41bd36524c32dbcab3ff257ae4cdd`.
Its docking model, native windows and menu contracts replace local implementations
of those facilities. [@craft-libs-ui]
Application composition is checked against
`9997ff021503e4f323f084fb7e64618d209d0126`. [@craft-application-ui]
Source notices are retained in the adapter and UI crates. The matching egui and
windowing forks are pinned in the workspace manifest.

The fixture renderer has 34 selectable objects and 200,000 passive synthetic
cells. Passive cells do not acquire design object IDs. The setup report has
arrival 1.665 ns, required time 1.373 ns and slack -0.292 ns. The hold fixture has
arrival 0.610 ns, required time 0.323 ns and slack +0.287 ns. These are examples,
not measurements of a synthesized design.

`cargo xtask ui-review --output /tmp/workstation.png` launches the native wgpu
application with fresh preferences, captures a settled frame and closes.
`--width`, `--height` and `--panel` select a review surface. Optional `--input`
JSON injects bounded pointer and text events. `--system-theme light` or
`--system-theme dark` supplies OS appearance independently of `--brightness`.
`--settings PATH` reviews existing preferences JSON without modifying it.
The adjacent capture metadata records native viewport names and rectangles.
The image captures the main viewport only, not detached native windows.
Captures establish visual evidence; model tests establish arithmetic and
interaction contracts. Neither qualifies performance for production designs.

## Revisit when

A shared component cannot express a documented workstation interaction, the
connected engine requires a different snapshot or selection contract, or native
captures show that the shared composition cannot meet density and readability
requirements. Add domain behaviour behind the adapter before introducing a
second chrome or docking implementation.
