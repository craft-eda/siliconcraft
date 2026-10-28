---
title: RTL frontend
description: SystemVerilog in, Word IR out.
---

## Read and written

Two experimental commands take RTL to the Word IR:

- `rtl.read` stores the sources, headers, include directories, defines and the compilation-unit mode (`single` or `per_file`) in the design.
- `synth.elaborate` runs a pinned worker (`slang`) through [sc-worker](/crates/sc-worker/), checks its answer and lowers it to the Word IR. The answer is a canonical, versioned JSON exchange; see the [slang exchange](/reference/slang-exchange/).

Nothing writes RTL. See [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/) and [RTL lowering](/design/frontend-and-synthesis/rtl-lowering/).

## Round trip

None: there is no writer. The same sources give the same exchange, Word IR and checkpoint. A failed lowering writes nothing to the design.

## Coverage

The reference is IEEE Std 1800-2023 [@ieee1800-2023]. Every construct of the exchange is supported, ignored with a note, or an error.

See the [SystemVerilog coverage](/coverage/systemverilog/) and the codes with prefix `RTL` in the [code reference](/reference/codes/). Code: `crates/sc-frontend/`.
