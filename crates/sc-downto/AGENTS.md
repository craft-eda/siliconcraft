# sc-downto

## Purpose

Layer 2, see `xtask/layers.toml`; same-layer exceptions: `sc-frontend`, for the rules that the readers share (`cells`, `pads`, `tri_merge`), and `sc-astli` in tests only, for the same design in both languages. Links the VHDL library `downto` in-process and runs it for one top entity. `elaborate()` returns the names of the top unit and its ports with their modes (`Top`, `Port`), from the `design` stage. `word()` returns the design as Word IR, from the `word` stage (`src/lower/`). Both take `Options`: the language standard, the relaxed rules, the regions to skip (`src/regions.rs`), the generics of the top and, for `word()`, the library cells and black boxes. Both return the reason that there is no result (`Failure`). Both run in `guard::run`, on a thread of their own with a stack of 256 MiB, and a panic there is a `Failure::Internal`. No command and no other crate uses it; VHDL is read through `sc-ghdl`.

- `downto` is a git dependency pinned to a rev in the workspace `Cargo.toml`. It brings its own STD and IEEE packages as text in the binary (notice in `THIRD-PARTY-NOTICES`).
- Has no codes. A finding carries the diagnostic of `downto` with its `DT` code, and an unsupported use has its construct in words.
- Use only the public API of `downto`. A gap in it is work in `downto`, not a copy of its code here.
- Test: `./dev cargo nextest run -p sc-downto`. `differential.rs` simulates the recorded cases of `sc-frontend` beside what `word()` makes of their sources; a new case there has to be listed in it, and each difference has its clause of IEEE 1076-2008. `concurrent.rs` has values against models written by hand, `meaning.rs` each operator against constants that `downto` evaluates, and `unsupported.rs` the refusals. `machine.rs` runs a hierarchy of modules step by step; `state.rs` has steps written by hand, `sequential.rs` registers with instances beside the same without them, `clocked.rs` generated processes against an execution that `downto` computes, `slice.rs` generated slices and `tables.rs` generated tables with metavalues the same way, and `hierarchy.rs` generated hierarchies against a model of them. `buses.rs` has the forms and refusals of several drivers and `drivers.rs` generated ones against a model with the resolution table; `strengths.rs` has what each operation does with a `'Z'` or a weak value, and `mixtures.rs` generated drivers whose data goes through them, with a model that also says which ones are refused; `pads.rs` has pad wires beside the same in SystemVerilog and `wires.rs` generated ones.

| Module of `src/lower/` | Maps |
| --- | --- |
| `unit` | one unit to one module: the order of the work, ports, the place of each expression |
| `survey` | what a unit has that is refused: refusals of `downto`, attributes |
| `outside` | `keep` of what packages and subprograms declare, found in the syntax tree |
| `inst` | instances and blocks with ports: the signals of the ports, port maps as drivers, the `inst` ops |
| `cells` | components and entities that stand for a library cell, through `sc_frontend::cells` |
| `shape` | types to flat bits, values to cells, the packed parts of a port |
| `drivers` | signals with several drivers: the one value, the enables of outputs, through `sc_frontend::tri_merge` |
| `trace` | what can be `'Z'` or weak, followed back through the ops that move a value |
| `wires` | `inout` ports and what joins them, through `sc_frontend::pads` |
| `nets` | signals: drivers, placeholders, undriven bits, the one replacement in the end |
| `emit` | ops with places and constant folding, and the static elements of constants |
| `kinds` | the metavalues that each bit of a value can have, shared by the ops on one table |
| `meta` | metavalues that the hardware chooses: the logic that says where they are, and comparisons with them |
| `state` | registers, latches, variables that keep their value, and the names of their bits |
| `update` | a value with one part replaced |
| `slice` | slices with bounds that depend on values |
| `expr`, `cases` | names, constants, aggregates, conversions, `select`, `case` |
| `ops`, `packages` | predefined operators, operations of the IEEE packages |

`src/vhdl.rs` has the facts that need no Word IR: logic values, index ranges, the names of blocks, the operators by name.

## Invariants

