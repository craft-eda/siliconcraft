---
title: Equivalence
description: The isolated crates that check a synthesised design against its RTL, and the rule that keeps them independent.
---

The equivalence checker is a set of crates named `sc-equiv*`. It decides whether an implementation (a netlist, or the Word IR of the frontend) equals the golden RTL, and it backs every pass with a certificate that an external checker accepts. Its verdict must not depend on the code it checks, so the crates are isolated from the frontend, the Word IR evaluation, the Bit IR and synthesis.

## Crates

| Crate | Holds today |
|---|---|
| [sc-equiv](/crates/sc-equiv/) | The run API stubs (budgets, `Runner`, verdict, outputs) and `ALL_CODES`, the code tables of the group (prefix `EQV`). |
| [sc-equiv-aig](/crates/sc-equiv-aig/) | The AIG builder, the literal type, the name tables (`NameTable`, `RailMap`), the AIGER writer, the trace reader, evaluation and check (through `sc_aiger::read`), and the VCD output ([certificates](/design/equivalence-check/certificates/)). |
| [sc-equiv-rtl](/crates/sc-equiv-rtl/) | The reader of the slang AST JSON, stubs for the mapping modules; the construct table. |
| [sc-equiv-word](/crates/sc-equiv-word/) | The mapping of the Word IR onto the model. |
| [sc-equiv-model](/crates/sc-equiv-model/) | The model IR, the x rules, bit-blasting, the sequential encoding, the miter and the cover model; stubs for the cell models. |
| [sc-equiv-net](/crates/sc-equiv-net/) | The mapping of a gate-level Verilog netlist onto the model ([netlist mapping](/design/equivalence-check/netlist/)). |
| [sc-equiv-search](/crates/sc-equiv-search/) | The untrusted search: Tseitin encoding, simulation candidates, name pairs, bounded model checking for traces and the x rate ([search](/design/equivalence-check/search/), [traces](/design/equivalence-check/traces/)). |
| [sc-equiv-cert](/crates/sc-equiv-cert/) | Stubs for the certificate checker driver. |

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
  group["sc-api, sc-core, sc-aiger, sc-io"]
  equiv -.-> group
  model -.-> group
