# Product

<!-- impeccable:product-schema 1 -->

## Platform

web

The mockups are static HTML. The shipped workstation is a native desktop app (egui/eframe shell, craft-ui docking behind `sc-craft-adapter`, wgpu canvas) on macOS and Linux. The mockups are its visual spec.

## Stack

Mockups: static HTML/CSS with small inline scripts, published as artifacts (user's choice). Product: Rust, egui/eframe, wgpu (platform spec).

## Users

Physical design engineers closing timing and placement on a placed design: they read slack, find the failing paths, see where those paths run on the layout and why (congestion, density, displacement), try a change, and compare runs. Secondary: the same engineers watching a flow run and reading its diagnostics.

## Product Purpose

SiliconCraft is a Rust-first platform for physical-aware synthesis growing into place-and-route. The workstation is one of four front ends over the same library (CLI for CI, Python, MCP/JSON-RPC for agents, and this GUI). It can attach live to a running headless session. Success: an engineer finds why a path fails and where, in minutes, without leaving one window.

## Positioning

Every GUI action maps to a command the CLI, Python and agents can run too; nothing is GUI-only. Runs are deterministic and checkpointed, so any step's state can be reopened and compared. The data model is our own, documented and fast enough to stay interactive on large designs.

## Operating Context

- A placed design loaded from DEF, Verilog or Bookshelf with a compiled library (`.sclib`), constraints from SDC, timing from the built-in timer.
- Long runs on headless hosts; the GUI attaches to them or opens their checkpoints.
- Flows are TOML files; every step has a checkpoint, metrics (Parquet) and structured diagnostics with stable codes.
- Users switch between the layout, timing reports and diagnostics constantly; cross-probing between them is the core interaction.

## Capabilities and Constraints

- Desktop only: macOS and Linux must feel native. Windows is not a target.
- Dockable multi-panel layout with saved layouts.
- Every panel reads from the same live snapshot (epoch); the canvas renders tiles with level of detail.
- Diagnostics have codes, severities, spans and object locations; reports are deterministic.
- No vendor product names or proprietary terms anywhere in the product; terms from `GLOSSARY.md`.
- Undecided: theme default.

## Brand Commitments

- Name: SiliconCraft.
- Visual family: a clean professional creative-tool look, with Lucide plus EDA glyphs drawn in the same grid.
- Brand palette: turquoise `#22D3C5`, navy `#141B24`, near-white `#F4F7FA`. Geometry cyan `#00FFFF` is a separate canvas colour.
- App icon: the supplied engraving-style hand laying chip-shaped bricks on turquoise. The canonical SVG, including its metadata, is preserved unchanged in `assets/app-icon/siliconcraft.svg`. Platform exports preserve the artwork and colours.

## Evidence on Hand

- Platform and timing specs in `.scratch/superpowers/specs/` (git-ignored).
- Real designs: sky130_fd_sc_hd library, ISPD 2005 benchmarks (`nix develop .#bench`).
- No screenshots, customers, testimonials or benchmarks against other tools exist; do not invent any.

## Product Principles

1. Cross-probe everything: any object selected in one view is found in every other.
2. Scriptable by construction: each action shows the command it runs.
3. Data first: numbers, units and codes are exact and copyable; nothing is decorative.
4. Fast on big designs: interaction never waits on a full redraw or a full recompute.
5. Calm by default: the design and its problems carry colour; the chrome does not.
