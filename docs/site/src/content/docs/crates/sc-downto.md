---
title: sc-downto
description: The VHDL library downto, linked in-process.
---

Layer 2. It depends on `sc-frontend` of the same layer, whose exchange it writes.

`sc-downto` links the VHDL library `downto` and runs it on VHDL-2008 sources for one top entity.

- `elaborate` returns the library, entity and architecture of the top unit, its ports with their modes, and the warnings and notes (`Top`).
- `exchange` returns the whole design as the exchange that [sc-frontend](/crates/sc-frontend/) lowers to Word IR. It has the conventions of the GHDL worker ([sc-ghdl](/crates/sc-ghdl/)): types, names, encodings and the notes on them.
- `word` returns the whole design as Word IR, without an exchange (`Elaborated`), with the findings of `downto`, the notes of the lowering and the number of regions that `translate_off` skipped.

All take `Options`:

| Option | Default | Meaning |
| --- | --- | --- |
| `std` | `Vhdl2008` | The language standard, the `VhdlStd` of [sc-frontend](/crates/sc-frontend/). `downto` reads only VHDL-2008, so `Vhdl1993` and `Vhdl2019` give a `Request` failure that names it. |
| `relaxed` | on | Accept the forms outside the text of the standard that `downto` lists as its deviations (`DT0900` and up), some with a warning. When it is off, which is the strict mode of `downto`, each is an error. |
| `translate_off` | off | Skip the regions between two comment directives. |
| `generics` | none | Values of generic constants of the top entity, by name without case. A value of a scalar type is a literal as the attribute `value` reads it (IEEE 1076-2008, 16.2.2); one of a string or bit vector is its characters without quotes. |
| `library` | none | The library cells, the entries of `black_boxes` and where each comes from, the `Library` of [sc-frontend](/crates/sc-frontend/). Only `word` reads it. |

A region is the text from `-- synthesis translate_off` to `-- synthesis translate_on`. The first word is `synthesis`, `synopsys` or `pragma`, and the second is `translate_off` or `synthesis_off`, in any case; the directive that ends a region has the same first word, and `_on`. With `translate_off` on:

- The region has spaces in the place of its text, so every line, column and byte offset stays as it is.
- Any other directive in a region is skipped text: a second start does not nest.
- A start without its end, or an end without a start, is refused as `Unsupported` at the directive.
- The words in a string literal or inside a longer comment are no directive. A block comment such as `/* pragma translate_off */` starts no region, and `exchange` and `word` refuse it.

All return a `Failure` when there is no result:

| `Failure` | Meaning |
| --- | --- |
| `Request` | The top entity or a source does not fit the request, or the language standard is not VHDL-2008. A value of a generic is given twice, names no generic of the top entity, or does not fit its type. |
| `Sources` | The sources have errors; every diagnostic of `downto` is in it. |
| `Unsupported` | The design uses constructs that are not mapped; every use is in it, with its file and byte range. `elaborate` gives it only for a port of mode `linkage` of the top unit and for a directive without its other half. |
| `Cells` | A component or an entity stands for a library cell that is not there or that it does not fit; the diagnostics of `sc_frontend::cells` are in it. Only `word` gives it. |
| `Pads` | Logic is on a pad wire, a port is on one in a part, or an assignment joins two pads; the diagnostics of `sc_frontend::pads` are in it. Only `word` gives it. |
| `Adapter` | The exchange breaks a rule of its format, or the lowering has no result and no reason; a fault of this crate. |
| `Word` | The Word IR refuses an op, for example one that is too wide; its diagnostic is in it. Only `word` gives it. |
| `Internal` | The frontend panicked, a fault of `downto` or of this crate; the text of the panic is in it. Or the system gave no thread to run it on. |

All run on a thread of their own with a stack of 256 MiB, so they need no deep stack of the caller, and a panic in them does not reach the caller. The panic hook of the process still runs. `downto` limits the nesting of expressions and statements, and the crate sets the limit of nested types and package instances to 4096 levels, which fit this stack. A deeper one has the warning `DT0408` and no value. There is no limit on the work of a call as a whole.

