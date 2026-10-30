# sc-equiv-rtl

## Purpose

Layer 3, see `xtask/layers.toml`. The RTL side: the slang AST JSON reader, the own mapping rules into the equivalence model (`map/`), the construct table and the driver of the pinned slang binary. Codes `EQV0100` to `EQV0199`. The mapping is written from the IEEE 1800 text and the spec, never from Yosys output, the slang worker exchange or the Word IR.

## Dependency rule

- It may depend on the crates of its group: `sc-equiv-model`, on external crates that pass `cargo deny`, and outside the group on `sc-api`, `sc-core`, `sc-aiger`, `sc-io`, `sc-slang` and `sc-worker`. `sc-alloc-probe` is allowed as a dev-dependency only. Its list is in `[isolated.equiv.allow]` of `xtask/layers.toml`.
- `sc-slang` is the one home of the settings, the knobs and the request of the slang worker; `sc-frontend` is forbidden and no path of `sc_frontend` is allowed.
- Forbidden, directly, through any other crate or as a dev-dependency: `sc-synth`, `sc-libbuild`, `sc-frontend`, `sc-floorplan`, `sc-place`, `sc-app` and every crate above it (`sc-cli` and the UI crates). The rule is default deny: any workspace crate that the lists of `xtask/layers.toml` do not name is forbidden too, `sc-timing` among them.
- Three checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the edges of every `sc-equiv*` crate (its own normal, build and dev edges against its list, then the edges of each crate outside the group that it reaches against the list of that crate, so a shared crate that gains an edge to a forbidden crate fails), a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the list of the crate, and for `include!` or `#[path]` that leave the crate, and a scan of the Rust sources for the banned paths of the table.
- This crate may not use `sc-word`, `sc-check`, `sc-sat`, `sc-bit`, `sc-kernel`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/sc-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- It may use `sc-slang` and `sc-worker` only as `xtask/layers.toml` lists, and for the paths of that file only.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-rtl`
- Feature `testing` holds `fuzz_one` and fakes.
- Every mapping module exports `SUPPORTED` (`sc_api::coverage::Construct` rows, `Supported` or `Ignored`, enum as context and value as name); `constructs()` is the inventory `data/slang-kinds.tsv` with the listed kinds `Supported` and the rest refused (`EQV0101`). Regenerate the inventory with `cargo xtask equiv kinds` under `nix develop .#synth`.
- Design pages: `design/equivalence-check/index.md`.
