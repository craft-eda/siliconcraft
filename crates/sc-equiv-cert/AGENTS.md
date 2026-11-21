# sc-equiv-cert

## Purpose

Layer 3, see `xtask/layers.toml`. The certificate stage: the driver and judge of the pinned certificate checker certifaiger (`certifaiger`), and the own split checker (`aiger` reader, `check` obligations, `solver` with CaDiCaL and lrat-trim as processes). It raises no codes; `sc-equiv` maps its results.

## Rules

- The own checker decides by default. certifaiger is the independent oracle: the own checker must agree with it (verdict and failed checks) on every small model; `tests/it/agree.rs` runs both.
- The reader never panics on file content and never allocates by a count read from the file.
- Extensions beyond the reference checks (hypothesis cut, chunking, structural shortcut, sweep merge) are trusted logic: each needs a test that it cannot turn a rejection into an accept.

## Dependency rule

- This crate uses no workspace crate, dev-dependencies included (`closed` in `xtask/layers.toml`). `cargo xtask layers` fails on any workspace crate in its dependencies, and on any mention of another workspace crate in its code. Only `sc_equiv_cert` may appear as a workspace crate name in its sources.
- Do not open `crates/sc-frontend`, `crates/sc-synth`, `crates/sc-word`, `crates/sc-bit`, `crates/sc-check`, `crates/sc-sat` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-cert` (an in-process DPLL stands in for the solver).
- `nix develop .#synth -c cargo nextest run -p sc-equiv-cert agree --run-ignored only`: agreement with the pinned certifaiger, real tools.
- `agree.rs` also checks the certificates of the hold-constant sign-off fixtures (`hold-*.{model,witness}.aig`, written by `hold_cert_fixtures_are_current` in `sc-equiv`; `SC_UPDATE_FIXTURES=1` rewrites them): both checkers must accept each.
- `agree.rs` also checks the certificates of the runs with held inputs (`scan-*.{model,witness}.aig`, written by `scan_cert_fixtures_are_current` in `sc-equiv`; `SC_UPDATE_FIXTURES=1` rewrites them): both checkers must accept each.
- `agree.rs` also checks the don't-care certificates (`dc-reg*.aig`, written by `dont_care_cert_fixtures_are_current` in `sc-equiv`): the guarded witness is accepted by both checkers, the unguarded one rejected by both with the same failed checks.
- `agree.rs` also checks the extra-gate certificates (`cone-extra-{ok,wrong}.*.aag`, written by `cone_cert_fixtures_are_current` in `sc-equiv`): a witness gate that is not a model gate; the right definition is accepted by both checkers, the wrong one rejected by both.
- Design pages: `design/equivalence-check/index.md`, `design/equivalence-check/certificates.md`.