No command uses the crate. VHDL designs are read through `sc-ghdl` and `sc-frontend`. It has no codes.

## What `exchange` maps

| VHDL | Exchange |
| --- | --- |
| Design entity with its generics | One module, in post-order, with the values of its generics as parameters |
| Port of mode `in`, `out`, `inout` | `in` wire, `out` variable, `in_out` tri |
| Port of mode `buffer` | As `out`: the design entity drives it and both sides read it (IEEE 1076-2008, 6.5.2) |
| `std_ulogic` | One four-state bit: `0` and `L` are 0, `1` and `H` are 1, `Z` is z, the others are x |
| `bit`, `boolean` | One two-state bit |
| One-dimensional array of these | One packed vector with the declared range; signed for `signed` |
| Integer and other enumeration types | The least width that holds the range; an enumeration by position number, with a note |
| Other arrays, records | Unpacked arrays and structs |
| Constants | Their values, where they are read |
| Signals | Variables, with their explicit initial values |
| Block and generate statements | A prefix `label$` on the names of their signals and instances; a `for` generate statement gives `label_0$`, `label_1$` and so on in the order of its range |
| Instance of a design entity | Instance of its module |
| Instance of a component without a design entity | Library cell with the names of the ports of the component |
| Simple concurrent signal assignment | Continuous assignment |
| Conditional and selected assignment | Combinational procedure with an `if` chain or a `case` |
| Predefined operators, `std_logic_1164`, `numeric_std`, `numeric_bit` | Operators of the exchange |

A `case` without `others` has its last alternative as the default, since the choices cover every value. An alternative that only a metavalue such as `'X'` chooses is left out.

An operator of an IEEE package gives what the body of the package computes, with the same length and index range. An operand that an operator reads more than once is put on a net `$op0`, `$op1` and so on, unless it is a name or a part of one.

The bits of the exchange have no `'-'`, `'L'` or `'H'`, so `exchange` follows the constant elements of each expression:

- The predefined `=` and `/=` compare the values of the type, so `'-'` equals only `'-'`. The relations of the numeric packages are false with a metavalue in an operand, and `/=` is true.
- In `?=`, `?/=` and `std_match` a `'-'` matches any value, on either side.
- A comparison that depends on an element that is not known to be a metavalue is refused.
- Shifts, rotations by a static number, `resize` and concatenations keep the elements, so an `'H'` stays an `'H'`. After a shift by a number that is not static every element is unknown when the operand has a metavalue or a weak value.
- A signal or port carries only 0, 1, x and z. A `'-'` that is assigned to a signal is an x for each reader of the signal, and an `'H'` is a 1.

Delays, concurrent assertions and attributes other than `keep` have no effect on the logic. Each use is a construct record that the lowering reports as ignored.

## What is unsupported

`downto` marks the attributes of a design as incomplete, so the attribute `keep` is found in the syntax tree. PSL is an error of `downto` (`DT0108`). A directive such as `synthesis translate_off` in a comment is refused too when the option `translate_off` is off, because `downto` reads the text after it.

`exchange` does not map these:

- process statements, concurrent procedure calls, calls of user subprograms, and port maps in parts or with a conversion of the port
- ports of mode `linkage`, which have no direction in the standard, each refused at its declaration, also in a component or a block; `inout` ports with an actual of another type; `inout` ports of a block
- generics of a component without a design entity, and such a component with the name of a design entity of the design
- guarded blocks and signals, postponed assignments, waveforms of several elements or `null`
- shared variables, files, signals of packages, external names, resolution functions other than that of `std_logic`
- floating-point, physical, access, file and protected types, null arrays as signals, arrays with an index of type `std_ulogic`, vectors wider than 16777216 bits
- slices and rotations that are not static, shifts by a number that is not static and can be negative, `mod` with an operand that can be negative, an integer divided by a `signed`, `**`, predefined `sla` and `sra`
- comparisons with `'L'` and `'H'`, or with an element that can be a metavalue, such as one of `a and "1-11"`; matching with a value other than `'0'`, `'1'` and `'-'`; a `case` selector with a constant metavalue
- an index or slice of a function result whose index range depends on values, such as `shift_right(a, n)(1)` for a `signed` operand that is not `n - 1 downto 0`
- concatenation of composite elements, aggregates with slices as elements, aggregate targets of composite elements
- packages other than those of the table
- expressions nested deeper than 256 levels and modules for which more than 4194304 expressions are made

