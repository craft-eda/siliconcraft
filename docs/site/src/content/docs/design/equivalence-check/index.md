---
title: Equivalence
description: The isolated crates that check a synthesised design against its RTL, and the rule that keeps them independent.
---

The equivalence checker is a set of crates named `sc-equiv*`. It decides whether an implementation (a netlist, or the Word IR of the frontend) equals the golden RTL, and it backs every pass with a certificate that an external checker accepts. Its verdict must not depend on the code it checks, so the crates are isolated from the frontend, the Word IR evaluation, the Bit IR and synthesis.

## Crates

| Crate | Holds today |
|---|---|
| [sc-equiv](/crates/sc-equiv/) | The run API stubs (budgets, `Runner`, verdict, outputs) and `ALL_CODES`, the code tables of the group (prefix `EQV`). |
| [sc-equiv-aig](/crates/sc-equiv-aig/) | The AIG builder, the literal type, the name tables (`NameTable`, `RailMap`), the AIGER writer, the trace reader and evaluation, and the VCD output ([certificates](/design/equivalence-check/certificates/)). |
| [sc-equiv-rtl](/crates/sc-equiv-rtl/) | Stubs for the slang AST reader, the driver and the mapping modules; the construct table. |
| [sc-equiv-word](/crates/sc-equiv-word/) | The mapping of the Word IR onto the model. |
| [sc-equiv-model](/crates/sc-equiv-model/) | Stubs for the model IR, the x rules, bit-blasting, the miter and the cell models. |
| [sc-equiv-search](/crates/sc-equiv-search/) | Stubs for the untrusted search. |
| [sc-equiv-cert](/crates/sc-equiv-cert/) | Stubs for the certificate checker driver and the trace check. |

The codes of the group use the prefix `EQV`. `sc-equiv` takes EQV 0001 to EQV 0099, `sc-equiv-rtl` EQV 0100 to EQV 0199, `sc-equiv-word` EQV 0200 to EQV 0299 and `sc-equiv-model` EQV 0300 to EQV 0399. The other three crates raise no codes: they return typed results that `sc-equiv` maps to codes. `sc-app` depends on `sc-equiv` only and registers the four tables.

```mermaid
flowchart TD
  app["sc-app"] --> equiv["sc-equiv"]
  equiv --> rtl["sc-equiv-rtl"]
  equiv --> word["sc-equiv-word"]
  equiv --> model["sc-equiv-model"]
  equiv --> search["sc-equiv-search"]
  equiv --> cert["sc-equiv-cert"]
  equiv --> aig["sc-equiv-aig"]
  rtl --> model
  word --> model
  model --> aig
  search --> aig
  group["sc-api, sc-core, sc-aiger, sc-io"]
  equiv -.-> group
  model -.-> group
```

`sc-equiv-cert` has no arrows out: it depends on no workspace crate.

## Dependency rule

The checker owns the meaning of its verdict and shares only plumbing. The rule is default deny: a crate of the group may use the workspace crates that its own list in `xtask/layers.toml` names, plus the other crates of the group that `same-layer` lists for it and external crates that pass `cargo deny`; a workspace crate that no list names is forbidden. `sc-alloc-probe` is allowed everywhere as a dev-dependency only. `sc-equiv-cert` may depend on no workspace crate, dev-dependencies included. `sc-equiv-model` never uses `sc-equiv-search`; a test that needs both lives in `sc-equiv/tests/`.

| Crate | May use outside the group |
|---|---|
| `sc-equiv-aig`, `sc-equiv-model` | `sc-api`, `sc-core`, `sc-aiger`, `sc-io` |
| `sc-equiv-word` | the same and `sc-word` |
| `sc-equiv-rtl` | the same and `sc-slang`, `sc-worker` |
| `sc-equiv-search` | the same and `sc-sat`, `sc-check`, `sc-kernel` |
| `sc-equiv` | `sc-api`, `sc-worker`, `sc-kernel` |
| `sc-equiv-cert` | nothing |

Forbidden, directly, through any crate or as a dev-dependency: `sc-synth`, `sc-libbuild` (its function module builds the cell AIGs that mapping uses), `sc-frontend`, `sc-floorplan`, `sc-place`, and `sc-app` and every crate above it. `sc-timing` analyses only and is on no list.

