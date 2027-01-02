---
title: craft-downto
description: The VHDL library downto, linked in-process.
---

Layer 2. It depends on `craft-frontend` of the same layer, for the rules that the readers share: library cells, pads and the merge of three-state drivers.

`craft-downto` links the VHDL library `downto` and runs it on VHDL-2008 sources for one top entity.

- `elaborate` returns the library, entity and architecture of the top unit, its ports with their modes, and the warnings and notes (`Top`).
- `word` returns the whole design as Word IR (`Elaborated`), with the findings of `downto`, the notes of the lowering and the number of regions that `translate_off` skipped.

The top is an entity or a configuration. Both take its library, or `None` for the only library of the sources that has one of this name.

Both take `Options`:

| Option | Default | Meaning |
| --- | --- | --- |
| `std` | `Vhdl2008` | The language standard, the `VhdlStd` of [craft-frontend](/crates/craft-frontend/). `downto` reads only VHDL-2008, so `Vhdl1993` and `Vhdl2019` give a `Request` failure that names it. |
| `relaxed` | on | Accept the forms outside the text of the standard that `downto` lists as its deviations (`DT0900` and up), some with a warning. When it is off, which is the strict mode of `downto`, each is an error. |
| `translate_off` | off | Skip the regions between two comment directives. |
| `generics` | none | Values of generic constants of the top entity, by name without case. A value of a scalar type is a literal as the attribute `value` reads it (IEEE 1076-2008, 16.2.2); one of a string or bit vector is its characters without quotes. |
| `library` | none | The library cells, the entries of `black_boxes` and where each comes from, the `Library` of [craft-frontend](/crates/craft-frontend/). Only `word` reads it. |

A region is the text from `-- synthesis translate_off` to `-- synthesis translate_on`. The first word is `synthesis`, `synopsys` or `pragma`, and the second is `translate_off` or `synthesis_off`, in any case; the directive that ends a region has the same first word, and `_on`. With `translate_off` on:

- The region has spaces in the place of its text, so every line, column and byte offset stays as it is.
- Any other directive in a region is skipped text: a second start does not nest.
- A start without its end, or an end without a start, is refused as `Unsupported` at the directive.
- The words in a string literal or inside a longer comment are no directive. A block comment such as `/* pragma translate_off */` starts no region, and `word` refuses it.

Both return a `Failure` when there is no result:

| `Failure` | Meaning |
| --- | --- |
| `Request` | The top does not fit the request, or the language standard is not VHDL-2008. No library has the top, or several have it and none is given; the message lists them. A value of a generic is given twice, names no generic of the top entity, or does not fit its type. |
| `Size` | A source has more bytes than 32 bits can count, or there are more than about four billion sources. |
| `Sources` | The sources have errors; every diagnostic of `downto` is in it. So it is when the top is declared twice, and when its entity has no architecture; the place is then the name of the entity. |
| `Unsupported` | The design uses constructs that are not mapped; every use is in it, with its file and byte range. `elaborate` gives it only for a port of mode `linkage` of the top unit and for a directive without its other half. |
| `Cells` | A component or an entity stands for a library cell that is not there or that it does not fit; the diagnostics of `craft_frontend::cells` are in it. Only `word` gives it. |
| `Pads` | Logic is on a pad wire, a port is on one in a part, or an assignment joins two pads; the diagnostics of `craft_frontend::pads` are in it. Only `word` gives it. |
| `Word` | The Word IR refuses an op, for example one that is too wide; its diagnostic is in it. Only `word` gives it. |
| `Internal` | A fault of `downto` or of this crate: a panic, whose text is in it, or a part of the design without a result and without a reason. Or the system gave no thread to run on. |

`word` returns it with the warnings of `downto` beside it (`Refused`), such as a limit that left a value unknown, and with the errors of the library cells (`Refused::cells`) beside an `Unsupported`. The errors of `Pads` are not beside another failure: a refused instance leaves its pins out of the wires, so such an error can come from that alone. A warning that only repeats an `Unsupported` use is not in them, and those of `Sources` are in the `Failure`. `Refused::skipped` counts the regions that `translate_off` skipped, since a name that is not declared can be from one.

