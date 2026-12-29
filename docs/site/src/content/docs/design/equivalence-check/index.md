---
title: Equivalence
description: The isolated crates that check a synthesised design against its RTL, and the rule that keeps them independent.
---

The equivalence checker is a set of crates named `sc-equiv*`. It decides whether an implementation (a netlist, or the Word IR of the frontend) equals the golden RTL, and it backs a proof with a certificate that a separate checker accepts. Its verdict must not depend on the code it checks, so the crates are isolated from the frontend, the Word IR evaluation, the Bit IR and synthesis.

## Crates

| Crate | Holds |
|---|---|
| [sc-equiv](/crates/sc-equiv/) | The run API (budgets, `Runner`, verdict, outputs), the check itself (`cones`, [one check for each cone](/design/equivalence-check/cones/)) and `ALL_CODES`, the code tables of the group (prefix `EQV`). |
| [sc-equiv-aig](/crates/sc-equiv-aig/) | The AIG builder, the literal type, the name tables (`NameTable`, `RailMap`), the AIGER writer, the trace reader, evaluation and check (through `sc_aiger::read`), and the VCD output ([certificates](/design/equivalence-check/certificates/)). |
| [sc-equiv-rtl](/crates/sc-equiv-rtl/) | The reader of the slang AST JSON, the mapping of the RTL onto the model and the construct table ([RTL mapping](/design/equivalence-check/rtl-mapping/)). |
| [sc-equiv-word](/crates/sc-equiv-word/) | The mapping of the Word IR onto the model. |
| [sc-equiv-model](/crates/sc-equiv-model/) | The model IR, the x rules, bit-blasting, the sequential encoding, the graph of one step, the miter, the cover model and the cell models. |
| [sc-equiv-net](/crates/sc-equiv-net/) | The mapping of a gate-level Verilog netlist onto the model ([netlist mapping](/design/equivalence-check/netlist/)). |
| [sc-equiv-search](/crates/sc-equiv-search/) | What is not trusted: the register pairs by name, the reader of the record, the random simulation and the bounded search for traces ([search](/design/equivalence-check/search/), [traces](/design/equivalence-check/traces/)). |
| [sc-equiv-cert](/crates/sc-equiv-cert/) | The checker of the certificate (`cones`), and the checkers of witness circuits that the tests compare it with ([certificates](/design/equivalence-check/certificates/)). |

The codes of the group use the prefix `EQV`. `sc-equiv` takes EQV 0001 to EQV 0099, `sc-equiv-rtl` EQV 0100 to EQV 0199, `sc-equiv-word` EQV 0200 to EQV 0299, `sc-equiv-model` EQV 0300 to EQV 0399 and `sc-equiv-net` EQV 0400 to EQV 0499. The other three crates raise no codes: they return typed results that `sc-equiv` maps to codes. `sc-app` depends on `sc-equiv` only and registers the five tables.

```mermaid
flowchart TD
  app["sc-app"] --> equiv["sc-equiv"]
  equiv --> rtl["sc-equiv-rtl"]
  equiv --> word["sc-equiv-word"]
  equiv --> model["sc-equiv-model"]
  equiv --> net["sc-equiv-net"]
  equiv --> search["sc-equiv-search"]
  equiv --> cert["sc-equiv-cert"]
  equiv --> aig["sc-equiv-aig"]
  rtl --> model
  word --> model
  net --> model
  model --> aig
  search --> aig
  group["sc-api, sc-core, sc-aiger, sc-format, sc-lef, sc-liberty, sc-verilog"]
  equiv -.-> group
  model -.-> group
```

`sc-equiv-cert` has no arrows out: it depends on no workspace crate.

## Dependency rule

The checker owns the meaning of its verdict and shares only plumbing, with one exception: the register name rule `sc_core::reg_name`. The search crate pairs names with it (`regpair`) and the model crate names library flops with its `is_instance`. Both give names only, which propose pairs, so no verdict depends on them. The record file `equiv-record` ([Equivalence record](/formats/equiv-record/)) is an untrusted input of the same kind: the search crate reads it (`record`, std only, never panics, allocates by no count read from the file) and its entries only propose entries of the register map, paired through `regpair`, so a wrong entry never makes a wrong verdict. The rule is default deny: a crate of the group may use the workspace crates that its own list in `xtask/layers.toml` names, plus the other crates of the group that `same-layer` lists for it and the external crates that its `[isolated.equiv.external]` list names (they pass `cargo deny` too); a workspace crate that no list names is forbidden. `sc-equiv-cert` may depend on no workspace crate, dev-dependencies included. `sc-equiv-model` never uses `sc-equiv-search`; a test that needs both lives in `sc-equiv/tests/`.

`sc-api` is plumbing that every crate of the group but `sc-equiv-cert` may use (diagnostics, knobs and json), with no path rule. No equivalence crate uses `sc-db`; the Liberty parse model comes from `sc-liberty`, the Verilog one from `sc-verilog`, and the Word IR text from `sc-word`.

| Crate | May use outside the group |
|---|---|
| `sc-equiv-aig` | `sc-api`, `sc-core`, `sc-aiger` |
| `sc-equiv-model` | `sc-api`, `sc-core`, `sc-aiger`, `sc-format`, `sc-liberty` |
| `sc-equiv-net` | `sc-api`, `sc-core`, `sc-liberty`, `sc-verilog` |
| `sc-equiv-word` | `sc-api`, `sc-core`, `sc-aiger`, `sc-word` |
| `sc-equiv-rtl` | `sc-api`, `sc-core`, `sc-aiger`, `sc-slang`, `sc-worker` |
| `sc-equiv-search` | `sc-api`, `sc-core`, `sc-aiger`, `sc-sat`, `sc-kernel`, `sc-sim` |
| `sc-equiv` | `sc-api`, `sc-lef`, `sc-liberty`, `sc-verilog`, `sc-worker`, `sc-kernel`, `sc-prove` |
| `sc-equiv-cert` | nothing |