```

`sc-equiv-cert` has no arrows out: it depends on no workspace crate.

## Dependency rule

The checker owns the meaning of its verdict and shares only plumbing. The rule is default deny: a crate of the group may use the workspace crates that its own list in `xtask/layers.toml` names, plus the other crates of the group that `same-layer` lists for it and the external crates that its `[isolated.equiv.external]` list names (they pass `cargo deny` too); a workspace crate that no list names is forbidden. `sc-equiv-cert` may depend on no workspace crate, dev-dependencies included. `sc-equiv-model` never uses `sc-equiv-search`; a test that needs both lives in `sc-equiv/tests/`.

`sc-api` is plumbing that every crate of the group but `sc-equiv-cert` may use (diagnostics, knobs and json), with no path rule. No equivalence crate uses `sc-db`; the Verilog and Liberty parse models come from `sc-io`, and the Word IR text from `sc-word`.

| Crate | May use outside the group |
|---|---|
| `sc-equiv-aig` | `sc-api`, `sc-core`, `sc-aiger`, `sc-io` |
| `sc-equiv-model` | `sc-api`, `sc-core`, `sc-aiger`, `sc-io` |
| `sc-equiv-net` | `sc-api`, `sc-core`, `sc-io` |
| `sc-equiv-word` | `sc-api`, `sc-core`, `sc-aiger`, `sc-io`, `sc-word` |
| `sc-equiv-rtl` | `sc-api`, `sc-core`, `sc-aiger`, `sc-io`, `sc-slang`, `sc-worker` |
| `sc-equiv-search` | `sc-api`, `sc-core`, `sc-aiger`, `sc-io`, `sc-sat`, `sc-check`, `sc-kernel` |
| `sc-equiv` | `sc-api`, `sc-io`, `sc-worker`, `sc-kernel` |
| `sc-equiv-cert` | nothing |

External crates: `sc-equiv` may use `blake3`, `serde_json`, `tempfile`; `sc-equiv-aig` may use `flussab`, `flussab-aiger`, `vcd`, `serde_json`; `sc-equiv-rtl` may use `serde`, `serde_json`.

No other group crate may use an external crate.

As a dev-dependency only: `sc-alloc-probe`, `sc-io`.

Forbidden to the group: `sc-synth`, `sc-libbuild`, `sc-frontend`, `sc-floorplan`, `sc-place`, and every crate on layer 4 or above (`sc-app`, `sc-cli` and the UI crates), directly, through any crate or as a dev-dependency. A crate that no list names is forbidden too, `sc-timing` among them.

Some crates are used in part. For these `xtask/layers.toml` (`[isolated.equiv.paths.<crate>]`) lists the only paths, after the crate name, that the sources of a group crate may use. A crate with an empty list may not be named at all. The lists are:

- `sc-word`: `OpId`, `OpKind`, `OpSpec`, `Pred`, `Reset`, `ResetKind`, `StrId`, `ValueId`, `WModuleId`, `WordIr`, `codes`, `text::Detached`, `text::parse`, `text::parse_with`.
- `sc-frontend`: no path at all.
- `sc-bit`: no path at all.
- `sc-db`: no path at all.
- `sc-check`: `Patterns`, `patterns`.
- `sc-sat`: `BatSolver`, `Budget`, `Lit`, `Model`, `SatKnobs`, `SatResult`, `SatSolver`, `SatStats`, `Var`, `batsat_backend`, `knobs`, `solver`, `types`.
- `sc-kernel`: `Job`, `Progress`, `Rng`, `TaskKey`, `guard`, `job`, `rng`.
- `sc-io`: `Span`, `Spanned`, `liberty::Bus`, `liberty::BusKind`, `liberty::BusType`, `liberty::Cell`, `liberty::Library`, `liberty::PgPin`, `liberty::Pin`, `liberty::PinThresholds`, `liberty::Seq`, `liberty::SeqKind`, `liberty::Table`, `liberty::TableKind`, `liberty::Template`, `liberty::Thresholds`, `liberty::Timing`, `liberty::expr`, `liberty::model`, `liberty::read`, `span`, `verilog::Assign`, `verilog::Bit`, `verilog::Conns`, `verilog::Decl`, `verilog::DeclKind`, `verilog::Expr`, `verilog::Instance`, `verilog::Module`, `verilog::Netlist`, `verilog::Sel`, `verilog::model`, `verilog::read`.

Why:

- `sc-word`: the word mapping reads the text form and the IR data and codes, never the evaluators, the verifier or the register name helpers.
- `sc-frontend`: the frontend is the code under check.
- `sc-bit`: the Bit IR is reached through sc-check inside the search only.
- `sc-db`: no equivalence crate reads the database: it gets the Verilog and Liberty parse models from sc-io and the Word IR text from sc-word.
- `sc-check`: sc-check may suggest patterns, never decide or rewrite: its comparison is two-valued.
- `sc-sat`: the search uses the solver interface, its types and the BatSat backend; the benchmark sets and the code table are not part of it.
- `sc-kernel`: the checker uses the job runner and the random streams; the context (it holds the database), the data-parallel helpers, the commit rounds and the backends belong to the placers.
- `sc-io`: the checker uses the readers and their parse models only: the Verilog loader joins nets and ties constants, and the checker maps the parse model itself.

Edges are judged where they are reached, per crate, not as one closure of the group: `sc-equiv` to `sc-check` fails, while `sc-equiv` to `sc-equiv-search`, which uses `sc-check`, passes. The shared crates have lists of their own (`[isolated.equiv.shared]`), so `sc-worker` to `sc-frontend`, `sc-io` to `sc-libbuild`, `sc-slang` to `sc-frontend` or `sc-check` to `sc-synth` fails for every crate that reaches them.

## Three checks

`cargo xtask layers`, part of `cargo xtask ci`, enforces the rule three times. The scan keeps the equivalence crates from reusing producer code by accident: every route it knows is closed and fails closed, and it is not a sandbox against hostile code. Its cost is linear in the size of the sources: each file is parsed once, each token stream is read once, in place, and a file that a crate pulls in is read once per crate.

1. The edges. For each package of the group (found by its manifest path in `cargo metadata`, not by folder name) it takes the normal, build and dev dependencies and judges them against the list of the crate; then it follows the normal and build edges of each crate outside the group that the crate reaches and judges them against the `shared` list of that crate. A crate of the group is not entered: its own list judges it. A dev-dependency counts only for the crate itself. A closed crate (`sc-equiv-cert`) reaches no workspace crate at all. The external (non-workspace) dependencies of a group crate must be on its `[isolated.equiv.external]` list, and a listed one the crate lacks is reported. Every source path of a cargo target must lie inside the package directory, a library target must be named after its package (`-` as `_`), and a build script or a proc-macro target is refused unless the crate is on `build-allow` (none is). A dependency that renames a workspace crate (also one inherited from `[workspace.dependencies]`) is refused, and so is a path dependency that is not the directory of the workspace crate of that name. A package that has the name of a workspace crate but is no member (a registry or repository package) is reported.
2. The names. `syn` parses every `.rs` file under the directory of each group package (symbolic links are refused, a `target` directory directly under the package directory is a finding; the source file of every cargo target is read like a pulled-in file; a directory, an entry or a file that cannot be read and a file that does not parse are findings). Every path, `use` tree, `extern crate`, macro body, macro call and attribute argument that names a workspace crate must name one that the group crate may use. The files that a crate pulls in with `#[path]` (also under `cfg_attr`), `include!`, `include_str!` or `include_bytes!`, in any delimiter, must name a plain string literal. The file must exist, be a regular file and no symbolic link, and lie inside the directory of the crate; an `include!` or `#[path]` target is scanned too, whatever its extension. `use` of an `include` macro under another name, an `include` macro or `path` attribute with another argument, in a macro body too, and a `macro_rules!` metavariable next to `::` (except `$crate`) are findings. A `pub` re-export of a workspace crate outside the group is a finding, in a macro body too. `#[path]` inside an inline module, and `include!` or `#[path]` inside a `macro_rules!` body, are findings (rustc resolves them from another base); `r#include` and `r#path` are read as the plain names; a macro metavariable in a `use` or `extern crate` item, in an attribute or as a `:meta` fragment is a finding, and so is one that breaks a `$crate::` path. The library target of every workspace member is named after its package. The syntax that `syn` keeps as raw tokens (`Verbatim`) is read as a token stream. Forms that need nightly features and that `syn` cannot read (a `~const` bound) are not read.
3. The paths. One scan, the same parse. Every mention of a crate with a `paths` rule must be a listed path. A rename (`use sc_word as w;`, `extern crate`), a glob, `self`, the bare name, a root re-export that is not listed and the import of a module that only leads to a listed path (`use sc_io::verilog;`) fail. Macro bodies and attribute arguments are read as tokens: every identifier that names a workspace crate starts a path, and a form that does not read fails closed. Comments and strings are not code and are not read.

