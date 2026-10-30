# sc-equiv

## Purpose

Layer 3, see `xtask/layers.toml`. The run API of formal equivalence: inputs, verdict, certificate and trace outputs, budgets, the `Runner` trait and the `EQV` codes (`EQV0001` to `EQV0099`). `ALL_CODES` lists its code tables and those of `sc-equiv-rtl`, `sc-equiv-word` and `sc-equiv-model`; `sc_app::codes::registered()` registers them. `sc-app` depends on this crate only.

## Dependency rule

- It may depend on the crates of its group: all six other `sc-equiv-*` crates, on external crates that pass `cargo deny`, and outside the group on `sc-worker` and `sc-kernel` (the runner and the jobs; the process helpers and the `Job` of the kernel) and on `sc-api` (the `json` module). `sc-alloc-probe` is allowed as a dev-dependency only. Its list is in `[isolated.equiv.allow]` of `xtask/layers.toml`.
- It reaches `sc-check` only through `sc-equiv-search`: a direct edge fails, the same edge through the search passes.
- Forbidden, directly, through any other crate or as a dev-dependency: `sc-synth`, `sc-libbuild`, `sc-frontend`, `sc-floorplan`, `sc-place`, `sc-app` and every crate above it (`sc-cli` and the UI crates). The rule is default deny: any workspace crate that the lists of `xtask/layers.toml` do not name is forbidden too, `sc-timing` among them.
- Three checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the edges of every `sc-equiv*` crate (its own normal, build and dev edges against its list, then the edges of each crate outside the group that it reaches against the list of that crate, so a shared crate that gains an edge to a forbidden crate fails), a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the list of the crate, and for `include!` or `#[path]` that leave the crate, and a scan of the Rust sources for the banned paths of the table.
- This crate may not use `sc-word`, `sc-check`, `sc-sat`, `sc-bit`, `sc-slang`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/sc-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- It may use `sc-worker` and `sc-kernel` only as `xtask/layers.toml` lists, and for the paths of that file only.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv`
- Tests that need both `sc-equiv-model` and `sc-equiv-search` live in `tests/` of this crate, never in `sc-equiv-model`.
- Feature `testing` holds `FakeRunner` (answers from a table, panics on a call not in it), `CountingMeter` and the other fakes and `fuzz_one` entry points for other tests.
- Design pages: `design/equivalence-check/index.md`.