External crates: `sc-equiv` may use `blake3`, `serde_json`, `tempfile`; `sc-equiv-aig` may use `flussab`, `flussab-aiger`, `vcd`, `serde_json`; `sc-equiv-cert` may use `rustc-hash`, `rustix`, `serde_json`, `tempfile`; `sc-equiv-rtl` may use `serde`, `serde_json`.

No other group crate may use an external crate.

As a dev-dependency only: `sc-alloc-probe`.

Forbidden to the group: `sc-synth`, `sc-libbuild`, `sc-frontend`, `sc-floorplan`, `sc-place`, `sc-io`, and every crate on layer 4 or above (the command crates, `sc-app`, `sc-cli` and the UI crates), directly, through any crate or as a dev-dependency. A crate that no list names is forbidden too, `sc-timing` among them.

Some crates are used in part. For these `xtask/layers.toml` (`[isolated.equiv.paths.<crate>]`) lists the only paths, after the crate name, that the sources of a group crate may use. A crate with an empty list may not be named at all. The lists are:

- `sc-word`: `Ext`, `MemberOf`, `OpId`, `OpKind`, `OpSpec`, `Pred`, `Reset`, `ResetKind`, `StrId`, `ValueId`, `WModuleId`, `WordIr`, `codes`, `text::Detached`, `text::parse`, `text::parse_with`.
- `sc-frontend`: no path at all.
- `sc-bit`: no path at all.
- `sc-sim`: `Counter`, `Edge`, `Flow`, `Id`, `Init`, `Input`, `Role`, `Schedule`, `Seq`, `Spec`, `Stimulus`, `Tick`, `Values`, `mix`, `run`, `words_for`.
- `sc-db`: no path at all.
- `sc-prove`: `Adder`, `Budget`, `Cause`, `Cone`, `ConeError`, `Goal`, `Linear`, `Lit`, `MEMBER_TRIES`, `Output`, `Proof`, `ProveError`, `ProveOpts`, `Rule`, `SharedOpts`, `Task`, `Verdict`, `prove_shared`, `prove_shared_so_far`. Only `sc-equiv` may use it: the crates that give the designs their meaning do not depend on a proof engine.
- `sc-sat`: `BatSolver`, `Budget`, `Lit`, `Model`, `SatKnobs`, `SatResult`, `SatSolver`, `SatStats`, `Var`, `batsat_backend`, `knobs`, `solver`, `types`.
- `sc-kernel`: `Job`, `Progress`, `Rng`, `TaskKey`, `for_chunks_mut`, `guard`, `job`, `map_range`, `rng`, `run_at`, `try_map`, `try_map_costed`.
- `sc-format`: `Span`, `Spanned`, `span`.
- `sc-liberty`: `Bus`, `BusKind`, `BusType`, `Cell`, `FolderIncludes`, `Includes`, `Library`, `OpenedFile`, `PgPin`, `Pin`, `PinThresholds`, `Seq`, `SeqKind`, `Table`, `TableKind`, `Template`, `Thresholds`, `Timing`, `expr`, `model`, `read`, `read_with`.
- `sc-lef`: `Lef`, `Macro`, `read`.
- `sc-verilog`: `Assign`, `Bit`, `Conns`, `Decl`, `DeclKind`, `Expr`, `Instance`, `Module`, `Netlist`, `Sel`, `model`, `read`.
- `sc-io`: no path at all.

Why:

- `sc-word`: the word mapping reads the text form and the IR data and codes, never the evaluators, the verifier or the register name helpers.
- `sc-frontend`: the frontend is the code under check.
- `sc-bit`: no equivalence crate reads the Bit IR.
- `sc-sim`: the search runs its sequential simulation of the AIG on the kernel: the registers, the counter-based stimulus, the runs and the rows of values; the semantics of the model (resets, free values, x rails) stay with the search.
- `sc-db`: no equivalence crate reads the database: it gets the Liberty parse model from sc-liberty, the Verilog one from sc-verilog and the Word IR text from sc-word.
- `sc-sat`: the search uses the solver interface, its types and the BatSat backend; the benchmark sets and the code table are not part of it.
- `sc-kernel`: the checker uses the job runner, the random streams and the ordered parallel maps (`map_range` in the search for chosen values, which the checker does not trust), the chunked parallel writes of the simulation sinks (`for_chunks_mut`), and runs a test at a chosen thread count; the context (it holds the database), the other data-parallel helpers, the commit rounds and the backends belong to the placers.
- `sc-format`: the checker uses the span of a parse model value, to read a Liberty expression in place.
- `sc-liberty`: the checker uses the Liberty reader and its parse model only.
- `sc-lef`: the netlist run reads the class and the pins of the cells that no Liberty file has, from the parse model; what such a cell is for the check is decided in `sc-equiv`.
- `sc-verilog`: the checker uses the Verilog reader and its parse model only; the loader that joins nets and ties constants is in sc-io, which the group never uses, and the checker maps the parse model itself.
- `sc-io`: the checker reads files through the format crates, never the database mapping layer.