Tests seed each failure on the real table: every forbidden crate as a direct, dev and build edge of every group crate, `sc-word` outside `sc-equiv-word`, `sc-sat` and `sc-check` outside the search, `sc-bit` anywhere, `sc-equiv` to `sc-check`, the shared crates growing forbidden edges, `sc-equiv-cert` on a workspace crate, a rename of any workspace crate, a path dependency shim, a package that is no member, each path rule and each listed path, `include` and `#[path]` in every form, a renamed folder, a symbolic link, and a test that compares the lists of this page and of the crate pages with `layers.toml`.

## Values

The model has two rails and no z rail. A run-time value is 0, 1 or x, with the operator semantics of IEEE 1800-2023 [@ieee1800-2023]. The synthesis reading of IEEE 1364.1-2002 clause 5.5 [@ieee1364-1-2002, p. 13] decides the rest: x as a primary on the right side of an assignment is a don't care, `===` and `!==` are `==` and `!=`, and `casez`, `casex`, `case inside` and `==?` with a constant right operand take their wildcards as constant masks. An x bit of a case selector or label is an unknown 0 or 1: the result merges the values of every item that some value of the unknown bits takes. A z may only come from a three-state driver, and its net carries a drive instead of a z rail ([Tristates](/design/equivalence-check/tristates/)); a z that reaches other logic, or a constant x or z in a label bit that no wildcard covers, is refused. Wildcard labels that cannot overlap (a bit that both test has different constant values) are decided without enumeration; a group of labels that may overlap enumerates the possibly-x selector bits it tests, at most 12, and a larger group is refused (`EQV0313`).

