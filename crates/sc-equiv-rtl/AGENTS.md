# sc-equiv-rtl

## Purpose

Layer 3, see `xtask/layers.toml`. The RTL side: the slang AST JSON reader, the own mapping rules into the equivalence model (`map/`), the construct table and the driver of the pinned slang binary. Codes `EQV0100` to `EQV0199`. The mapping is written from the IEEE 1800 text and the spec, never from Yosys output, the slang worker exchange or the Word IR.

## Dependency rule

- It may depend on the crates of its group: `sc-equiv-model`. It may also depend on external crates that pass `cargo deny`, and on `sc-api`, `sc-core`, `sc-io`, `sc-db` and `sc-alloc-probe` (tests only) (`sc-mmap` only through `sc-db`, never directly).
- Forbidden, directly or through any other crate: `sc-frontend` (and `workers/slang`), `sc-word`, `sc-bit`, `sc-synth`, `sc-check`, `sc-sat`, `sc-kernel`, `sc-worker`, `sc-libbuild`, `sc-timing`, `sc-floorplan`, `sc-place`, `sc-app`, `sc-cli` and the UI crates.
- Two checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the dependency closure of every `sc-equiv*` crate, dev-dependencies of the crate itself included, and a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the allowed set, and for `include!` or `#[path]` that leave the crate.
- Briefs for this crate contain no frontend, Word IR, Bit IR or synthesis code. Do not open `crates/sc-frontend`, `crates/sc-word`, `crates/sc-bit`, `crates/sc-synth`, `crates/sc-check`, `crates/sc-sat` or `workers/`.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-rtl`
- Feature `testing` holds `fuzz_one` and fakes.
- Every mapping module exports `SUPPORTED` (`sc_api::coverage::Construct` rows, `Supported` or `Ignored`, enum as context and value as name); `constructs()` is the inventory `data/slang-kinds.tsv` with the listed kinds `Supported` and the rest refused (`EQV0101`). Regenerate the inventory with `cargo xtask equiv kinds` under `nix develop .#synth`.
- Design pages: `design/equivalence-check/index.md`.