Edges are judged where they are reached, per crate, not as one closure of the group: `sc-equiv` to `sc-sat` fails, while `sc-equiv` to `sc-equiv-search`, which uses `sc-sat`, passes. The shared crates have lists of their own (`[isolated.equiv.shared]`). A crate that a group crate reaches and that has no list fails, even when it has no workspace dependency. The external crates of each shared crate are on `[isolated.equiv.shared-external]`, default deny like `external`. So `sc-worker` to `sc-frontend`, `sc-io` to `sc-libbuild`, `sc-slang` to `sc-frontend` or `sc-prove` to `sc-synth` fails for every crate that reaches them.

## Three checks

`cargo xtask layers`, part of `cargo xtask ci`, enforces the rule three times. The scan keeps the equivalence crates from reusing producer code by accident: every route it knows is closed and fails closed, and it is not a sandbox against hostile code. Its cost is linear in the size of the sources: each file is parsed once, each token stream is read once, in place, and a file that a crate pulls in is read once per crate.

1. The edges. For each package of the group (found by its manifest path in `cargo metadata`, not by folder name) it takes the normal, build and dev dependencies and judges them against the list of the crate; then it follows the normal and build edges of each crate outside the group that the crate reaches and judges them against the `shared` list of that crate. A crate of the group is not entered: its own list judges it. A dev-dependency counts only for the crate itself. A closed crate (`sc-equiv-cert`) reaches no workspace crate at all. The external (non-workspace) dependencies of a group crate must be on its `[isolated.equiv.external]` list, and a listed one the crate lacks is reported. Every source path of a cargo target must lie inside the package directory, a library target must be named after its package (`-` as `_`), and a build script or a proc-macro target is refused unless the crate is on `build-allow` (none is). A dependency that renames a workspace crate (also one inherited from `[workspace.dependencies]`) is refused, and so is a path dependency that is not the directory of the workspace crate of that name. A package that has the name of a workspace crate but is no member (a registry or repository package) is reported.
2. The names. `syn` parses every `.rs` file under the directory of each group package (symbolic links are refused, a `target` directory directly under the package directory is a finding; the source file of every cargo target is read like a pulled-in file; a directory, an entry or a file that cannot be read and a file that does not parse are findings). Every path, `use` tree, `extern crate`, macro body, macro call and attribute argument that names a workspace crate must name one that the group crate may use. The files that a crate pulls in with `#[path]` (also under `cfg_attr`), `include!`, `include_str!` or `include_bytes!`, in any delimiter, must name a plain string literal. The file must exist, be a regular file and no symbolic link, and lie inside the directory of the crate; an `include!` or `#[path]` target is scanned too, whatever its extension. `use` of an `include` macro under another name, an `include` macro or `path` attribute with another argument, in a macro body too, and a `macro_rules!` metavariable next to `::` (except `$crate`) are findings. A `pub` re-export of a workspace crate outside the group is a finding, in a macro body too. `#[path]` inside an inline module, and `include!` or `#[path]` inside a `macro_rules!` body, are findings (rustc resolves them from another base); `r#include` and `r#path` are read as the plain names; a macro metavariable in a `use` or `extern crate` item, in an attribute or as a `:meta` fragment is a finding, and so is one that breaks a `$crate::` path. The library target of every workspace member is named after its package. The syntax that `syn` keeps as raw tokens (`Verbatim`) is read as a token stream. Forms that need nightly features and that `syn` cannot read (a `~const` bound) are not read.
3. The paths. One scan, the same parse. Every mention of a crate with a `paths` rule must be a listed path. A rename (`use sc_word as w;`, `extern crate`), a glob, `self`, the bare name, a root re-export that is not listed and the import of a module that only leads to a listed path (`use sc_word::text;`) fail. Macro bodies and attribute arguments are read as tokens: every identifier that names a workspace crate starts a path, and a form that does not read fails closed. Comments and strings are not code and are not read.

Tests seed each failure on the real table: every forbidden crate as a direct, dev and build edge of every group crate, `sc-word` outside `sc-equiv-word`, `sc-sat` outside the search, `sc-bit` anywhere, the shared crates growing forbidden edges, `sc-equiv-cert` on a workspace crate, a rename of any workspace crate, a path dependency shim, a package that is no member, each path rule and each listed path, `include` and `#[path]` in every form, a renamed folder, a symbolic link, and a test that compares the lists of this page and of the crate pages with `layers.toml`.

## Values

The model has two rails and no z rail. A run-time value is 0, 1 or x, with the operator semantics of IEEE 1800-2023 [@ieee1800-2023]. The synthesis reading of IEEE 1364.1-2002 clause 5.5 [@ieee1364-1-2002, p. 13] decides the rest: x as a primary on the right side of an assignment is a don't care, `===` and `!==` are `==` and `!=`, and `casez`, `casex`, `case inside` and `==?` with a constant right operand take their wildcards as constant masks. An x bit of a case selector or label is an unknown 0 or 1: the result merges the values of every item that some value of the unknown bits takes. A z may only come from a three-state driver, and its net carries a drive instead of a z rail ([Tristates](/design/equivalence-check/tristates/)); a z that reaches other logic, or a constant x or z in a label bit that no wildcard covers, is refused. Wildcard labels that cannot overlap (a bit that both test has different constant values) are decided without enumeration; a group of labels that may overlap enumerates the possibly-x selector bits it tests, at most 12, and a larger group is refused (`EQV0313`).

