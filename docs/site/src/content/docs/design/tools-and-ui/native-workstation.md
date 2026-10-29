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

### Snapshot scene renderer

On Unix, `sc-render::Scene::from_tile` accepts an expected complete `ViewKey`
and one `ReplyHandle<TileReply>`. The scene retains that handle and borrows its
records, labels and correlated metadata. Clones share the same response credit.
It stores only a geometry envelope and an unsupported-density flag beside the
handle. It adds no geometry cache or spatial index. The session caller checks
request generation and lease validity before constructing a displayed scene.

Rectangles use the die, core, row, instance, pin and blockage layers. Instances
have one instance style because the protocol does not distinguish cell and macro
classes. Logical segments require both the explicit segment value and the
logical-connections layer. Label records use their actual UTF-8 pool entry,
clipped to their returned rectangle; they do not supply inferred names or masters.
Density values are retained as unsupported content and are not painted.
The scene exposes unavailable layers, partial status and truncation unchanged.
No missing die, core, row or pin geometry is filled with sample data.

The painter uses protocol layer order, then the unchanged source order within
each layer. Point picking reverses that order. Marquee selection follows paint
order and returns each source object once. Selection includes the full key and
raw database ID, including valid ID zero. Aggregate records have no selectable
identity. Hidden layers cannot be picked. Rows and logical connections start
hidden, matching the sample's corresponding visibility roles; density is hidden
because it has no supported visual encoding. Other real layers start visible.
All shapes and selection outlines share the canvas clip rectangle.

Real coordinates are exact source DBU, already projected to world orientation
by the server. The renderer applies positive Y up without applying orientation
again. The sample retains positive Y down. The shared transform subtracts a
world anchor in f64 before scaling and converts only the final screen position
to f32. Fit, pan, pointer-anchored zoom, visible bounds, point picking and marquee
all use that transform. Finite positive zoom spans `1e-12` through `4096` screen
points per world unit. A full i32 span is `4,294,967,295` DBU; fitting it in a
one-point area needs about `2.33e-10` points per DBU, above the minimum.
`fit_scene` also centers horizontal or vertical line envelopes, deriving scale
from their nonzero axis without padding or altering source geometry. Empty
scenes, point-only envelopes and nonfinite fit bounds leave the transform
unchanged. The rectangular `fit` path retains its strictly positive area check.
Returned scene
bounds enclose the clipped viewport records and do not claim full-design bounds.

The renderer reuses the pinned egui painter and the existing canvas palette.
For f64 segment proximity it reuses `kurbo` 0.13.1, already present through
egui's drawing dependencies. That release is dated 13 May 2026 and follows
0.13.0 from November 2025; the Linebender project publishes its source and
licenses it as MIT or Apache-2.0 [@kurbo-0131]. Its published line primitive
provides the needed nearest-point projection without another geometry model
or custom proximity algorithm [@kurbo-line-0131]. Marquee line intersection
uses the published parametric clipping inequalities, intersecting each axis's
allowed interval with the segment parameter range [@liang-barsky-slater-clipping, section 2].
Reconsider this choice if curved geometry or a different protocol
requires a broader geometry library.

Tests use canonical encoded tiles and the bounded response decoder to construct
charged handles. They check raw ID zero versus aggregate records, full-key
identity, unchanged geometry backing, negative asymmetric bounds, full-range i32
fit, close-up inverse transforms near two billion DBU, layer order, hidden-layer
picking, marquee clearing, actual label offsets and lifetimes, and retained
partial/truncated metadata. The asymmetric case has bounds `[-700, -30, -610,
180]`; its higher world Y maps to smaller screen Y. Existing sample canvas
tests check its geometry and interaction independently.

### Sample and native review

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