- A public function that calls `downto` does all of it inside `guard::run`: a panic of the frontend must not reach the caller, and `downto` recurses once for each level of nested declarations. `guard::MAX_NESTING` is the limit, and the stack holds it (`deep.rs`).
- The id of a source in `downto` is its position in the slice of the caller. A place has 32 bits, so a longer source is refused first (`check_length`).
- `regions::skip` keeps the length and the line ends of a source, so a place in what `downto` read is a place in the text of the caller. The spellings of the directives are one table there, which `regions::unskipped` uses too: a directive is refused when its option is off.
- An error of `downto` is never dropped: a design with one gives `Failure::Sources` with every finding. Warnings and notes of a good design are in `Top::findings` or `Elaborated::findings`.
- Nothing is left out in silence. What is not mapped is refused, and one use fails the whole call. What has no effect on the logic has a `Note`.
- An operator of an IEEE package means what the body of the package computes, width included. `lower` does not work out the index range of its result: `downto` gives the prefix of an index or a slice a subtype that has it, and `Val::loose` refuses a part of a value without one. `meaning.rs` checks each operator, and the parts of each result, against constants that `downto` evaluates; add a case with each new operator.
- `lower` takes what `downto` refuses from the report, never from its severity: a refusal is a warning there. A refusal, an unknown that is used and an item without a form are each an `Unsupported` with construct and place. `survey` lists them before an op is made, and a part that stops says why first (`Stop`).
- `lower` builds the expressions of a unit in the order of `downto`, operands first, in one loop. Do not recurse over expressions or signals: a chain of them is as long as the source makes it (`word.rs`).
- A signal is read through `Body::read` and driven through `Hole`s. The placeholders are replaced once, in `settle`. A signal that is in a cycle with itself is cut where its parts are read, so a ripple chain through one vector is no combinational cycle.
- A port of an instance is a signal (`Net`) after those of the unit and the anonymous ones, and an association of a port map is a `Tie`, one more driver. Do not add a second way to drive or read a port: conversions, parts, several drivers and undriven bits follow the rules for assignments.
- Bits with several drivers have a placeholder for each driver and one for what they give (`Shared`), which `Body::resolve` replaces when every driver has its value. The bits are cut where the set of drivers changes, where a driver has another enable (`Body::runs`), and at each packed part. Do not merge drivers anywhere else, and do not add a rule of resolution beside `tri_merge`.
- `'Z'` and weak values are not in the bits of a value. `Trace` follows the ops that move a value, through instances by `Interface::sides`, and says what it can be. Every op kind counts as one that moves its operands unless `has_own` says that it gives a value of its own; `Body::sources` may leave out an operand only where its elements never get to the result, such as a select or a shift amount. An operation that makes a value strong, or a `'Z'` an `'X'`, and has no op of its own goes through `Ops::only`, a `freeze` that `Body::unstrip` takes out again unless the value can be off. `Body::settled` looks through it, `Body::read` must not, since the instances of the module have to see it. `Ops::mux` keeps an op whose arms are equal but for a weak one (`Ops::hidden`), and a static operand that is moved keeps its weak elements (`Body::given_on`).
- A pad wire is found before the placeholders are made, from names alone (`Body::wire`). An item or association on one makes no op, and a read of its bits is an error (`Body::off_wires`).
- The outputs of an `inst` are placeholders until its inputs have values. What an instance drives counts as made from all that it reads (`Placed::inputs`), so a path back through an instance is cut like any other cycle.
- A unit with an error still gives its `Interface`, so one run reports the port maps above it too. `Build::is_short` says that something is missing, and then there is no Word IR.
- Each register and latch that holds a part of an object of `Body::kept` goes through `Body::keep`, which sets the flag and counts the bits. `note_kept` runs after the last of them and notes what none holds.
- The stores of a unit are made after its assignments and port maps, so an asynchronous value that comes through a port of a block is a constant by then.
- A state has a net after those of the objects (`Stores::net`) and is read and driven like a signal. The value that a store keeps (`hold` in `downto`) is the placeholders of its own item. Several stores can share an expression with it, so `Body::exprs` leaves these out and each store makes them for itself (`Body::hold`).
- No two stores or instances of a module have one name (`WRD0121`). `Body::name_cells` names every signal and variable that stores and every instance before the first op, so take a name from `Stores::names` or `Placed::name`.
- A bit of a register has one asynchronous value. A branch sets a bit only where no branch before it keeps the bit, and a branch that keeps a bit is in the data. A branch with a bit that is neither constant nor kept is refused, and so is a bit that two branches give two values.
- The index of a write has all its bits (`update`), so an index outside the array changes nothing. That of a read is cut to the width of the array: its result is free there.
- The width of a slice comes from the terms of its bounds alone (`Body::difference`), never from the subtype of the target. Terms that do not cancel are refused. The form of a start, such as `8 * i`, is not looked at here: `sc_word::affine` has it for the passes.
- An array in a store stays one from its register to its reads: `Ops::rows` looks through the cast of a cast, `Ops::mux` chooses between arrays when an arm is one, and `settle` drops the casts that meet when the placeholders are replaced. A record with an array in it has a register and a placeholder for each of its elements (`state::parts`).
- `Ops::cells` has the static elements of a value, for the rules of IEEE 1076-2008 16.8.2.4. Only `Ops::constant`, which takes a static value of the report, and a move of such constants make a static one. Any other constant counts as driven: the initial value of a signal (`Ops::driven`), what the hardware chooses (`Ops::mux`), a number (`Ops::bits`) and the value of a fold. So a constant of `'0'`, `'1'`, `'L'` and `'H'` without a mark has the value of its bits, and a comparison of it with a static weak value is refused. A metavalue has no bits, so its meaning is in the mark alone: make one only with `Ops::constant`. Do not read the bits of a constant as static elements. An operation that the rules call an error is refused, and a comparison that the rules decide gets a `NoteKind::Comparison`.
- A metavalue that the hardware chooses, such as an element of a table at a moving index, is an undefined bit in the ops, and only the assignment of a signal may take it as one. An operation that looks at a value asks `Body::has_meta_now`, `Body::suspect` or `Body::no_choice` first: it works the metavalue out with the marks of `meta`, or refuses. Its result goes through `Body::verdict`, so that it is no metavalue itself. A new operation must do so too. The walk ends at signals, registers and ports, and a new op kind that moves bits needs a rule in `Ops::kinds_of` and `Ops::marked`. A rule for an op on a whole table shares the sets of its operand (`Kinds`) and does not copy them for each op (`scaling.rs`). The result of an operation of a package that gives `'X'` for a metavalue in an operand goes through `Body::summed`.
- A `'Z'` must not get to a signal as an undefined bit: `Copied` says of each expression what of it a signal gets, and `no_off` refuses. Only the value of an assignment can have one, in places that are static (`Body::is_assigned`), and there it is a driver that is off. A new operation that can give an element of an operand back counts as one that copies.
- `Body::names` runs before the signals have values, so it makes no op.
- The ports have the names that `sc-frontend` gives them, so that a module pairs by name with the one from another reader.
- Look at each source once, and search in sorted tables. A search of the whole file or unit for each item is quadratic (`scaling.rs`).