A conditional or a select whose selector may be x is blasted in the merged form. A conditional with `st` and `sf` (the selector surely true, surely false) takes the value rail `sf ? b : a` and the x rail `sf ? b.x : a.x | (sx & !st & (b.x | a ^ b))`, where `sx` is "some selector bit is x". A select builds only the merge of the values it can reach: with a defined selector and defined labels the reach is the first matching item alone, so the merge is that item, and no priority chain is needed beside it. A unit test checks that both rails of every result bit equal those of the form with the chain (two muxes around the merge; the chain of the defined case with a mux to the merge) on 4000 random operands with a fixed seed. Every x rail of the blasters is structurally 0 when the x rails it reads are: a term that is 0 for defined operands but is not built from their x rails (the conditional and the merge above, the logical operators, the and and or of clock gate enables) is gated by "some operand bit is x", and a dynamic slice whose index values all fall inside the value has the x of the index alone; each gate leaves the function unchanged. So the zero latch prune of the search ([Search](/design/equivalence-check/search/)) proves every x latch 0 when no x source reaches a register. Measured with `cargo xtask equiv gold-size` on ibex-small (the gold RTL of `ibex_top`; the search AIG, that is, zero latches as 0, hashed, folded, cone): all 2093 gold x latches are zero latches, the gold side has 76093 gates (557298 before the search reduction) and the implementation netlist 41293.

The verifier refuses a combinational loop (`EQV0303`) by the rule of the Word IR format page. A cycle of signals that passes no instance is a loop. A cycle through an instance is a loop only if a cycle of bits exists, decided with a summary of each callee (which output bits each input bit reaches). A summary is built once per module, only for callees that an instance on a cycle needs, and only over the signals and instances on a combinational path from an input to an output of the callee,, which costs one linear pass over its word graph, so a large memory behind registers costs nothing. A library cell reads, for each output, the inputs its library lists; without a list, or when the list names an input that the instance does not bind, an output reads every input. Registers and latches cut every path, and so do the enable and test enable of a clock gate.

A bit graph of more than 2^27 nodes or 2^27 edges, or a summary of more than 2^26 words, ends the check with `EQV0321`. Every set that a summary holds counts against the word bound while it is built, with four words of overhead for each set; a class counts one word for each pair of a port and a bit. A callee past a bound is read as every input in every output, which only adds edges: a cycle through such an instance is reported with `EQV0321`, and every other cycle is decided exactly. The one known quadratic case is a prefix op: an adder of N bits has N(N+1)/2 pairs. Measured on an AMD Ryzen 7 7700, an adder summary takes 8.7 million words and 0.34 s at 4096 bits, 34.6 million words and 1.7 s at 8192 bits, and passes the bound between 8192 and 12288 bits (about 11400 bits by the fit 0.52 N^2). The summary stores explicit pairs, not intervals.

## One clock

A run has one clock port of the top module and one edge, or no clock (a purely combinational design). One step is one cycle. The hierarchy is inlined, and the clock is traced through instance ports, identity copies and recognised clock gates; a register on the inverse of a clock net is the register on the other edge, and a latch enabled by the inverse at a high level is the latch enabled by the clock at a low level. Every register must be on a traced net at the edge of the run (`EQV0317`); a clock that passes through other logic is refused (`EQV0318`) and so is a clock or gated clock read as data, including by an input of a library cell (`EQV0316`).

The controls of a register act in this order, highest first: the asynchronous reset (the output is the reset value in the step where it is active, and the stored value is the reset value), the edge of a clock gate, the synchronous reset (it loads at the next step whatever the enable), the enable. An x control merges the two values it chooses between: a bit is defined only where both agree (IEEE 1800-2023 11.4.11 Table 11-20). A register without an initial value starts at a free value with x rail 0 on the gold side and at a free value on the implementation side, the two independently (the free start of [Semantics](/design/equivalence-check/semantics/)). The data and every control of a register, the data of a latch, the enables of a clock gate and the inputs of a library cell are logic: a z that reaches one is refused (`EQV0311`) like a z into any operator. The z analysis follows three-state drivers exactly, through copies, concatenations and slices of their nets. When a z constant reaches more than a wildcard label bit, the top inputs and the outputs of library cells are taken as possibly z, because a z can enter there; the stored value of a register or latch never is, because a z on its data is refused. A three-state driver is encoded with a drive ([Tristates](/design/equivalence-check/tristates/)). The output of a library cell instance is an unconstrained, defined value in each step; `one_clock` makes a fresh free input for it on each call; only the shared form of the encoding, used by the miter, shares it between the two sides, together with an equality check of the cell inputs. An asynchronous reset that depends on its own register through combinational logic is refused (`EQV0322`).

