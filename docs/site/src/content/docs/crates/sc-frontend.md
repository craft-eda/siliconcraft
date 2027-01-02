---
title: sc-frontend
description: The RTL frontend.
---

Layer 2. It may use `sc-ghdl`, `sc-kernel`, `sc-slang` and `sc-worker`, its same-layer exceptions.

`sc-frontend` owns the RTL frontend:

- the `rtl` checkpoint extension, which holds the SystemVerilog/Verilog or VHDL source texts,
- the canonical exchange that the workers write, and the runs of the workers on the requests of [sc-slang](/crates/sc-slang/) and [sc-ghdl](/crates/sc-ghdl/),
- the settings that say how VHDL is read, with their knobs (`vhdl`),
- the SystemVerilog and VHDL construct tables,
- the lowering to the Word IR,
- the rules that the readers of RTL share on Word IR values: pad wires (`pads`) and several tri-state drivers of one net (`tri_merge`),
- the link of the two halves of a design in SystemVerilog and VHDL, each one Word IR (`link`).

It depends on `sc-api`, `sc-core`, `sc-db`, `sc-ghdl`, `sc-slang`, `sc-word` and `sc-worker`. Codes use the prefix `RTL`.

The commands that use it, `read` and `elaborate`, are in [sc-app](/crates/sc-app/).

Design pages: [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/) and [RTL lowering](/design/frontend-and-synthesis/rtl-lowering/). Format: [slang exchange](/reference/slang-exchange/).
