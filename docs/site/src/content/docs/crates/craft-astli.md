---
title: craft-astli
description: The SystemVerilog library astli, linked in-process.
---

Layer 2. It depends on `craft-frontend` of the same layer, whose bundle of sources and library cells it uses, and on `craft-kernel`.

`craft-astli` links the SystemVerilog library `astli` and gives the Word IR of a design. `elaborate` takes the sources as an `Rtl`, the options, the tops with their parameters, each as the text of a literal, and the library: the loaded cells and the `black_boxes` of the command. The options are `translate_off` and `synthesis_define`, the knobs of the same names. With `synthesis_define` the macro `SYNTHESIS` is `1`, unless the sources come with a define of that name. The sources are one compilation unit or one each, as the `Rtl` says. With `translate_off` the text between a comment such as `synthesis translate_off` and the one that ends it is not read, in the six formats of the knob. `astli` has no such option, so the text is replaced by spaces before `astli` reads it. It returns:

| Part of `Elaborated` | Meaning |
| --- | --- |
| `ir` | The Word IR, not verified yet |
| `tops` | The Word modules of the tops, in the order of the request |
| `parameter_sets` | Each module that is not the first of its definition, with the name of that definition |
| `findings` | The warnings of `astli`, and what the lowering says: `undriven` for bits that nothing drives, `ignored` for what has no effect, `translate-off` for each skipped region |
| `unused` | A warning for each entry of `black_boxes` that names no module of the design |
| `pads` | A note for each port that is on a pad wire and declared with another direction than `inout` (`RTL0279`) |

It returns a `Failure` when there is no result:

| `Failure` | Meaning |
| --- | --- |
| `Request` | A top or a parameter is not there, or a source is VHDL. |
| `Sources` | The sources have errors; every finding of `astli` is in it. A region to skip with no end (`unclosed-translate-off`) comes alone, before `astli` reads anything. |
| `Cells` | Modules stand for no library cell or do not fit it, or an instantiated module with an output has nothing in it; every such module that the step finds is in it. |
| `Unsupported` | The design uses constructs that have no form; every use is in it, with its file and byte range. |
| `Pads` | Logic is on a pad wire, a port is on one in part, or two pads are on one; every module with such an error is in it, but not the modules above it. |
| `Word` | The Word IR refuses an op, for example a word over its size limit. |

The command `elaborate` uses the crate when the knob `frontend.sv_reader` is `astli`; by default SystemVerilog designs are read through `craft-slang` and `craft-frontend`. `Cells`, `Pads`, `unused` and `pads` are diagnostics with the codes of `craft-frontend`. The rest has no codes: `elaborate` reports a finding as `RTL0438`, `RTL0439` or `RTL0440` by its severity, an unsupported construct as `RTL0441` and a request that does not fit the sources as `RTL0442`.

## How it maps a design

| `astli` | Word IR |
| --- | --- |
| Module with its parameter values | One module, callees first. The first of a definition has its name, the others get a suffix |
| Port | One port for each element of an unpacked array and each member of an unpacked struct, named as by [craft-frontend](/crates/craft-frontend/) |
| `inout` port, and any port on a pad wire | `inout` port with entries of the attach list, no value |
| Register, latch | `reg`, `latch` with the name of its bits; a clock or reset of the other edge is inverted |
| Latch that nothing reads, such as a variable that a process reads only after it writes it | Nothing |
| Interface port of the top | The ports of its modport, `bus.valid`, with the parameters of the interface at their defaults |
| Asynchronous reset | `reg` with a constant reset value; an undefined bit of it is 0, with a finding |
| Array of instances | One instance for each element, `name[i]` |
| Selection with one arm (`if`, `?:`) | `mux` |
| Selection with several arms (`case`, `unique if`, `priority if`) | `onehot_mux` when the constants that the arms test show that no two hold together, or the source says it with `unique` or `unique0`, with a last entry for the paths where none holds. Where two arms of a `unique` hold, the value is undefined. In any other case a chain of `mux`, the first arm outermost |
| Row of a value at an index | `array_get`; `shiftx` for a part that is not one row |
| Value with a row or a part of a row replaced | `array_inject`; for a part of a row, of the row that `array_get` reads with the part in it |
| Value with another part replaced at an index | A mask and the part, both shifted |
| Concatenation with zeros on top, or with copies of the top bit | `zext`, `sext` |
| Bits that nothing drives | `undef`, with a finding |

An op whose constant operands decide it is replaced by its value, with the rules that the lowering of the exchange uses.

## Library cells

An instance is an instance of a library cell in three cases:

| Module of the instance | Cell |
| --- | --- |
| An entry of `black_boxes` names it, whatever its body is | The cell of the entry that has its parameter values (`RTL0266`, `RTL0268`, `RTL0269`, `RTL0270`) |
| `extern module` (IEEE 1800-2023, 23.5) with no body anywhere | The cell of its name; it is an error when there is none (`RTL0444`) or when the instance gives it parameters (`RTL0445`), because the cell has none |
| No source declares it | The cell of its name |

`astli` checks the connections of the third case like those of any other module: it reads one `extern module` for each cell that the sources name and do not declare, which the crate writes from the pins of the library. The pins `p[0]` to `p[n]` are one port `p`. The pins of a library have no order, so a connection by position to such a cell is unsupported.

The rule from ports to pins and the errors of a port that does not fit (`RTL0267`, `RTL0271`) are those of the lowering of the exchange, in `craft_frontend::cells` ([RTL lowering](/design/frontend-and-synthesis/rtl-lowering/)). What is behind a cell is not lowered, and its hardware is not checked: a model of a memory may have what no hardware has. It still has to parse, and its names and types have to be right.

An entry gives parameter values as slang prints them, and the crate writes the values of `astli` in that form to compare them. The value of a type parameter is in the form of `astli`, so name such a parameter in `ignore`.

An instantiated module with an output and nothing in it is an error (`RTL0278`).

## Pad wires

An `inout` port is a pad wire. It goes to the `inout` pins of instances, and no logic of the design reads or drives it. The rules, their codes (`RTL0202`, `RTL0272` to `RTL0274`, `RTL0279`, `RTL0280`, `RTL0282`, `RTL0283`) and the attach list are those of the lowering of the exchange, in `craft_frontend::pads` ([RTL lowering](/design/frontend-and-synthesis/rtl-lowering/)): a port declared with another direction whose net is on an `inout` pin is an `inout` port too, and an assignment with no logic on either side joins wires.

`astli` gives an assignment and a connection by the bits that they join, so three cases are read that the lowering of the exchange refuses: an assignment that drops the top bits of its right side joins the bits that are left, a replication `{2{p}}` joins each copy, and an output pin of a cell can be on a concatenation of pad wires.

## What is unsupported

- tri-state drivers, also in a pad cell that has a body, and a net with two drivers, unless both give it the same constant
- a signal of an interface port with no modport, and `ref` ports
- an instance of a module that is neither declared nor a library cell
- an asynchronous reset to a value that is no constant. An input of the module is one when every instance in the design gives it the same constant.
- names that reach into another module, and streaming concatenations as targets
- a variable of a block that is read before it is written
- VHDL

The initial value of a variable, or of its struct members, drives the bits that nothing writes. It has no effect on the bits that are written, and attributes, `keep` included, have none either; each is a finding.

An input port that is a variable (`input var`) and that nothing is connected to reads the default value of its type: 0 for two-state bits, and the initial value of a struct member that has one. It is a finding, which `elaborate` gives as `RTL0284`. Its four-state bits, and an open port that is a net, are undefined, with a warning.

Design page: [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/).
