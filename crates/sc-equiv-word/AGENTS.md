# sc-equiv-word

## Purpose

Layer 3, see `xtask/layers.toml`. Maps the Word IR (read with sc-word's text reader) onto the equivalence model; the mapping and its semantics are this crate's own code. Codes `EQV0200` to `EQV0299`.

## Dependency rule

- It may depend on the crates of its group: `sc-equiv-model`, on external crates that pass `cargo deny`, and outside the group on `sc-api`, `sc-core`, `sc-aiger`, `sc-io` and `sc-word`. `sc-alloc-probe` is allowed as a dev-dependency only. Its list is in `[isolated.equiv.allow]` of `xtask/layers.toml`.
- `sc-word` only for the paths of `[isolated.equiv.paths.sc-word]` in `xtask/layers.toml`: `text` (the reader), the IR data types (`WordIr`, `OpKind`, `OpSpec`, `Pred`, `Reset`, `ResetKind` and the ids) and `codes`. The evaluators, the verifier (with its cycle check and one-hot provers), the register name helpers (`seqname`, `bit_names`) and their root re-exports are not on the list and fail the scan; so does a rename of the crate or an import of a module. The mapping checks the bit-level cycle rule and the register name bits itself.
- Forbidden, directly, through any other crate or as a dev-dependency: `sc-synth`, `sc-libbuild`, `sc-frontend`, `sc-floorplan`, `sc-place`, `sc-app` and every crate above it (`sc-cli` and the UI crates). The rule is default deny: any workspace crate that the lists of `xtask/layers.toml` do not name is forbidden too, `sc-timing` among them.
- Three checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the edges of every `sc-equiv*` crate (its own normal, build and dev edges against its list, then the edges of each crate outside the group that it reaches against the list of that crate, so a shared crate that gains an edge to a forbidden crate fails), a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the list of the crate, and for `include!` or `#[path]` that leave the crate, and a scan of the Rust sources for the banned paths of the table.
- This crate may not use `sc-check`, `sc-sat`, `sc-bit`, `sc-slang`, `sc-worker`, `sc-kernel`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/sc-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- It may use `sc-word` only as `xtask/layers.toml` lists, and for the paths of that file only.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Mapping

- `to_model` returns a `Verified` model: the verifier of the model has accepted it. Tests that need the mapping before the verifier use the private `map_ir` (unit tests in `src/to_model.rs`).
- A Word latch becomes a model `Latch` with a high enable, and a falling edge register has `not clk` as its clock. The model's one-clock encoding reads both as the other level of the clock and the other edge, and accepts only the latch of a standard clock gate.
- Selects are emitted as `Mux` with the condition form.
- Register flags and the predicate of an `icmp` are read with `WordIr::reg_shape` and `WordIr::icmp_pred` of `sc-word`, not from the attribute words. A shape the verifier of the Word IR would refuse is `EQV0216`.
- `cycles.rs` follows the bounds of the format page; `Bounds` is a parameter so tests can use small ones.
- `read_text` calls `text::parse_with` with `text::Detached`, a region sink that stores nothing. The group never opens a `Db` or a `Txn` (`sc-db` has no `Db` or `Txn` on its path list in `xtask/layers.toml`).

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-word`
- Design pages: `design/equivalence-check/index.md`.