Both run on a thread of their own with a stack of 256 MiB, so they need no deep stack of the caller, and a panic in them does not reach the caller. The panic hook of the process still runs. `downto` limits the nesting of expressions and statements, and the crate sets the limit of nested types and package instances to 4096 levels, which fit this stack. A deeper one has the warning `DT0408` and no value. There is no limit on the work of a call as a whole.

`elaborate` of a design of VHDL alone uses the crate, through the module `downto` of `sc-cmd-synth`. The VHDL of a mixed design is read through `craft-ghdl` and `craft-frontend`. The crate has no codes.

## What `word` maps

`word` starts from the word stage of `downto`, in which each part of a signal has one item that drives it: an assignment, a register, a latch or a three-state driver. Variables, loops, conditions and calls of user subprograms are gone there; the value of an item is one expression.

| VHDL | Word IR |
| --- | --- |
| Design entity with its generics | One module with the name of the entity, after those it instantiates. An entity with several generic values has one module for each: the first in the order of elaboration has its name, and the others are copies of it, named by `craft_core::copy_name`. `Elaborated::parameter_sets` has the pairs of these names and the first one |
| Entity with several architectures, where neither the instance nor a configuration names one | The last one in the order of the sources, which is the order of analysis (IEEE 1076-2008, 7.3.3). A note names it, once for each entity. `elaborate` has no notes; `Top::architecture` is the one of the top |
| Instance of a design entity | `inst` of its module. Blocks and generate statements put a prefix on its name (below) |
| Instance of a component without a design entity | `inst` of a library cell (below) |
| Port map | Each association drives the port or the actual, in parts and through conversions of types and of `std_logic_1164` and `numeric_std`. An open input has the default value of its port. An expression as an actual is a signal without a name |
| Block with ports | No op: a port is a signal of the same module |
| Port of mode `in`; `out` or `buffer`; `inout` | `input`; `output`; `inout` (below) |
| Port of a record or of an array of vectors | One port for each packed part, with `.field` and `[index]` in the name |
| Signal | No op: a read gives the value of what drives it, and its initial value has no effect (note). Bits that nothing drives keep the initial value, and are undefined without one (note) |
| Assignment with `'Z'` in some branches | `tristate` with the condition of the other branches, one for each part with a condition of its own. A driver with `'Z'` alone in each branch is never on |
| Signal with several drivers | One value from all of them (below) |
| Guarded assignment | To a signal of kind `bus` a `tristate` with the guard; to a signal without a kind a `latch` |
| Types | Flat bits (below). A null array has none. In an array of bits the element on the left is the highest; in any other array it is the lowest, as is the first element of a record |
| Process or assignment without a clock | Expressions: `if` is a `mux`; a `case` with several alternatives is a `onehot_mux` |
| Process with a clock | `reg`, with `not` on the clock for a falling edge. An enable is a `mux` with the value of the register; a synchronous reset is a `mux` of the data |
| Asynchronous set and reset | `rst async` with the constant value. The bits that other branches set are registers of their own |
| Level without an assignment on every path | `latch`. Where the data keeps bits, as after an assignment at an index that is not static, one latch for each group of bits that the assignments write together, open only when they are written. A slice whose start is not static has a latch for each of its elements, so one for each bit of a vector and not for each byte, also with a start such as `8 * a` |
| Variable of a process without a clock that is read first and then assigned on every path | No op: its value once the process has run again for the same signals until nothing changes (below) |
| Variable that is read before it is assigned, and keeps its value on a path or behind a clock | `reg` or `latch` with the name `p<N>$<variable>`, where N is the number of process statements before its process in the order of elaboration |
| Array in a register | `reg` of an array type; a write at an index that is not static is `array_inject`, and with an index outside the array it changes nothing. A record with an array in it is a register for each element |
| Index that is not static | `array_get`, or a shift for an element of a vector |
| Slice whose bounds depend on values and whose width does not, such as `a(i + 7 downto i)` | `shiftx` from the lowest bit of the slice |
| Assignment to such a slice | Two `shl` from the lowest bit of the slice, one of the value and one of a mask, which says which bits of the old value go |
| Predefined operators, `std_logic_1164`, `numeric_std`, `numeric_bit` | Ops, with the meaning of the package body |
| Attribute `keep` of a signal or variable | The flag `keep` on each register and latch that holds a part of it, also when nothing reads it. Where no register or latch of the module holds a part, it has no effect there (note). What a package, a subprogram or a protected type declares has no register or latch: one note for each name |