A latch is accepted only as the latch of a standard clock gate: transparent while the clock is low (positive edge runs), data is the enable, output read only by `and` nodes with that clock. It holds no state across steps; the gated clock has an edge in a step exactly when the enable is 1 in that step, and the enable of a net is the and of the enables of the gates on its way. A clock gate node is enabled by `en | te`, for either edge. Every other latch is refused (`EQV0314`).

## Miter and cover model

`miter::build` encodes the gold model (dual rail) and the implementation (two-valued) into one AIG and finishes it twice, as `model.aig` and `cover.aig`. Neither file has a constraint, justice or fairness section.

- `model.aig` has one bad per output bit, `!phase & !(gold_x | (gold_v == impl))`, in port order and then bit order (bit 0 first), and then one bad per bit of every input pin of a library cell instance, named `inst:<instance>.<pin>[i]`, without the `phase` mask.
- `cover.aig` has one bad per entry of the list above, in the same order: `!gold_x & !first & !phase` for an output bit and `!gold_x & !first` for a cell input bit, so gold must be defined after the reset phase (after step 0 for a cell input). The cell input bits have targets too (spec 3.4: inputs are properties like outputs), so a cut point cannot launder a gold x past the vacuity check: a gold cell input that is always x gives an unreachable target. Without a clock the target is `!gold_x`.
- Top ports are paired by the key of the port name and the direction, and the bits by position (bit 0 is the least significant). The key is the name without the trailing range selectors of its last piece, so a gold port declared with a range (`q[7:0]`, `asc[0:3]`) pairs with an impl port `q`; an index selector (`a[0]`) stays part of the key. The widths must be equal. Both sides read the same AIG input for a paired input bit. A port on one side only is `EQV0323`, a width difference `EQV0324`. The clock port is the step and is not an input; a clock that is missing or not one bit is `EQV0319`. The declared name of a gold bit (`q[7]`) names it in reports.
- With a clock, the latch `first` starts at 1 and has next state 0. `phase` is 1 in the steps `0..N` of the reset phase (`MiterSpec::reset_steps`, the rule of [Semantics](/design/equivalence-check/semantics/)): `first` or one of `N - 1` latches that start at 0 and shift it on; with `N = 0` it is 0. Each reset port of the run is forced to its active level while `phase` is 1 and is free after: both sides read `phase | in` (active high) or `!phase & in` (active low). A start pair (`MiterSpec::start_pairs`, gold bit and impl bit by register in the order of the flattened design and bit) makes both bits read `first ? start : latch`, with one shared input `start` per impl bit (complemented for an inverted pair); the run takes the pairs from `regpair::register_pairs` on a first miter and builds the miter again with them (the count `start-pairs` of the stats). A reset port that is not a one-bit input on both sides is `EQV0326`; resets with the clock `none` are `EQV0329`, a reset that names the clock `EQV0330` and a reset named twice `EQV0331`.
- Library cell instances are paired by the structured flattened path (the instance names along the path, then the instance name; never a joined string, so a `/` inside a name is harmless), and the two instances must be the same library cell (`EQV0327`). The output pins are AIG inputs that both sides read, and gold takes them as defined; the inputs of the cell become properties (a bad and a cover target per bit). Sound because the cell is not modelled and its real output is some function of its history: in every step the shared free input can take the real output of impl's cell, and the defined value that gold reads there is one of the values a possibly-x real output of gold stands for, so it refines it. This holds only while both cells read the same values, which the input bads check in every step including step 0 (they have no `first` excuse), wherever gold is defined. An instance without a partner is `EQV0325`, an instance name bound twice on one side `EQV0328`, a pin on one side only `EQV0323`, a pin width difference `EQV0324`, a pin that is an input on one side and an output on the other `EQV0335`. Library clock gates and pin directions are described in [Liberty cells](/design/equivalence-check/liberty-cells/). A free value of a blaster is never shared, and the shared table is keyed by tuples (port, bit) and (instance, pin, bit), never by rendered text.
- The AIG inputs are the top inputs in the port order of gold, then the cell outputs and the free values of gold, then the free values of impl.
- The name table maps each value latch of a named register bit to its side and its absolute declared bit name without the top module (`u0.q[7]`); the search pairs gold and impl latches by it. The rail map gives the x literal of every non-constant gold value literal that can be x (the signals of the flattened design and the latches). If two bits share a value literal with different x literals the entry is their or, which only weakens a guarded lemma.

