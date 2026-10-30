# sc-equiv-word

## Purpose

Layer 3, see `xtask/layers.toml`. Maps the Word IR (read with sc-word's text reader) onto the equivalence model; the mapping and its semantics are this crate's own code. Codes `EQV0200` to `EQV0299`.

## Dependency rule

- It may depend on the crates of its group: `sc-equiv-model`. It may also depend on external crates that pass `cargo deny`, and on `sc-api`, `sc-core`, `sc-io` and `sc-db` (`sc-mmap` only through `sc-db`, never directly).
- It is the only crate of the group that may depend on `sc-word` (the `[isolated.equiv.grant.sc-equiv-word]` table of `xtask/layers.toml`), for the text reader (`text::parse`), the data types of the IR and the codes. The source scan accepts only the paths of that table after the crate name; the evaluators, the verifier (with its cycle check and one-hot provers) and the register name helpers (`seqname`, `bit_names`) are not on it and fail the scan. The mapping checks the bit-level cycle rule and the register name bits itself.
- Forbidden, directly or through any other crate: `sc-frontend` (and `workers/slang`), `sc-bit`, `sc-synth`, `sc-check`, `sc-sat`, `sc-kernel`, `sc-worker`, `sc-libbuild`, `sc-timing`, `sc-floorplan`, `sc-place`, `sc-app`, `sc-cli` and the UI crates.
- Two checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the dependency closure of every `sc-equiv*` crate, dev-dependencies of the crate itself included, and a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the allowed set, and for `include!` or `#[path]` that leave the crate.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-word`
- Design pages: `design/equivalence-check/index.md`.