| Type | Bits |
| --- | --- |
| `std_ulogic` | One: `'0'` and `'L'` are 0, `'1'` and `'H'` are 1, and a metavalue has the meaning below |
| `bit`, `boolean` | One |
| Integer types | The least width that holds the range, with a sign bit when a value is negative |
| Other enumeration types | The position number in the least width that holds them all (note) |
| Arrays and records | Those of the elements |

The width of a slice is static when its bounds are sums with the same terms: `+`, `-`, and `*` by a static number, in any order. A part that both bounds have can be of any length. What is left of them can have fewer than 1024 operations. An element outside the array is an error in VHDL (IEEE 1076-2008, 8.5), so its bits are undefined. The slice of an assignment has as many elements as its value (10.5.2.2, 10.6.2.2), so its bounds can be any expressions. One that leaves the array writes nothing outside it: no other word of a memory and no other field of a record.

An op has the place of its expression in the sources of the caller. An expression in a bundled package has that of the call.

In `if e = '1' then q(a) <= d; end if;` the index `a` opens the latch of an element and does not choose its data: each element has `d`, so the data does not change at the moment when `a` closes the latch. The same is true of a slice whose start is the same number of elements past a multiple of its length for every value, such as `q(8 * a + 7 downto 8 * a)`. With any other start, as in `q(a + 7 downto a)`, the start that closes the latch also says which bit of the value a bit gets, and so does a condition that chooses between two values for one bit. There the data changes with the enable, as the source says, and the latch is right only if the enable closes first.

In `process (all)`, `q <= v; v := a;` gives `q` the value that `a` had in the run before. The logic has the value that the process settles to, here `a`, so a simulation of the source can differ until the process runs again, and a register that stores `q` can keep the difference. Each such variable has one warning of `downto` (`DT0922`) at its first read, with the place of its first assignment. It is an error when `relaxed` is off. A process that does not settle, such as one that counts in a variable, is refused (`DT0714`).

A static metavalue has the meaning that IEEE 1076-2008, 16.8.2.4 gives it:

- `=` with one is false and `/=` is true, whatever the other elements are. The comparison has a note (`NoteKind::Comparison`).
- An order, a logical, arithmetic or shift operation of one and a value that is not static is refused.
- A choice with one never occurs.
- Concatenations, conversions, slices, `resize` and static shifts keep it.
- Assigned to a signal it is an undefined value, but for `'Z'`, which turns the driver off. A `'Z'` that gets to a signal in another way, such as through an index that is not static, a register or `to_x01z`, is refused.
- `to_x01` and its kind give `'X'` for one; `to_x01z` keeps `'Z'` and `to_ux01` keeps `'U'`. `to_integer` gives 0 for a vector with one (note). In a static expression `downto` gives the 0 before the lowering, without a note.
- In `?=`, `?/=`, `std_match` and a choice of `case?` a `'-'` matches any value.

A metavalue that the hardware chooses has the same meaning. It comes from a table at an index that is not static, such as `k(n)` of `("1-", "00")`, from a slice of it with moving bounds, from a function with several returns, or from a variable that has one in some branches, as after `v := (others => '-'); case s is when "00" => v := a; when others => null; end case;`. Assigned to a signal it is an undefined bit (16.8.2.4.9). In a variable it is not free: it stays a metavalue for the operations that read the variable. Where an operation looks at it, `word` adds the logic that says for each bit whether it is a metavalue now:

- `=` is false and `/=` is true while one is chosen, as an order of `numeric_std` is false and `to_integer` is 0.
- In `std_match`, `?=` and `?/=` a chosen `'-'` matches any value. In `std_match` each other metavalue matches only a `'-'`.
- `is_x` and `??` have their value for each element of the table. A plain `case` takes `others`.
- A selector of `case?` with a `'-'` is an error (10.9), so which alternative it takes is free. With another metavalue only a choice with `'-'` at that place matches.
- A logical operation keeps a metavalue that the other operand does not decide. An arithmetic one gives `'X'` in every element. `/` of `numeric_std` by an integer that the vector cannot hold gives zeros, whatever the vector has.

