---
title: craft-frontend
description: The RTL frontend.
---

Layer 2. It may use `craft-ghdl`, `craft-kernel`, `craft-slang` and `craft-worker`, its same-layer exceptions.

`craft-frontend` owns the RTL frontend:

- the `rtl` checkpoint extension, which holds the SystemVerilog/Verilog or VHDL source texts,
- the canonical exchange that the workers write, and the runs of the workers on the requests of [craft-slang](/crates/craft-slang/) and [craft-ghdl](/crates/craft-ghdl/),
- the settings that say how VHDL is read, with their knobs (`vhdl`),
- the SystemVerilog and VHDL construct tables,
- the lowering to the Word IR,
- the rules that the readers of RTL share on Word IR values: pad wires (`pads`) and several tri-state drivers of one net (`tri_merge`),
- the link of the two halves of a design in SystemVerilog and VHDL, each one Word IR (`link`).

It depends on `craft-api`, `craft-core`, `craft-db`, `craft-ghdl`, `craft-slang`, `craft-word` and `craft-worker`. Codes use the prefix `RTL`.

The commands that use it, `read` and `elaborate`, are in [sc-app](/crates/sc-app/).

Design pages: [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/) and [RTL lowering](/design/frontend-and-synthesis/rtl-lowering/). Format: [slang exchange](/reference/slang-exchange/).