The lowering refuses two uses that `exchange` maps: a concurrent assignment to an element at a computed index (`RTL0229`), and `'Z'` in a conditional or selected assignment (`RTL0201`), since a procedure is no tri-state driver.

## What `word` maps

`word` starts from the word stage of `downto`, in which each part of a signal has one item that drives it: an assignment, a register, a latch or a three-state driver. Variables, loops, conditions and calls of user subprograms are gone there; the value of an item is one expression.

| VHDL | Word IR |
| --- | --- |
| Design entity with its generics | One module with the name of the entity, after those it instantiates. An entity with several generic values has one module for each: the first in the order of elaboration has its name, and the others are copies of it, named by `sc_core::copy_name`. `Elaborated::parameter_sets` has the pairs of these names and the first one |
| Instance of a design entity | `inst` of its module. Blocks and generate statements put a prefix on its name, as in `exchange` |
| Instance of a component without a design entity | `inst` of a library cell (below) |
| Port map | Each association drives the port or the actual, in parts and through conversions of types and of `std_logic_1164` and `numeric_std`. An open input has the default value of its port. An expression as an actual is a signal without a name |
| Block with ports | No op: a port is a signal of the same module |
| Port of mode `in`; `out` or `buffer`; `inout` | `input`; `output`; `inout` (below) |
| Port of a record or of an array of vectors | One port for each packed part, with `.field` and `[index]` in the name |
| Signal | No op: a read gives the value of what drives it, and its initial value has no effect (note). Bits that nothing drives keep the initial value, and are undefined without one (note) |
| Assignment with `'Z'` in some branches | `tristate` with the condition of the other branches, one for each part with a condition of its own. A driver with `'Z'` alone in each branch is never on |
| Signal with several drivers | One value from all of them (below) |
| Guarded assignment | To a signal of kind `bus` a `tristate` with the guard; to a signal without a kind a `latch` |
| Types | Flat bits with the widths of `exchange`. A null array has none. In an array of bits the element on the left is the highest; in any other array it is the lowest, as is the first element of a record |
| Process or assignment without a clock | Expressions: `if` is a `mux`; a `case` with several alternatives is a `onehot_mux` |
| Process with a clock | `reg`, with `not` on the clock for a falling edge. An enable is a `mux` with the value of the register; a synchronous reset is a `mux` of the data |
| Asynchronous set and reset | `rst async` with the constant value. The bits that other branches set are registers of their own |
| Level without an assignment on every path | `latch` |
| Variable that is read before it is assigned | `reg` or `latch` with the name `p<N>$<variable>`, where N is the number of process statements before its process in the order of elaboration |
| Array in a register | `reg` of an array type; a write at an index that is not static is `array_inject`, and with an index outside the array it changes nothing. A record with an array in it is a register for each element |
| Index that is not static | `array_get`, or a shift for an element of a vector |
| Slice whose bounds depend on values and whose width does not, such as `a(i + 7 downto i)` | `shiftx` from the lowest bit of the slice |
| Predefined operators, `std_logic_1164`, `numeric_std`, `numeric_bit` | Ops, with the meaning of the package body |
| Attribute `keep` of a signal or variable | The flag `keep` on each register and latch that holds a part of it, also when nothing reads it. Where no register or latch of the module holds a part, it has no effect there (note). What a package, a subprogram or a protected type declares has no register or latch: one note for each name |

The width of a slice is static when its bounds are sums with the same terms: `+`, `-`, and `*` by a static number, in any order. A part that both bounds have can be of any length. What is left of them can have fewer than 1024 operations. An element outside the array is an error in VHDL (IEEE 1076-2008, 8.5), so its bits are undefined.

An op has the place of its expression in the sources of the caller. An expression in a bundled package has that of the call.

A static metavalue has the meaning that IEEE 1076-2008, 16.8.2.4 gives it:

