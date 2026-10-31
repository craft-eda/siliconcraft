# sc-equiv-model

## Purpose

Layer 3, see `xtask/layers.toml`. The equivalence model: the IR, the x rules, bit-blasting, the sequential rules, clock gate recognition, the miter and the cover model, and library cell models. Codes `EQV0300` to `EQV0399`.

## Dependency rule

- It may depend on the crates of its group: `sc-equiv-aig`. It may also depend on external crates that pass `cargo deny`, and on `sc-api`, `sc-core`, `sc-io`, `sc-db` and `sc-alloc-probe` (tests only) (`sc-mmap` only through `sc-db`, never directly).
- Forbidden, directly or through any other crate: `sc-frontend` (and `workers/slang`), `sc-word`, `sc-bit`, `sc-synth`, `sc-check`, `sc-sat`, `sc-kernel`, `sc-worker`, `sc-libbuild`, `sc-timing`, `sc-floorplan`, `sc-place`, `sc-app`, `sc-cli` and the UI crates.
- Two checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the dependency closure of every `sc-equiv*` crate, dev-dependencies of the crate itself included, and a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the allowed set, and for `include!` or `#[path]` that leave the crate.
- Briefs for this crate contain no frontend, Word IR, Bit IR or synthesis code. Do not open `crates/sc-frontend`, `crates/sc-word`, `crates/sc-bit`, `crates/sc-synth`, `crates/sc-check`, `crates/sc-sat` or `workers/`.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-model`
- It never uses `sc-equiv-search`. Feature `mutation-controls` turns on the seeded rule mutations, for the mutation control tests only.
- Design pages: `design/equivalence-check/index.md`.

## Encodings and rules

- Two encodings: `Dual` (gold: a value literal and an x literal per bit, IEEE 1800 four-state tables) and `Two` (impl: two-valued, the x literal is `Lit::FALSE`, every x source is a free value).
- Propagation is exact per the rule of the semantics page, never more and never less x. `Rules::exact()` is the only rule set that ships.
- Feature `mutation-controls` turns on `Rules::mutated(Mutation)` for the mutation control tests. It is enabled only through dev-dependency edges (Task 24 checks it), never by a normal dependency of `sc-equiv` or `sc-app`.
- Values are 0, 1 and x on two rails, no z rail: the synthesis reading of IEEE 1364.1-2002 clause 5.5 (p. 13; `casex` and `casez` in annex B.8 and B.9) with the operator semantics of IEEE 1800-2023. x as a right-hand primary is a don't care; `===` and `!==` are `==` and `!=`; wildcards are per-label masks of `Op::Select` and the constant pattern of `Op::WildEq`; a z may only come from `Op::Tristate`, and a z reaching other logic is refused.
- `verify` raises `EQV0301` to `EQV0310`, `EQV0312` and `EQV0321`. Its loop check (`EQV0303`) follows the format page rule: word-level cycles first, then bit level inside a cycle through instances. Registers, latches and the `en` and `te` of a clock gate cut every path.
  - A callee gets one summary per module (classes of input bits that reach the same output bits), built only when an instance on a cycle needs it (directly or below such a callee) and only over its cone, the signals and instances on a combinational path from an input to an output. It is never built per instance.
  - `InstTarget::Cell` carries the library dependencies of its outputs (`CellTarget::deps`); without them, or when a list names an input the instance does not bind, the output reads every input.
  - The bounds are `Limits::nodes`, `Limits::edges` and `Limits::summary_words`. A summary counts every live set of output bits (with a fixed overhead for each) against the last while it is built, and a union counts only its result. Expanding an instance costs the pairs of the summary of its callee, so `K` instances of a callee with `P` pairs cost `K * P` edges.
  - A callee past a bound is read as every input in every output through a hub marked approximate (this only adds edges). A cycle that passes such a hub gives `EQV0321`; other cycles are decided exactly. `EQV0303` always means a loop that was shown.
  - Known cost: a prefix op (an adder) has a quadratic summary (every input bit reaches all higher output bits). The widest adder that fits the default bound is about 11400 bits. The summary stores explicit pairs, not intervals.
  - `verify_with` takes the bounds (node bound clamped below `u32::MAX`) and returns the bounds it used and a count of the work, for tests.
- The blasters in `src/blast/` raise no codes; they return a `Refusal`. `Refusal::diagnostic(module)` is the single place that maps a refusal to its code and message; a caller never maps by hand, and `Refusal::Internal` has none. It maps `Refusal::ZOperand` (a z reaching logic other than a three-state driver) and `Refusal::LabelXz` (a constant x or z in a label bit that no wildcard covers) to `EQV0311`, and `Refusal::SelectTooWide` (a group of overlapping wildcard labels that tests more possibly-x selector bits than the blaster enumerates) to `EQV0313`. `Refusal::Internal` is a bug or a missing piece, never a property of the design.
- `seq::clock_nets` and `seq::one_clock` raise `EQV0314` to `EQV0320` and `EQV0322` (latch not in the standard gate form, clock `none` with sequential items, clock or gated clock read as data, register on another clock or edge, clock through logic, clock port not found, encoder gave up, asynchronous reset in a loop with its own register) and map blaster refusals as above. `EQV0303` is raised by `verify`. One step is one cycle; the controls of a register act as: asynchronous reset, gate edge, synchronous reset, enable; an x control merges its two values. The output of a register with an asynchronous reset is a merge node, so all nodes go through one `blast::comb_with_z` call.
- `one_clock` checks the z map of `blast::comb_with_z` at the data and every control of a register, the data of a latch and the enables of a clock gate (`EQV0311`, named by the item). The map follows z constants and three-state drivers; when the model has any z source the top inputs and the outputs of library cells may be z, the stored value of a register never. At most 16 items are reported.
- `one_clock` refuses a three-state driver with `EQV0320`: the blaster for `Op::Tristate` is not written. A cell output is an AIG input that is not a port; a miter must never share it between gold and implementation.
