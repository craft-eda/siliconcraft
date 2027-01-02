---
title: RTL frontend
description: SystemVerilog, Verilog and VHDL in, Word IR out.
---

## Read and written

Two experimental commands take RTL to the Word IR:

- `read` stores the sources, headers, include directories, defines and either the compilation-unit mode (`single` or `per_file`, for SystemVerilog/Verilog) or the target library name (default `"work"`, for VHDL) in the design.
- `elaborate` reads a design of VHDL alone with [craft-downto](/crates/craft-downto/), in its own process and without an exchange. For a design with SystemVerilog or Verilog it runs a pinned worker (`slang`, and `ghdl` for the VHDL of a mixed design) through [craft-worker](/crates/craft-worker/), checks the answer and lowers it to the Word IR. Both workers write the canonical, versioned JSON exchange; see the [slang exchange](/reference/slang-exchange/).

Nothing writes RTL. See [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/) and [RTL lowering](/design/frontend-and-synthesis/rtl-lowering/).

## Round trip

None: there is no writer. The same sources give the same exchange, Word IR and checkpoint. A failed lowering writes nothing to the design.

## Coverage

The references are IEEE Std 1800-2023 [@ieee1800-2023] for SystemVerilog and IEEE Std 1076-2008 [@ieee1076-2008] / IEEE Std 1076.6-2004 [@ieee1076-6-2004] for VHDL. Every construct of the exchange is supported, ignored with a note, or an error.

See the [SystemVerilog coverage](/coverage/systemverilog/), the [VHDL coverage](/coverage/vhdl/) and the codes with prefix `RTL` in the [code reference](/reference/codes/). Code: `crates/craft-frontend/`, `crates/craft-downto/` and `crates/craft-ghdl/`.