- `=` with one is false and `/=` is true, whatever the other elements are. The comparison has a note (`NoteKind::Comparison`).
- An order, a logical, arithmetic or shift operation of one and a value that is not static is refused.
- A choice with one never occurs.
- Concatenations, conversions, slices, `resize` and static shifts keep it.
- Assigned to a signal it is an undefined value, but for `'Z'`, which turns the driver off. A `'Z'` that gets to a signal in another way, such as through an index that is not static, a register or `to_x01z`, is refused.
- `to_x01` and its kind give `'X'` for one; `to_x01z` keeps `'Z'` and `to_ux01` keeps `'U'`. `to_integer` gives 0 for a vector with one (note).
- In `?=`, `?/=`, `std_match` and `case?` a `'-'` matches any value.

An operation on null arrays has the value that the standard or the package body gives: a reduction (9.2.2), an order (9.2.3), and in `numeric_std` a null result, false for a relation and true for `/=`.

A static `'L'` or `'H'` is a value of its own for `=`, and 0 or 1 in every operation that computes. A value that the hardware chooses, such as `'H'` in one branch of an `if` and `'1'` in the other, has the bits 0 and 1 only. So has a signal with a weak initial value that nothing drives. A comparison of such a value with `'L'` or `'H'` is refused, unless another element decides it, also where every branch gives the same constant of `'0'`, `'1'`, `'L'` and `'H'`.

A division by a constant 0 has an undefined result (note). The wait before the first run of a process has no effect (note).

A register or latch starts unknown, so a given initial value of one has no effect (note). One that no path assigns keeps its initial value and is a constant. A metavalue as an asynchronous value is 0 (note). A clock that the design drives has a note: simulation orders it after the signal that it is made from, by delta cycles, and the logic does not.

The name of a register or latch lists the declared bits that it holds, with the labels of the blocks around the declaration before it, as `exchange` names them: `gen_0$q[7:0]`. The name of an instance is its label with those of the blocks around it. A label can read as another block or as the number of a process, such as a block `gen_0` beside the first block of a generate statement `gen`. Of several with one name the first keeps it, and each other one is a copy: `gen_0$q_1[7:0]`. Registers and latches come first, then the instances, each in the order of elaboration.

In the order of elaboration the processes of a block, with their variables, come before the blocks in it, wherever they are in the text.

### Signals with several drivers

A bit of a signal has the resolved value of its drivers, which are the assignments and the port maps that drive it (IEEE 1076-2008, 4.6, and the resolution table of `std_logic_1164` in 16.7). The Word IR has one value for a bit, so the drivers are made one, for the bits that the same drivers drive and for each packed part of a record or array:

| Drivers | Value |
| --- | --- |
| Three-state drivers | One `tristate`, made by `sc_frontend::tri_merge` as for the other readers: on when one of them is on, with the data of the one that is. A bit in which two enabled drivers differ is a free value, as the `'X'` of the table (note) |
| A driver that is never on | It is left out. A signal with only such drivers is a `tristate` that is off, and a read of it gives an undefined value |
| Drivers that are always on with the same value | That value (note). It is the same when it is made of the same bits of signals, or is the same constant |
| A driver that is always on beside one with another value or beside a three-state driver | Refused, with both places |
| One of several drivers that can be `'L'` or `'H'` | Refused at that driver, with the place of the weak value, since the Word IR has no strength. This is the pull of an open-drain bus |

A signal that is assigned to another one as it is keeps its `'Z'`, also through parts, choices, shifts, rotations and the ports of instances. So a bus that is assigned to a driver of another bus is a driver of that one, and the data of one of several drivers can not be a bus that is off: then the driver is refused. A weak value moves the same way, and a register or latch that stores one is weak too.

An operation that gives `'0'`, `'1'` or `'X'` for every operand is a driver of its own, which is always on and never weak: a logical or arithmetic operation, a conversion to a number or to `bit`, and `to_x01`, `to_ux01` and `to_01`, also in a port map. `to_x01z` keeps a `'Z'` and makes a weak value a strong one.