The cost is linear in both models plus one pairing map per table (ports, pins, resets, each built once) and one ordered-map entry per signal bit of the rail map and per named register bit of the name table. `cover.aig` is made from a clone of the builder, so the graph is in memory twice while the miter is built and twice in the result.

## The run in frontend mode

`sc_equiv::run::run_frontend` takes a `FrontendJob` (the slang AST JSON of gold, the hash of its bundle, the Word IR text of the implementation, the top, clock, resets, optional Liberty files, the run directory, the budget, simulation rounds, search depth, x-rate limit and seed) and returns a `Report` (diagnostics, verdict, stats). The steps:

1. The Liberty files, if any, are read with the `sc-io` reader and become one `CellLib` that both mappings get. Gold is mapped from the AST and verified; the implementation is read from the Word IR text and verified. A refusal of any of these is `EQV0005` with its reasons; nothing is searched.
2. The miter and the cover model are built and written to `equiv/cert/model.aig` and `equiv/cover/cover.aig`. No output bit is `EQV0012`.
3. The engine of the job (knob `equiv.engine`, section [Engines](#engines)) looks for a proof. With `induct`, name pairs and simulation give candidate lemmas and induction keeps the inductive ones.
4. If the lemmas prove every bad: the witness is written to `equiv/cert/witness.aig` and the pinned certifaiger runs through the `Runner`; its log is `equiv/cert/checker.log`. If they prove some bads only: `equiv/cert/model-partial.aig` (`model.aig` without the other bads, see [Certificates](/design/equivalence-check/certificates/)) and `equiv/cert/witness-partial.aig` are written and checked the same way, log `equiv/cert/checker-partial.log`. A rejection is `EQV0006` and an internal error. A bit is proved only by an accepted check whose model keeps its bad.
5. Otherwise, with the engines `ric3` and `both`, rIC3 runs on `model.aig` (section [Engines](#engines)). Then, unless a certificate was accepted, bounded model checking runs on the bads the lemmas did not prove (they share one unrolling). Each trace is replayed on the model, and a confirmed one is written to `equiv/cex/b<i>.witness` (an unconfirmed one is kept as `b<i>.unconfirmed`). When gold has a free start, the gold start check of [Semantics](/design/equivalence-check/semantics/) (rule "paired start") then asks whether some gold start keeps that bit equal over the trace; it is written to `b<i>.confirm`, and if such a start exists the bit stays undecided with `EQV0016`. Otherwise it counts as a difference, and the same trace is written as a waveform `b<i>.vcd` with the inputs, the gold and impl register bits and the bad. A trace that fails the replay is `EQV0007`.
6. The same search on `cover.aig`: a replayed trace in `equiv/cover/c<i>.witness` covers the target. A target without a trace is checked by induction on the cover model; if it is proved unreachable the bit is vacuous, else it is open. The x rate comes from simulation of the cover model.
7. The run starts by removing its `equiv/` directory, so no file of an earlier run stays next to the new verdict. `equiv/verdict.json` (no times, no memory, no paths: the same bytes at any job count), `equiv/stats.json` (times, peak memory, SAT calls, load average) and `equiv/report.txt`. The verdict holds the hashes of the inputs, the models and the certifaiger binary.

The searches share the time of the run: the induction of step 3 may take three fifths of the time left at its start, each bounded search (step 5, then the cover traces of step 6) half of the time left at its start, and the induction on the cover model what is left. A search that runs out of time so leaves time for the steps after it. The budget of each search is in the counts of `equiv/stats.json` (`budget-induct-ms`, `budget-bmc-ms`, `budget-cover-bmc-ms`, `budget-cover-induct-ms`).

## Engines

The engine is the knob `equiv.engine` (field `engine` of the job). Every engine is untrusted: certifaiger decides a proof, the trace check and the gold start check decide a difference.

- `induct`: the induction of step 3 on all candidate lemmas.
- `ric3`: no induction; the pinned rIC3 [@ric3-cav25] runs on `model.aig`.
- `both`: the induction on the name and register pairs alone (in netlist mode the first loop of `induct_staged`; in frontend mode every candidate is a pair); when its certificate is not accepted, rIC3 runs on `model.aig`.

rIC3 runs as a separate process through the `Runner` (`ric3 check model.aig --cert witness-ric3.aig --ui false ic3`; its log goes to standard output next to the answer, so it runs with `RUST_LOG=off`; standard error is kept in `equiv/cert/ric3.log`) with three fifths of the time left at its start. Its IC3 engine checks every bad of the model at once: without `--prop` it joins the bads into one before the search and builds its certificate from the full model, so one certificate claims every bad [@ric3-repo]. certifaiger requires a certificate to exclude every bad of the model it is checked against: a certificate of one bad (`--prop 0`) of a model with a second reachable bad fails `Base` and `Inductive`. One run on all bads is therefore the only form whose certificate certifaiger can accept for `model.aig`; the run never uses `--prop`. rIC3 takes no lemmas as hints, so the lemmas of the induction are not passed to it. Its own `--certify` (certifaiger in a container) is not used.

- `UNSAT`: the file rIC3 wrote, `equiv/cert/witness-ric3.aig`, is hashed into the verdict (`witness-ric3.aig`) and checked by the pinned certifaiger against `model.aig`, as in step 4, with its log in `equiv/cert/ric3-checker.log`. A rejection is `EQV0006`. `UNSAT` without a file is `EQV0014` and proves nothing; the file is removed before the run. With `both`, the witness of the pairs and its log (`witness.aig`, `checker.log`) stay next to them.
- `SAT`: the file is a witness of the AIGER format that names one failing bad. It is moved out of the certificate path. rIC3 drops the inputs that feed nothing, so a step lists only the inputs it kept: `ric3::fit_trace` gives its values to the inputs in the fan-in cones of the bads and the latches of the model, in order, and 0 to the others. A witness that fits neither width is `EQV0014`. The fitted trace goes through the replay and the gold start check of step 5 and is written to `equiv/cex/b<i>.witness`; only a confirmed one makes the bit `different`. A witness that fails the replay is a note, `EQV0017`, not an internal error: the engine is untrusted and the bit stays undecided. The bounded search of step 5 then runs, to `bmc_depth`, on the bads that rIC3 did not refute, so a refuted bit keeps the trace of rIC3 as its evidence.
- `UNKNOWN`, a stop at the time or memory limit (`EQV0010`), a cancellation (`EQV0015`), an exit other than 0 (`EQV0009`) or output other than one answer (`EQV0014`) leave every bad open. A failure of rIC3 is no internal error: its bits stay undecided.

`equiv/stats.json` holds the time of the phase (`ric3`), its budget (`budget-ric3-ms`), the answer (`ric3-unsat`, `ric3-sat`, `ric3-unknown` or `ric3-failed`), the wall time and the peak memory of the process (`ric3-ms`, `ric3-peak-rss-bytes`) the bads its witness refutes (`ric3-confirmed`) and the time of the certificate check (`cert`). Where a run ends depends on wall time: a run near a limit of rIC3, of a search or of the certificate check can end with another status on another host or under another load.

The default is `induct`: on ibex-small no engine proves the netlist, and `induct` needs no other tool. Measurement: `ibex_smoke` of `sc-app` (`SC_IBEX_ENGINE`), ibex-small RTL against `out/synth-area/ibex-small/netlist.v`, 1800 s budget, sim scope `cones`, 64 simulation rounds, rIC3 `4d638992`, host load 45 to 52 on 16 cores (the `both` and `induct` runs at the same time), so the times show only the order of magnitude. The model has 2536 inputs, 6224 latches, 691996 AND gates and 428 bads.

| Engine | Verdict | Induction | rIC3 | Certificate check | Peak RSS (run, rIC3) | Proved bits |
|---|---|---|---|---|---|---|
| `induct` | undecided | 1030 s, stopped in round 1 of the pairs, 0 lemmas | | not reached | 424 MiB | 0 of 428 |
| `ric3` | undecided | | 1076 s, stopped at its limit (`EQV0010`) | not reached | 413 MiB | 0 of 428 |
| `both` | undecided | 1033 s, stopped in round 1 of the pairs | 413 s, stopped at its limit | not reached | 422 MiB, 1022 MiB | 0 of 428 |

- rIC3 alone, run by hand on the same `model.aig` for 1500 s with its log: its own signal correspondence (`scorr`) removes 1 of 6010 latches, and IC3 reaches depth 4 after 14 minutes without a result.

Owner decision: reuse rIC3 for the proof of open bads rather than write an IC3 of our own. It is a maintained Rust model checker with certificates in the format certifaiger checks [@ric3-cav25]; as a process it does not enter the dependency graph of our crates.

The status is `equivalent` only if an accepted certificate covers the full model and every cover target is covered by a replayed trace or proved unreachable. The searches are single threaded, so the job count does not change the result; wall time only decides where a search stops. A certificate check that fails for a reason of the tool (not found, stopped, cancelled) leaves the bits undecided; a rejection, an unrecognised output or an exit the script does not document is an internal error.

## The run in netlist mode

`sc_equiv::run::run_netlist` takes a `NetlistJob`: the fields of a `FrontendJob`, with the path of a gate-level Verilog netlist instead of the Word IR text, and at least one Liberty file (a run without one is `EQV0005`). Gold is mapped as in frontend mode, with the cells of the Liberty library. The netlist is read with `sc_io::verilog::read` and mapped by `sc-equiv-net` with the cells and the combinational dependencies of the library; a refusal of the reader or of the mapping is `EQV0005` with its reasons. Everything after the mapping is the same code as in frontend mode (miter, cover model, induction, witness, certificate, bounded model checking, trace replay, verdict, output files), with two differences: the input hashes hold `netlist` instead of `word`, and the candidate lemmas are `seed_candidates` of `sc-equiv-search` (exact name pairs, then register pairs by name, then `gx == 0` for the x latch `gx` of each paired gold bit, then the simulation candidates that relate two register bits, then the other simulation candidates, duplicates dropped in that order). The simulation candidates relate the nodes of the job's `sim_scope`: `SimScope::Latches` (a latch equal to or opposite to another latch, or constant), `SimScope::Cones` (the latches and the AND gates in the transitive fan-in of a latch next state or a bad, the signal correspondence of [@vaneijk00] and [@mishchenko08]; the default of the type) or `SimScope::Nodes` (every AND gate). The candidates are built on the search AIG of each induction: the proof's from the pruned model, the induction on the cover model from its own pruned restriction. In netlist mode the induction of the proof runs in two loops within its budget: the name and register pairs with the x latches of the paired gold bits at 0 and the simulation classes of two register bits alone to their fixed point first (a pair `gx | g == i` says nothing where `gx` is 1; with `gx == 0` it holds as `g == i`; and a pair may be inductive only together with an equality of two gold registers, such as the replicated instruction registers `instr_rdata_id_o` and `instr_rdata_alu_id_o` of ibex) (`induct-paired`, `lemmas-paired`, `rounds-paired` in the stats), then their lemmas with the simulation candidates (`induct_staged`). A simulation candidate equal to a pair that the first loop dropped joins the second loop again, because a pair may be inductive only together with simulation candidates; when the first loop stops on its budget every pair joins the second. `equiv/stats.json` holds the times of the phases (`gold`, `impl`, `read`, `miter`, `write`, `x-rate`, `prune`, `candidates`, `induct`, `cert`, `bmc`, `cover`, `total`) and `counts`: the sizes of the miter (inputs, latches, the register bits of each side, AND gates, bads, cover targets), the candidates of each source before repeats are dropped (`candidates-names`, `candidates-registers`, `candidates-sim`, and of these `candidates-x-zero` and `candidates-register-classes`) with the counts of the register pairing, the candidate lemmas, the kept lemmas, the bads the lemmas prove and the induction rounds. The ignored test `ibex_smoke` of `sc-app` runs the check on ibex-small with the pinned certifaiger and prints these figures.

## Pages, in reading order

1. [Slang settings](/design/equivalence-check/slang-settings/): the settings the frontend gives slang, and the driver flag for each, so that the check elaborates the same design.
2. [RTL mapping](/design/equivalence-check/rtl-mapping/): how gold is read, the inventory of slang AST kinds and the construct table.
3. [Semantics](/design/equivalence-check/semantics/): the reading of SystemVerilog the verdict uses, rule by rule, where it departs from IEEE 1800 simulation, and the mutation controls.
4. [Tristates](/design/equivalence-check/tristates/): the drive of a three-state net, the resolution of several drivers, and the two bads of a port that can be undriven.