An operation on null arrays has the value that the standard or the package body gives: a reduction (9.2.2), an order (9.2.3), and in `numeric_std` a null result, false for a relation and true for `/=`.

A static `'L'` or `'H'` is a value of its own for `=`, and 0 or 1 in every operation that computes. A value that the hardware chooses, such as `'H'` in one branch of an `if` and `'1'` in the other, has the bits 0 and 1 only. So has a signal with a weak initial value that nothing drives. A comparison of such a value with `'L'` or `'H'` is refused, unless another element decides it, also where every branch gives the same constant of `'0'`, `'1'`, `'L'` and `'H'`.

A division by a constant 0 has an undefined result (note). The wait before the first run of a process has no effect (note).

A register or latch starts unknown, so a given initial value of one has no effect (note). One that no path assigns keeps its initial value and is a constant. A metavalue as an asynchronous value is 0 (note). A clock that the design drives has a note: simulation orders it after the signal that it is made from, by delta cycles, and the logic does not.

The name of a register or latch lists the declared bits that it holds, with the labels of the blocks around the declaration before it, each followed by `$`: `gen_0$q[7:0]`. The blocks of a `for` generate statement `gen` are `gen_0`, `gen_1` and so on in the order of its range. The name of an instance is its label with those of the blocks around it. A label can read as another block or as the number of a process, such as a block `gen_0` beside the first block of a generate statement `gen`. Of several with one name the first keeps it, and each other one is a copy: `gen_0$q_1[7:0]`. Registers and latches come first, then the instances, each in the order of elaboration.

In the order of elaboration the processes of a block, with their variables, come before the blocks in it, wherever they are in the text.

### Signals with several drivers

A bit of a signal has the resolved value of its drivers, which are the assignments and the port maps that drive it (IEEE 1076-2008, 4.6, and the resolution table of `std_logic_1164` in 16.7). The Word IR has one value for a bit, so the drivers are made one, for the bits that the same drivers drive and for each packed part of a record or array:

| Drivers | Value |
| --- | --- |
| Three-state drivers | One `tristate`, made by `craft_frontend::tri_merge` as for the other readers: on when one of them is on, with the data of the one that is. A bit in which two enabled drivers differ is a free value, as the `'X'` of the table (note) |
| A driver that is never on | It is left out. A signal with only such drivers is a `tristate` that is off, and a read of it gives an undefined value |
| Drivers that are always on with the same value | That value (note). It is the same when it is made of the same bits of signals, or is the same constant |
| A driver that is always on beside one with another value or beside a three-state driver | Refused, with both places |
| One of several drivers that can be `'L'` or `'H'` | Refused at that driver, with the place of the weak value, since the Word IR has no strength. This is the pull of an open-drain bus |

A signal that is assigned to another one as it is keeps its `'Z'`, also through parts, choices, shifts, rotations and the ports of instances. So a bus that is assigned to a driver of another bus is a driver of that one, and the data of one of several drivers can not be a bus that is off: then the driver is refused. A weak value moves the same way, and a register or latch that stores one is weak too.

An operation that gives `'0'`, `'1'` or `'X'` for every operand is a driver of its own, which is always on and never weak: a logical or arithmetic operation, a conversion to a number or to `bit`, and `to_x01`, `to_ux01` and `to_01`, also in a port map. `to_x01z` keeps a `'Z'` and makes a weak value a strong one.

The word of a bus that is off is a free value. So one that goes on to a signal with no other driver, or that a register or latch stores, gives a free value where VHDL has `'Z'`. The hardware has no answer to the question whether it is off: `is_x` and a `case` with a choice of `'Z'` take the bus as driven, and have a note when it can be off (`NoteKind::Comparison`). A `'Z'` of a table is no such one: `is_x` has its value, as for each other metavalue that the hardware chooses.