The word of a bus that is off is a free value. So one that goes on to a signal with no other driver, or that a register or latch stores, gives a free value where VHDL has `'Z'`. The hardware has no answer to the question whether it is off: `is_x` and a `case` with a choice of `'Z'` take the bus as driven, and have a note when it can be off (`NoteKind::Comparison`).

A module that another one instantiates has one more output `<port>#en` for each output that a three-state driver drives, after its declared outputs. It is the enable, and an instance of the module can be one of several drivers through it. An output whose parts have several enables, or whose data can be `'Z'`, has none. An instance with such an output is refused where the signal has another driver.

### Pads

A pad wire has no value: it joins `inout` ports to the `inout` pins of instances, as entries of the attach list of the module. The rules and the errors are those of `sc_frontend::pads`, which the readers of SystemVerilog use too:

- A port of mode `inout` is on a pad wire, and so is each signal and port that an assignment, a port map or a pin joins to one with no logic between: names, parts of them, concatenations that make a vector, and conversions.
- A port of mode `in`, `out` or `buffer` on a pad wire is an `inout` port of its module (note in `Elaborated::pads`). It has to be on pad wires whole.
- The pins of mode `in` and `out` of library cells can be on a wire: they load it or drive it.
- Logic that reads or drives a pad wire is refused, also a three-state driver. An `inout` port of an entity therefore goes to a pad cell.
- A record or an array of vectors has an `inout` port for each packed part. A port of a block is another name of the wire.

### Library cells

Two things stand for a library cell, by the rules and the code of the other readers ([RTL lowering](/design/frontend-and-synthesis/rtl-lowering/)):

| In the design | Cell |
| --- | --- |
| Component without a design entity | The cell of the entry of `black_boxes` that has the values of its generics, or the cell of its name when it has no generics and no entry |
| Entity that an entry of `black_boxes` names | The cell of the entry. What is in the entity is not lowered |

- A name is first looked for as `downto` gives it, and then without case when one name fits. So it is for cells, entries, generics and pins. The case of an extended identifier counts. Each entry has its own case of the names of generics; an entry that fits with equal names comes before one that fits without case.
- A generic has its value as the text of a literal: `8`, `true`, `1.5`, `"0101"`, and a physical value as the number of its primary unit, such as `1000000 fs`.
- A port is the pin of its name, or the pins `p[0]` to `p[n]`; it has the type of one bit or of an array of bits. A null array has no pin.
- A component with generics and without an entry is refused, since a cell has none. So is one that has the name of a module of the design.

`Elaborated::unused` has a warning for each entry that names nothing of the design.

### What it refuses

`word` refuses, with the construct and its place:

- a signal with several drivers of which one is always on, unless their values are the same; one of several drivers that can be `'L'` or `'H'`, has no single enable, or has data that can be `'Z'`
- guarded signals of kind `register`
- logic on a pad wire, an `inout` port of a block that is on no pad wire, ports of mode `linkage`
- registers with several clocks, with an asynchronous value that is not constant, such as an input port of the entity (a port of a block with a constant is one), and with branches that set and clear the same bit
- latches that keep a part of their value while they are open, as after an assignment at an index that is not static
- drivers of signals of a package, signals that an external name drives
- a user function as the conversion of a port map, an instance that `downto` does not bind
- generic types, subprograms and packages of a component or entity that stands for a library cell
- every refusal of the word stage of `downto`, with its code (`DT0700` and up) and its reason
- signals with a resolution function of the user, forced signals, the attribute `foreign`, and `keep` of anything but a signal or a variable
- a comparison of two values with the same metavalue at one place and a driven element at another, and one of a weak value with a driven element; the zeros that `resize` or a shift brings in count as driven too
- a case with a choice of `'L'` or `'H'` without that of `'0'` or `'1'`
- `?=` and the other matching relations of null arrays, a null array as the selector of a `case`
- slices whose width depends on values or whose bounds are two different sums of 1024 operations or more, an index or a slice of a slice with bounds that are not static, and assignments to such a slice
- `**` but for a power of two, predefined `sla` and `sra`, an integer divided by a `signed`, aggregates of arrays of several dimensions
- the types that `exchange` refuses

Design page: [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/).
