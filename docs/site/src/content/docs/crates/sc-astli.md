---
title: sc-astli
description: The SystemVerilog library astli, linked in-process.
---

Layer 2. It depends on `sc-frontend` of the same layer, whose bundle of sources it reads, and on `sc-kernel`.

`sc-astli` links the SystemVerilog library `astli` and gives the Word IR of a design. `elaborate` takes the sources as an `Rtl`, the options and the tops with their parameters, each as the text of a literal. The options are `translate_off` and `synthesis_define`, the knobs of the same names. With `synthesis_define` the macro `SYNTHESIS` is `1`, unless the sources come with a define of that name. With `translate_off` the text between a comment such as `synthesis translate_off` and the one that ends it is not read, in the six formats of the knob. `astli` has no such option, so the text is replaced by spaces before `astli` reads it. It returns:

| Part of `Elaborated` | Meaning |
| --- | --- |
| `ir` | The Word IR, not verified yet |
| `tops` | The Word modules of the tops, in the order of the request |
| `parameter_sets` | Each module that is not the first of its definition, with the name of that definition |
| `findings` | The warnings of `astli`, and what the lowering says: `undriven` for bits that nothing drives, `ignored` for what has no effect, `translate-off` for each skipped region |

It returns a `Failure` when there is no result:

| `Failure` | Meaning |
| --- | --- |
| `Request` | A top or a parameter is not there, a source is VHDL, or the sources are one compilation unit of several files. |
| `Sources` | The sources have errors; every finding of `astli` is in it. A region to skip with no end (`unclosed-translate-off`) comes alone, before `astli` reads anything. |
| `Unsupported` | The design uses constructs that have no form; every use is in it, with its file and byte range. |
| `Word` | The Word IR refuses an op, for example a word over its size limit. |

The command `elaborate` uses the crate when the knob `frontend.sv_reader` is `astli`; by default SystemVerilog designs are read through `sc-slang` and `sc-frontend`. The crate has no codes: `elaborate` reports a finding as `RTL0438`, `RTL0439` or `RTL0440` by its severity, an unsupported construct as `RTL0441` and a request that does not fit the sources as `RTL0442`.

## How it maps a design

| `astli` | Word IR |
| --- | --- |
| Module with its parameter values | One module, callees first. The first of a definition has its name, the others get a suffix |
| Port | One port for each element of an unpacked array and each member of an unpacked struct, named as by [sc-frontend](/crates/sc-frontend/) |
| Register, latch | `reg`, `latch` with the name of its bits; a clock or reset of the other edge is inverted |
| Latch that nothing reads, such as a variable that a process reads only after it writes it | Nothing |
| Asynchronous reset | `reg` with a constant reset value; an undefined bit of it is 0, with a finding |
| Array of instances | One instance for each element, `name[i]` |
| Row of a value at an index | `array_get`; `shiftx` for a part that is not one row |
| Value with a row or a part of a row replaced | `array_inject`; for a part of a row, of the row that `array_get` reads with the part in it |
| Value with another part replaced at an index | A mask and the part, both shifted |
| Concatenation with zeros on top, or with copies of the top bit | `zext`, `sext` |
| Bits that nothing drives | `undef`, with a finding |

An op whose constant operands decide it is replaced by its value, with the rules that the lowering of the exchange uses.

## What is unsupported

- `inout` ports, tri-state drivers and a net with two drivers
- library cells and black boxes: each module needs its source
- an asynchronous reset to a value that is no constant
- names that reach into another module, and streaming concatenations as targets
- a variable of a block that is read before it is written
- one compilation unit of several files, and VHDL

The initial value of a variable that nothing writes drives it. The initial value of any other variable and attributes, `keep` included, have no effect; each is a finding.

The initial value of a struct member is not applied, with no finding: a read past the end of an array gives 0 for a two-state member that has one, and the bits of a member that nothing drives are undefined.

Design page: [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/).
