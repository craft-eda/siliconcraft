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
- `verify` raises `EQV0301` to `EQV0310`, `EQV0312` and `EQV0314`. Its loop check (`EQV0303`) follows the format page rule: word-level cycles first, then bit level inside a cycle through instances, with one summary per module (classes of input bits that reach the same output bits), never one per instance. Registers, latches and the `en` and `te` of a clock gate cut every path. `InstTarget::Cell` carries the library dependencies of its outputs (`CellTarget::deps`); without them, or when a list names an input the instance does not bind, the output reads every input. A summary counts every live set of output bits against `Limits::summary_words` while it is built (sets are sparse while small, interned, dropped when their last reader is done); past a bound the check gives `EQV0314`, never `EQV0303`. `verify_with` takes the bounds (node bound clamped below `u32::MAX`) and returns a count of the work, for tests.
- The blasters in `src/blast/` raise no codes; they return a `Refusal`. `Refusal::diagnostic(module)` is the single place that maps a refusal to its code and message; a caller never maps by hand, and `Refusal::Internal` has none. It maps `Refusal::ZOperand` (a z reaching logic other than a three-state driver) and `Refusal::LabelXz` (a constant x or z in a label bit that no wildcard covers) to `EQV0311`, and `Refusal::SelectTooWide` (a group of overlapping wildcard labels that tests more possibly-x selector bits than the blaster enumerates) to `EQV0313`. `Refusal::Internal` is a bug or a missing piece, never a property of the design.