A module that another one instantiates has one more output `<port>#en` for each output that a three-state driver drives, after its declared outputs. It is the enable, and an instance of the module can be one of several drivers through it. An output whose parts have several enables, or whose data can be `'Z'`, has none. An instance with such an output is refused where the signal has another driver.

### Pads

A pad wire has no value: it joins `inout` ports to the `inout` pins of instances, as entries of the attach list of the module. The rules and the errors are those of `craft_frontend::pads`, which the readers of SystemVerilog use too:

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
| Entity that an entry of `black_boxes` names | The cell of the entry, whose name is `entity` or `library.entity`. The dot always ends the library, so an extended identifier with a dot has no entry. What is in the entity is not lowered |

- A name is first looked for as `downto` gives it, and then without case when one name fits. So it is for cells, entries, generics and pins. The case of an extended identifier counts. Each entry has its own case of the names of generics; an entry that fits with equal names comes before one that fits without case.
- An entry stands for one entity. When it fits several, the run is refused with the place of each (`RTL0465`): entities of one name in several libraries, which an entry with the library tells apart, or a basic and an extended identifier with the same characters, such as `leaf` and `\leaf\`, which are two names in VHDL. An entity and a component of another name are two such names too.
- Entries whose names differ only in case, such as `Leaf` and `LEAF`, are entries of one entity. When both fit its generics and give different cells, that is `RTL0270`. An entry that gives one generic twice in two cases is `RTL0012`.
- A generic has its value as the text of a literal: `8`, `true`, `1.5`, `"0101"`, and a physical value as the number of its primary unit, such as `1000000 fs`.
- A port is the pin of its name, or the pins `p[0]` to `p[n]`; it has the type of one bit or of an array of bits. A null array has no pin.
- A component with generics and without an entry is refused, since a cell has none. So is one that has the name of a module of the design.

`Elaborated::unused` has a warning for each entry that names nothing of the design.

### What it refuses

`downto` refuses PSL as an error (`DT0108`). `word` refuses, with the construct and its place:

- a signal with several drivers of which one is always on, unless their values are the same; one of several drivers that can be `'L'` or `'H'`, has no single enable, or has data that can be `'Z'`
- guarded signals of kind `register`
- logic on a pad wire, an `inout` port of a block that is on no pad wire, ports of mode `linkage`
- registers with several clocks, with an asynchronous value that is not constant, such as an input port of the entity (a port of a block with a constant is one), and with branches that set and clear the same bit
- drivers of signals of a package, signals that an external name drives
- a user function as the conversion of a port map, an instance that `downto` does not bind
- generic types, subprograms and packages of a component or entity that stands for a library cell
- every refusal of the word stage of `downto`, with its code (`DT0700` and up) and its reason
- signals with a resolution function of the user, forced signals, the attribute `foreign`, and `keep` of anything but a signal or a variable
- a comparison of two values with the same metavalue at one place and a driven element at another, and one of a weak value with a driven element; the zeros that `resize` or a shift brings in count as driven too
- for a metavalue that the hardware chooses: a predefined order and the relations `?<` to `?>=`, `minimum` and `maximum`, `?=` where it can be another one than `'-'`, `to_x01` and its kind where they change it, a choice with a metavalue in the plain `case`, and a comparison of two values that can have the same metavalue at one place, unless the hardware chooses both and each place can have only one kind of metavalue
- a case with a choice of `'L'` or `'H'` without that of `'0'` or `'1'`
- `?=` and the other matching relations of null arrays, a null array as the selector of a `case`
- slices whose width depends on values or whose bounds are two different sums of 1024 operations or more, and an index or a slice of a slice with bounds that are not static
- `**` but for a power of two, predefined `sla` and `sra`, an integer divided by a `signed`, aggregates of arrays of several dimensions
- functions of the packages of the library `ieee` that have no mapping: `find_leftmost` and `find_rightmost`, and those of any package but `std_logic_1164`, `numeric_std` and `numeric_bit`, such as `numeric_std_unsigned` and `fixed_pkg`
- signals of a physical or floating-point type, arrays with an index of type `std_ulogic`, and values wider than 16777216 bits
- a comment that switches the text after it off, when the option `translate_off` is off, because `downto` reads that text

Design page: [RTL frontend](/design/frontend-and-synthesis/rtl-frontend/).