Some crates are used in part. For these `xtask/layers.toml` (`[isolated.equiv.paths.<crate>]`) lists the only paths, after the crate name, that the sources of a group crate may use. The scan is one token scan for every such crate: each mention of the name, in code, comments and strings, must be directly followed by `::` and a listed path, and a `use` tree is read item by item. A rename (`use sc_word as w;`, `extern crate`), a glob, `self`, the bare name, a root re-export that is not listed and the import of a module that only leads to a listed path (`use sc_io::verilog;`) all fail, and so does a manifest dependency that renames the crate. A crate with an empty list may not be named at all.

- `sc-word`: the text reader (`text`), the IR data types (`WordIr`, `OpKind`, `OpSpec`, `Pred`, `Reset`, `ResetKind` and the ids) and the codes. The evaluators, the verifier, the register name helpers and their root re-exports are not listed.
- `sc-db` is read only: `Design` and the `design`, `view` and `tables` modules. `Db`, `Txn`, the journal, `flatten`, `unflatten`, `uniquify` and the library function model are not listed.
- `sc-check`: `patterns` and `Patterns`. The two-valued comparison (`check_comb`, `OutStatus`, `sweep`), the simulation and the encoder are not listed.
- `sc-sat`: the solver interface and its types. The benchmark sets and the backend module are not listed.
- `sc-kernel`: the job runner (`Job`, `Progress`, `guard`) and its context (`Ctx`, `Env`, `TaskKey`). The data-parallel helpers, commit rounds, random streams and backends are not listed.
- `sc-io`: spans and the Verilog and Liberty readers with their parse models, spelled out (`verilog::read`, `verilog::Netlist`, `liberty::expr`). The Verilog loader, the writers and the other formats are not listed.
- `sc-frontend` and `sc-bit`: no path at all. The search reaches the Bit IR only through `sc-check`.

Edges are judged where they are reached, per crate, not as one closure of the group: `sc-equiv` to `sc-check` fails, while `sc-equiv` to `sc-equiv-search`, which uses `sc-check`, passes. The shared crates have lists of their own (`[isolated.equiv.shared]`), so `sc-worker` to `sc-frontend`, `sc-io` to `sc-libbuild`, `sc-slang` to `sc-frontend` or `sc-check` to `sc-synth` fails for every crate that reaches them.

## Three checks

`cargo xtask layers`, part of `cargo xtask ci`, enforces the rule three times.

1. The edges. For each `sc-equiv*` crate it takes the crate's own normal, build and dev dependencies and judges them against the crate's list; then it follows the normal and build edges of each crate outside the group that the crate reaches and judges them against the `shared` list of that crate. A crate of the group is not entered: its own list judges it. A dev-dependency counts only for the crate itself, so the dev-dependencies of `sc-db` do not. A closed crate (`sc-equiv-cert`) reaches no workspace crate at all.
2. The source scan of names. It reads the `Cargo.toml` and every `.rs` file under `src`, `tests`, `benches` and `examples` of each group crate, comments and strings included. Every name of the form `sc_...` must be a group crate or on the list of the crate (in `sc-equiv-cert` only `sc_equiv_cert`). Every name of the form `sc-...`, which covers paths such as `crates/sc-...`, must be too. An `include!`, `include_str!`, `include_bytes!` or `#[path]` must name a plain string literal that stays inside the crate.
3. The token scan of paths. It reads every file of the group crates, expands the `use` trees, and fails on every mention of a crate with a `paths` rule that is not an allowed path, and on every manifest rename of such a crate. The scan reads text, so the manifest edges are the hard gate.

Tests seed each failure on the real table: every forbidden crate as a direct, dev and build edge of every group crate, `sc-word` outside `sc-equiv-word`, `sc-sat`, `sc-check` and `sc-bit` outside the search, `sc-equiv` to `sc-check`, the shared crates growing forbidden edges, `sc-equiv-cert` on a workspace crate, each path rule, a package that has a workspace crate's name but is no member, and a new crate that no list names.

## Values