Each operator builds its two rails apart. The x rail follows the tables; the value rail is the two-valued operator on the value rails of the operands, whatever their x rails say ([Semantics](/design/equivalence-check/semantics/#the-value-of-an-x-bit) has the rule, its two properties and the places that differ). A conditional with `s` the or of the value rails of the selector, and `st` and `sf` the selector surely true and surely false, takes the value rail `s ? a : b` and the x rail `sf ? b.x : a.x | (sx & !st & (b.x | a ^ b))`, where `sx` is "some selector bit is x". The value rail of a select is the first item whose label matches on the value rails, a chain of muxes; its x rail is the one of the merge of the values it can reach, which with a defined selector and defined labels is the first matching item alone. Every x rail of the blasters is structurally 0 when the x rails it reads are: a term that is 0 for defined operands but is not built from their x rails (the conditional and the merge above, `&&` and `||`, the bitwise and and or, which the clock gate enables use too) is gated by "some operand bit is x", and a dynamic slice whose index values all fall inside the value has the x of the index alone; each gate leaves the function unchanged.

The gold model builds the arithmetic with the structure that synthesis uses, so the two sides share their internal points and the proof engine merges them one by one: a `*` as a Dadda tree with a Brent-Kung adder, and a sum of several terms or with a product as one such tree and one final adder (`Rules::fuse_sums`, on by default; page [Multiplier architecture](/design/frontend-and-synthesis/multiplier-architecture/)). The structure never changes the function: the blaster tests hold both to the chain of two-operand adders and to integer arithmetic.

The verifier refuses a combinational loop (`EQV0303`): a cycle of signals is a loop only if a cycle of bits exists. RTL builds words from parts of themselves (a struct field that reads another field, a tree of bits in one vector), which is a cycle of words and not of bits, so every cycle of words is decided at bit level, through an instance with a summary of each callee (which output bits each input bit reaches). A summary is built once per module, only for callees that an instance on a cycle needs, and only over the signals and instances on a combinational path from an input to an output of the callee, which costs one linear pass over its word graph, so a large memory behind registers costs nothing. A library cell reads, for each output, the inputs its library lists; without a list, or when the list names an input that the instance does not bind, an output reads every input. An `&` with an all-zero constant operand, or a `|` with an all-one one, of the width of the result reads nothing, since the result is that constant for every value of the other operands, x included (the encoder folds the same case, but still refuses a z in the other operand with `EQV0311`); a parameter that gates a path (`FALL_THROUGH & push`) therefore makes no loop. The RTL mapping makes the same decision for `&&` and `||`: a constant operand that is 0 for `&&`, or non-zero for `||`, makes the node that constant and it reads nothing (`0 && x` is 0 and `1 || x` is 1, x included, IEEE 1800-2023 11.4.7 [@ieee1800-2023, p. 280]), so `FALL_THROUGH && valid` makes no loop either. A choice (a conditional or a select) reads its control in a bit only when its arms can differ there. Where every arm has the bit from one place, through wiring, constants and choices of one value, the result is that bit whatever the control is, x included (11.4.11, Table 11-20 [@ieee1800-2023, p. 285]), and only the reads of the arms count. RTL that changes one member of a struct variable under a condition made from another member (`resp = in; if (pop) resp.ready = 0;` with `pop` a bit of `resp`) is therefore no loop, and it is one when an arm changes that other member. Registers and latches cut every path, and so do the enable and test enable of a clock gate.

The encoder orders the same cycles for the blaster, which works in word order. A cycle of words that is no cycle of bits (a variable joined through a conditional or a select, fields that read each other) is unrolled: the nodes of each strongly connected component are copied, copy `c` reading copy `c` of the nodes before it and copy `c - 1` of the others, the last copy being the node itself. The copies needed are two more than the longest path of the component's bit graph, counted in edges that go back in node order; the plan reads the bit rules of the loop check, with one difference: arithmetic reads every operand bit in every result bit, because the x rail does, so a cycle through the x rail of a sum is refused (`EQV0320`) and stays x. A loop of bits, a three-state net in a cycle or more than 2^22 output bits of copies is left to the blaster, which refuses it. The work is serial and in the size of the cyclic components, not of the design.

A bit graph of more than 2^27 nodes or 2^27 edges, or a summary of more than 2^26 words, ends the check with `EQV0321`, or with `EQV0341` for a cycle without instances. Every set that a summary holds counts against the word bound while it is built, with four words of overhead for each set; a class counts one word for each pair of a port and a bit. A callee past a bound is read as every input in every output, which only adds edges: a cycle through such an instance is reported with `EQV0321`, and every other cycle is decided exactly. The one known quadratic case is a prefix op: an adder of N bits has N(N+1)/2 pairs. Measured on an AMD Ryzen 7 7700, an adder summary takes 8.7 million words and 0.34 s at 4096 bits, 34.6 million words and 1.7 s at 8192 bits, and passes the bound between 8192 and 12288 bits (about 11400 bits by the fit 0.52 N^2). The summary stores explicit pairs, not intervals.

## Clocks

A run has clock ports of the top module, or no clock (a purely combinational design). By default they are the ports of `create_clock` in the constraints, with both edges, and the note `APP1010` names them. `equiv.clock` overrides them with a list of ports and edges. The run uses the edges that a register of one of the two designs is on, and the note `EQV0040` names them. With one of them a step is one cycle, or what happens between two edges when a register has an asynchronous reset, and with several it is any set of them ([Several clocks](/design/equivalence-check/cones/#several-clocks)). The hierarchy is inlined, and the clock is traced bit by bit through instance ports, wiring, inverters and recognised clock gates; a register on the inverse of a clock net is the register on the other edge, and a latch enabled by the inverse at a high level is the latch enabled by the clock at a low level. Every register must be on a traced net at an edge that the run names, and a clock that it does not name is an error with the name of the port (`EQV0317`); a clock that passes through other logic is refused (`EQV0318`), unless what the logic reads beside it is known ([Known selectors](/design/equivalence-check/cones/#known-selectors)), and so is a gated clock read as data (`EQV0316`). Logic, a register or an input of a library cell that reads a clock without a gate reads its [level](/design/equivalence-check/cones/#clocks-that-are-read-as-data). A clock at the clock pin of a cell or at an output port is no such read: both designs need the same clock there ([Clocks at pins and ports](/design/equivalence-check/cones/#clocks-at-pins-and-ports)).

The controls of a register act in this order, highest first: the asynchronous reset (the output is the reset value in the step where it is active, and the stored value is the reset value), the edge of a clock gate, the synchronous reset (it loads at the next step whatever the enable), the enable. An x control merges the two values it chooses between: a bit is defined only where both agree (IEEE 1800-2023 11.4.11 Table 11-20). A register without an initial value starts at a free value with x rail 0 on the gold side and at a free value on the implementation side, the two independently (the free start of [Semantics](/design/equivalence-check/semantics/)). The data and every control of a register, the data of a latch, the enables of a clock gate and the inputs of a library cell are logic: a z that reaches one is refused (`EQV0311`) like a z into any operator. The z analysis follows three-state drivers exactly, through copies, concatenations and slices of their nets. When a z constant reaches more than a wildcard label bit, the top inputs and the outputs of library cells are taken as possibly z, because a z can enter there; the stored value of a register or latch never is, because a z on its data is refused. A three-state driver is encoded with a drive ([Tristates](/design/equivalence-check/tristates/)). The output of a library cell instance is an unconstrained, defined value in each step; `one_clock` makes a fresh free input for it on each call; only the shared form of the encoding, used by the miter and by the graph of one step, shares it between the two sides, together with an equality check of the cell inputs. An asynchronous reset that depends on its own register through combinational logic is refused (`EQV0322`).

A latch is accepted only as the latch of a standard clock gate: transparent while its clock is low (a clock that rises at an edge of the run; for the inverse of a clock that is the falling edge), data is the enable, output read only by `and` nodes with that clock (`&`, or `&&` of two single bits, which is the same table, 11.4.7 [@ieee1800-2023, p. 280]). The rule is the same for a latch of the RTL and for the latch of a library latch cell (the Liberty `latch` group, [Liberty cells](/design/equivalence-check/liberty-cells/)), whose module is inlined like any other: a netlist gate built from `dlxtn_1` (transparent while `GATE_N` is low, the clock on `GATE_N`) and an `and2_1` with the clock is the same gate as the RTL form. A gate that ors the latch with the clock (negative edge) is not recognised. The gated clock has an edge in a step exactly when the enable is 1 in that step, and the enable of a net is the and of the enables of the gates on its way. A clock gate node is enabled by `en | te`. A register on the falling edge of a gated clock, and a further gate on its inverse, read the enable that the latch holds, which is a register of the encoding ([Several clocks](/design/equivalence-check/cones/#several-clocks)); a clock pin or an output port on the clock of such a further gate is refused (`EQV0370`). Every other latch is refused (`EQV0314`); the message names the latch, its module (for a latch cell, the cell) and the instance path.

## Miter and cover model

Three models share one encoder (`miter::sides`). `step::one_step` makes the graph of one step with two-valued registers, on which the claims are asked. `miter::cover` makes the cover model alone. `miter::build` makes the miter with the x rail in the registers of gold, on which a run that shows a difference is replayed; it is built only when there is such a run.

`miter::build` encodes the gold model (dual rail) and the implementation (two-valued) into one AIG and finishes it twice, as `model.aig` and `cover.aig`. Neither file has a constraint, justice or fairness section.

- `model.aig` has one bad per output bit, `!phase & !(gold_x | (gold_v == impl))`, in port order and then bit order (bit 0 first), and then one bad per bit of every input pin of a library cell instance, named `inst:<instance>.<pin>[i]`, without the `phase` mask.
- `cover.aig` has one bad per entry of the list above, in the same order: `!gold_x & !first & !phase` for an output bit and `!gold_x & !first` for a cell input bit, so gold must be defined after the reset phase (after step 0 for a cell input). The cell input bits have targets too, because inputs are properties like outputs: a gold cell input that is always x gives an unreachable target. Without a clock the target is `!gold_x`.
- Top ports are paired by the key of the port name and the direction, and the bits by position (bit 0 is the least significant). The key is the name without the trailing range selectors of its last piece, so a gold port declared with a range (`q[7:0]`, `asc[0:3]`) pairs with an impl port `q`; an index selector (`a[0]`) stays part of the key. The widths must be equal. Both sides read the same AIG input for a paired input bit. A port on one side only is `EQV0323`, a width difference `EQV0324`. The clock port is the step and is not an input; a clock that is missing or not one bit is `EQV0319`. The declared name of a gold bit (`q[7]`) names it in reports.
- With a clock, the latch `first` starts at 1 and has next state 0. `phase` is 1 in the steps `0..N` of the reset phase (`MiterSpec::reset_steps`, the rule of [Semantics](/design/equivalence-check/semantics/)): `first` or one of `N - 1` latches that start at 0 and shift it on; with `N = 0` it is 0. With several events `phase` is 1 until each of them came `N` times, by `N` latches for each. An event has an input of its own, named `posedge <port>` or `negedge <port>`, and for a port with both a latch holds the level, so that they alternate. Each reset port of the run is forced to its active level while `phase` is 1 and is free after: both sides read `phase | in` (active high) or `!phase & in` (active low). A start pair (`MiterSpec::start_pairs`, gold bit and impl bit by register in the order of the flattened design and bit) makes both bits read `first ? start : latch`, with one shared input `start` per impl bit (complemented for an inverted pair); the replay of a difference takes the pairs from `regpair::register_pairs` on a first miter and builds the miter again with them (the count `start-pairs` of the stats). A reset port that is not a one-bit input on both sides is `EQV0326`; resets with the clock `none` are `EQV0329`, a reset that names the clock `EQV0330` and a reset named twice `EQV0331`.
- Library cell instances are paired by the structured flattened path (the instance names along the path, then the instance name; never a joined string. A cell name of a flat design is the path of instance names joined with `/` and the local name, so its parts are split at `/`: the cell `r/pad0` of a flat netlist pairs with the cell `pad0` of the instance `r` of gold), and the two instances must be the same library cell (`EQV0327`). An instance without a partner is `EQV0325`, also when none of its pins is connected. The cells that cannot change a logic value are [left out](/design/equivalence-check/netlist/#cells-that-are-left-out) first. The output pins are AIG inputs that both sides read, and gold takes them as defined; the inputs of the cell become properties (a bad and a cover target per bit). Sound because the cell is not modelled and its real output is some function of its history: in every step the shared free input can take the real output of impl's cell, and the defined value that gold reads there is one of the values a possibly-x real output of gold stands for, so it refines it. This holds only while both cells read the same values, which the input bads check in every step including step 0 (they have no `first` excuse), wherever gold is defined. An instance without a partner is `EQV0325`, an instance name bound twice on one side `EQV0328`, a pin on one side only `EQV0323`, a pin width difference `EQV0324`, a pin that is an input on one side and an output on the other `EQV0335`. Library clock gates and pin directions are described in [Liberty cells](/design/equivalence-check/liberty-cells/). A free value of a blaster is never shared, and the shared table is keyed by tuples (port, bit) and (instance, pin, bit), never by rendered text.
- The AIG inputs are the top inputs in the port order of gold, then the cell outputs and the free values of gold, then the free values of impl.
- The name table maps each value latch of a named register bit to its side and its absolute declared bit name without the top module (`u0.q[7]`); the register map pairs gold and impl latches by it. A gold bit of a packed struct register also has the name of its bit in the packed vector (`u0.s_q[6]` for `u0.s_q[31:0].cause[6]`), the name synthesis gives its flop. So does a bit of a register that ends in two or more packed ranges (`mem_q[1][381]` of `mem_q[7:0][440:0]` is `mem_q[822]`) and a bit of one element of an unpacked array (`out_q[1][63]` of `out_q[1][63:0]` is `out_q[63]`, the flop of the one element synthesis leaves). The mapping names a register that holds part of a variable by its declared bits and joins consecutive bits of one range into one item, so one element of a packed array (`res_q[1][63:0]` of `res_q[0:1][63:0]`, the register of a pipeline stage whose element 0 is combinational) has the same alias as an element of an unpacked array; ascending and descending ranges join alike. The alias is the index inside the element, so it is the vector bit only for the element at the least significant end. Such an alias is a guess like any name pair: when two gold bits claim one name, or a gold bit holds it as its own name, nobody pairs and the bits count as ambiguous names. The rail map gives the x literal of every non-constant gold value literal that can be x (the signals of the flattened design and the latches). If two bits share a value literal with different x literals the entry is their or.

The cost is linear in both models plus one pairing map per table (ports, pins, resets, each built once) and one ordered-map entry per signal bit of the rail map and per named register bit of the name table. `cover.aig` is made from a clone of the builder, so the graph is in memory twice while the miter is built and twice in the result.

## Held inputs

A run can hold input ports at a constant in every step (`equiv.constants`), so a design with scan is checked in its functional mode with the test ports at their functional values. This is our design; no published source is cited for it. The proof is then the equivalence under those values: the result says so, with the ports, their values and the sides they act on (`EQV0028`, the summary and `verdict.json`), and states nothing for the other values. A port that both sides have is bound to the one constant literal that both read, so a constant never acts on one side only and cannot hide a difference between the sides. A port that only one side has is held on that side. An input of the implementation that gold has not is refused unless a constant holds it, or no bad of the miter reads it once the constants are in. The second case is decided on the finished graph of the miter, through the next-state functions of the registers, so a scan in that is read only while the scan enable is 1 is free when the scan enable is held at 0 (`EQV0030`), and a scan enable that is not held is refused (`EQV0360`). The outputs of the implementation that gold has not (a scan out) are left out only when the run names them (`equiv.ignore_outputs`, `EQV0029`); naming an output that both sides have is refused (`EQV0359`), so no shared output can be left out by mistake. The miter has one clock, so this covers designs with one clock. The check is part of the pairing of the ports; no solver or checker sees the held ports other than as constants of the model, so the held ports are the claim of the run and are named in its result.

What would change it: a need to cover the test mode itself, which this claim does not (the shift proof of `dft.check` covers the chains); or a checker that reads the scan record, which would move the held ports from the claim of the run into the model.

## The run in frontend mode

`sc_equiv::run::run_frontend` takes a `FrontendJob` (the slang AST JSON of gold, the hash of its bundle, the Word IR text of the implementation, the top, clock, resets, optional Liberty files, the run directory, the budget, simulation rounds, search depth, x-rate limit and seed) and returns a `Report` (diagnostics, verdict, stats).

```mermaid
flowchart TD
  read["read: map gold and the implementation"] --> step["cones: graph of one step, register map, claims, reset phase"]
  step --> defined["runs from reset that define the outputs"]
  step -->|a claim is not proved| hunt["search for a run from reset"]
  defined --> cert["certificate and its checker"]
  hunt -->|a run is found| replay["miter with x rails, trace check and gold start check"]
  cert --> verdict["verdict.json"]
  replay --> verdict
```

1. **Start.** The run removes its `equiv/` directory when an earlier run created it (it holds the marker `.sc-equiv-run`) or it is empty, so no file of an earlier run stays next to the new verdict. A folder of another owner is `EQV0023`. The commands do this before they write `bundle.json` and `word.golden.txt` beside `equiv/`, and refuse with `EQV0043` when one of these files is there without the marker.
2. **Read.** The Liberty files, if any, are read with the `sc-liberty` reader and become one `CellLib` that both mappings get. Gold is mapped from the AST and verified; the implementation is read from the Word IR text and verified. A refusal of any of these is `EQV0005` with its reasons; nothing is searched. The [pad wires](/design/equivalence-check/wires/) of the two models are compared.
3. **Claims.** The graph of one step and the cover model are built. The register map, the claims, the reset phase and the runs that show that gold defines an output are on the page [One check for each cone](/design/equivalence-check/cones/). `equiv/points.tsv` has a row for each claim. No output bit is `EQV0012`. Claims that are not proved are `EQV0033`.
4. **Certificate.** When some bit is proved, `step.aig`, `step.claims` and `cones.cert` are written to `equiv/cert/` and the checker reads them from there. Its log is `equiv/cert/checker.log`. A certificate that it does not accept proves nothing and is `EQV0006`, an internal error.
5. **Difference.** When a claim is not proved, the [search for a difference](/design/equivalence-check/cones/#the-search-for-a-difference) looks for a run from reset. With a run, the inputs are read again, the miter is built (`equiv/cert/model.aig`) and the run is replayed on it. A bit whose bad holds in the last step has its trace in `equiv/cex/b<i>.witness`; one that the trace check does not confirm is kept as `b<i>.unconfirmed` and is `EQV0007`, an internal error.
6. **Gold start.** When gold has a free start, the check of [Semantics](/design/equivalence-check/semantics/#state) (rule "paired start") asks whether some start of gold keeps the bit equal over the trace. The answer is in `b<i>.confirm`. With such a start the bit stays undecided (`EQV0016`). Otherwise it is `different`, and `b<i>.vcd` has the trace as a waveform with the inputs, the gold and impl register bits and the bad. At most 16 bits are confirmed.
7. **Verdict.** `equiv/verdict.json` (no times, no memory, no paths: the same bytes at any thread count), `equiv/stats.json` (counts, peak memory, load average) and `equiv/report.txt`. The verdict holds the hashes of the inputs and of the models, and the version and digest of the pinned certifaiger package, whose CaDiCaL and lrat-trim the checker runs.

The status is `equivalent` only if every compared bit is proved by an accepted certificate and defined by a replayed run from reset. A bit that is proved, but for which no run and no proof says whether gold ever defines it, is undecided. A check of the certificate that fails for a reason of the tool (not found, stopped) leaves the bits undecided.

| File in `equiv/` | Content |
|---|---|
| `verdict.json` | the verdict, with one entry for each output bit |
| `stats.json` | counts, peak memory, load average |
| `report.txt` | the diagnostics and the counts, for a reader |
| `points.tsv` | the claims, each with its register map entry, its status and what shows a failure; also when `equiv.time_s` stops the run |
| `cert/step.aig`, `cert/step.claims`, `cert/cones.cert` | [the certificate](/design/equivalence-check/cones/#the-certificate) |
| `cert/checker.log` | the log of the certificate checker |
| `cert/model.aig` | the miter, when a run is replayed |
| `cover/cover.aig`, `cover/run<k>.witness` | the cover model and the runs that define the outputs |
| `cex/b<i>.witness`, `.confirm`, `.vcd` | the trace of a difference, the gold start check and the waveform |

`equiv/stats.json` is written as the run goes on and replaced by the final file at the end, so a run that is killed leaves what it measured. It holds no phase times: these are in the `phases.json` of the run ([Phase recording](/design/platform/phase-recording/)). The phases are `read`, `cones`, `miter` and `replay`, as far as the run gets. Nested in `read` are `gold` and `impl` (netlist runs). Nested in `cones` are `step` and `cover-model` (the two graphs), `map` (the register map), `points` (the claims), `base` (the reset phase), `last` (the claims that are asked again with more effort), `defined` (the runs that define the outputs), `hunt` (the search for a difference) and `check` (the certificate checker).

## Search budgets

Decision. The searches stop on work, never on time, so where a search stops depends on the input and the knobs and not on the host. The guard `equiv.time_s` ends a run that hangs.

| Search | Bound |
|---|---|
| The claims | 1,000 conflicts for a first call, and one allowance of conflicts for all repeated calls ([The effort](/design/equivalence-check/cones/#the-effort)) |
| The search for a difference | fixed counts of runs, steps, states and conflicts ([The search for a difference](/design/equivalence-check/cones/#the-search-for-a-difference)) |
| The bounded search for runs that define an output | `equiv.bmc_work` work units and `equiv.bmc_depth` steps |
| The gold start checks of a run, together | `equiv.bmc_work` work units |

A work unit is the one of the kernel (`Job::charge`): one for each solver call plus its conflicts. Propagations are not charged, so the budget bounds the time only roughly. The solver stops inside a call when the units run out. Such a stop is the note `EQV0021`. What is not decided then stays open; a stop is never a proof or a refutation. The default of `equiv.bmc_work` is 10,000,000. The designs of the [evidence](/design/equivalence-check/cones/#evidence) use none of it for the outputs, because random runs define every one.

One solver call of a bounded search has a limit of 100,000 conflicts (`BMC_CONFLICTS`), because `equiv.bmc_work` counts conflicts and a conflict costs more in a deeper frame. Limits for each call are the practice of SAT sweeping [@mishchenko08]; the value is ours. In a bounded search on `cv32e40p.default` the calls of frames 0 to 5 used 8,646 units together, the longest call that returned (frame 6) used 81,902 units in 124 s, and the next one had not returned after 15 minutes (load 6 to 26, one thread). A call that uses its limit ends the search (`EQV0022`).

The guard `equiv.time_s` is no budget. It limits the whole run, and the certificate checker gets the time that is left. A search that it stops is reported as `EQV0020`, and the checker as `EQV0010`; such a result depends on the load of the host. The default is 20,520 s (342 minutes), about 20 times the 943 s of `cvfpu.full`, the slowest design that we measured ([Evidence](/design/equivalence-check/cones/#evidence)). Only a run that hangs is meant to reach it.

What would change it: a design whose bounded search needs more than 100,000 conflicts in a call or more than the default work (measure it, then raise the value with its inputs here), or a design that runs for hours and still makes progress (then a larger guard).

## The run in netlist mode

`sc_equiv::run::run_netlist` takes a `NetlistJob`: the fields of a `FrontendJob`, with the path of a gate-level Verilog netlist instead of the Word IR text, at least one Liberty file (a run without one is `EQV0005`) and the LEF files of the cells that no Liberty file has, optional. Gold is mapped as in frontend mode, with the cells of the Liberty library. The netlist is read with `sc_verilog::read` and mapped by `sc-equiv-net` with the cells and the combinational dependencies of the library; a refusal of the reader or of the mapping is `EQV0005` with its reasons.

Everything after the mapping is the same as in frontend mode, with two differences: the input hashes hold `netlist` instead of `word`, and the run may have a [record](/formats/equiv-record/) of the registers that synthesis removed or merged. The record gives entries of the [register map](/design/equivalence-check/cones/#the-register-map), and its hash is one of the input hashes.

## Unread inferred latches

Decision: the RTL mapping refuses an inferred latch (`EQV0122`) only if the variable is read. A combinational block that assigns a variable on some paths only, where nothing reads the variable, maps without it and gives the note `EQV0192` (variable and block position). A latch that an output port, an instance input, or a register, latch or clock gate that one of those depends on reads stays `EQV0122`.

Soundness: once the body is mapped, the mapping walks back from the output ports and instance inputs along the drivers of the model (nodes, three-state drivers, registers, latches, clock gates). A variable whose signal is not reached is read by no logic that reaches an observed signal. Logic that nothing observes cannot change any value at an output port or instance input, so removing it leaves the behaviour at every observed signal unchanged. Reads under a constant false condition were never mapped (the fold of constant conditions), so they do not count. The walk is $O(\mathrm{signals} + \mathrm{nodes})$ of the module, run once and only if a variable was deferred.

Evidence: `cva6.default` of the PULP corpus (`cva6_fifo_v3.sv`): `data_ft_n` is assigned under `pop_i && ~empty_o` and under `FPGA_EN && FPGA_ALTERA`, and its only reader is `data_ft_q <= data_ft_n` under `if (FPGA_ALTERA)` with `FPGA_ALTERA` 0. Synthesis gives CVA6 no latch; before this rule the check refused the design with `EQV0122` at that block, and with it the mapping goes on to the next construct. Tests: `tests/it/map_comb.rs` (`comb_unread_*`) cover the parameter 0 and 1 cases, an output reader, a chain of unread variables, an unread and a read register, and a three-state reader.

What would change it: dropping every unread variable before the block is lowered (not only those that would be latches), which would also skip constructs the mapping refuses in logic nothing reads.

## Instance paths

Black-box and sub-module instances on both Gold and Impl are keyed by `sc_core::hier_name::HierPath` ([Names and buses](/design/platform/names-and-buses/#hierarchical-names)). On the Gold side (RTL and Word IR), each instance name is one segment: an instance name containing `/` is refused (`EQV0353`) and an empty name is refused (`EQV0354`). On the Impl netlist side, `/` is always the flat path separator and an empty segment is refused (`EQV0354`). Pairing matches equal `HierPath` keys and equal cell kinds (`EQV0325` when unpaired, `EQV0327` on cell kind mismatch, `EQV0328` on a same-side collision), and every paired black-box input is a proof obligation of the miter, so a shared path bug cannot pair two different instances as equivalent.

## Pages, in reading order

1. [Slang settings](/design/equivalence-check/slang-settings/): the settings the frontend gives slang, and the driver flag for each, so that the check elaborates the same design.
2. [RTL mapping](/design/equivalence-check/rtl-mapping/): how gold is read, the inventory of slang AST kinds and the construct table.
3. [Semantics](/design/equivalence-check/semantics/): the reading of SystemVerilog the verdict uses, rule by rule, where it departs from IEEE 1800 simulation, and the mutation controls.
4. [Tristates](/design/equivalence-check/tristates/): the drive of a three-state net, the resolution of several drivers, and the two bads of a port that can be undriven.
5. [Wires](/design/equivalence-check/wires/): the pad wires, the structural check and the cut of the logic check.
6. [One check for each cone](/design/equivalence-check/cones/): how a design is proved with a fixed register map and one claim for each cone, and what the certificate says.
7. [Names, record and simulation](/design/equivalence-check/search/): the parts that only suggest.
8. [Traces](/design/equivalence-check/traces/): the bounded search, the trace format and the x rate.
9. [Certificates](/design/equivalence-check/certificates/): the file formats, the checker that decides and the checkers that the tests compare.
10. [Equivalence tools](/design/equivalence-check/tools/): the pinned tools.