The model has two rails and no z rail. A run-time value is 0, 1 or x, with the operator semantics of IEEE 1800-2023 [@ieee1800-2023]. The synthesis reading of IEEE 1364.1-2002 clause 5.5 [@ieee1364-1-2002, p. 13] decides the rest: x as a primary on the right side of an assignment is a don't care, `===` and `!==` are `==` and `!=`, and `casez`, `casex`, `case inside` and `==?` with a constant right operand take their wildcards as constant masks. An x bit of a case selector or label is an unknown 0 or 1: the result merges the values of every item that some value of the unknown bits takes. A z may only come from a three-state driver; a z that reaches other logic, or a constant x or z in a label bit that no wildcard covers, is refused. Wildcard labels that cannot overlap (a bit that both test has different constant values) are decided without enumeration; a group of labels that may overlap enumerates the possibly-x selector bits it tests, at most 12, and a larger group is refused (`EQV0313`).

The verifier refuses a combinational loop (`EQV0303`) by the rule of the Word IR format page. A cycle of signals that passes no instance is a loop. A cycle through an instance is a loop only if a cycle of bits exists, decided with a summary of each callee (which output bits each input bit reaches). A summary is built once per module, only for callees that an instance on a cycle needs, and only over the signals and instances on a combinational path from an input to an output of the callee,, which costs one linear pass over its word graph, so a large memory behind registers costs nothing. A library cell reads, for each output, the inputs its library lists; without a list, or when the list names an input that the instance does not bind, an output reads every input. Registers and latches cut every path, and so do the enable and test enable of a clock gate.

A bit graph of more than 2^27 nodes or 2^27 edges, or a summary of more than 2^26 words, ends the check with `EQV0321`. Every set that a summary holds counts against the word bound while it is built, with four words of overhead for each set; a class counts one word for each pair of a port and a bit. A callee past a bound is read as every input in every output, which only adds edges: a cycle through such an instance is reported with `EQV0321`, and every other cycle is decided exactly. The one known quadratic case is a prefix op: an adder of N bits has N(N+1)/2 pairs. Measured on an AMD Ryzen 7 7700, an adder summary takes 8.7 million words and 0.34 s at 4096 bits, 34.6 million words and 1.7 s at 8192 bits, and passes the bound between 8192 and 12288 bits (about 11400 bits by the fit 0.52 N^2). The summary stores explicit pairs, not intervals.

## One clock

A run has one clock port of the top module and one edge, or no clock (a purely combinational design). One step is one cycle. The hierarchy is inlined, and the clock is traced through instance ports, identity copies and recognised clock gates; a register on the inverse of a clock net is the register on the other edge, and a latch enabled by the inverse at a high level is the latch enabled by the clock at a low level. Every register must be on a traced net at the edge of the run (`EQV0317`); a clock that passes through other logic is refused (`EQV0318`) and so is a clock or gated clock read as data, including by an input of a library cell (`EQV0316`).

The controls of a register act in this order, highest first: the asynchronous reset (the output is the reset value in the step where it is active, and the stored value is the reset value), the edge of a clock gate, the synchronous reset (it loads at the next step whatever the enable), the enable. An x control merges the two values it chooses between: a bit is defined only where both agree (IEEE 1800-2023 11.4.11 Table 11-20). A register without an initial value starts at x on the gold side and at a free value on the implementation side. The data and every control of a register, the data of a latch and the enables of a clock gate are logic: a z that reaches one is refused (`EQV0311`) like a z into any operator. The z analysis follows z constants and three-state drivers through the nodes. When the model has a z source (a three-state driver, or a z constant that reaches more than a wildcard label bit), the top inputs and the outputs of library cells are taken as possibly z, because a z can enter there; the stored value of a register or latch never is, because a z on its data is refused. A three-state driver is refused (`EQV0320`) until its blaster is written. The output of a library cell instance is an unconstrained, defined value in each step; it is not a port, so a miter never shares it between the gold and the implementation side. An asynchronous reset that depends on its own register through combinational logic is refused (`EQV0322`).

A latch is accepted only as the latch of a standard clock gate: transparent while the clock is low (positive edge runs), data is the enable, output read only by `and` nodes with that clock. It holds no state across steps; the gated clock has an edge in a step exactly when the enable is 1 in that step, and the enable of a net is the and of the enables of the gates on its way. A clock gate node is enabled by `en | te`, for either edge. Every other latch is refused (`EQV0314`).

## Pages, in reading order

1. [Slang settings](/design/equivalence-check/slang-settings/): the settings the frontend gives slang, and the driver flag for each, so that the check elaborates the same design.
2. [RTL mapping](/design/equivalence-check/rtl-mapping/): how gold is read, the inventory of slang AST kinds and the construct table.
