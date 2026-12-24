# sc-equiv-cert

## Purpose

Layer 3, see `xtask/layers.toml`. The certificate stage: the driver and judge of the pinned certificate checker certifaiger (`certifaiger`), the own split checker (`aiger` reader, `check` obligations, `solver` with CaDiCaL and lrat-trim as processes) and the checker of a proof by cones (`cones`). It raises no codes; `sc-equiv` maps its results.

## Rules

- The own checker decides by default. certifaiger is the independent oracle: the own checker must agree with it (verdict and failed checks) on every small model; `tests/it/agree.rs` runs both.
- The reader never panics on file content and never allocates by a count read from the file.
- Extensions beyond the reference checks (hypothesis cut, chunking, structural shortcut, sweep merge) are trusted logic: each needs a test that it cannot turn a rejection into an accept.
- `cones/` repeats a proof of the engine `cones` of `sc-equiv` (page `design/equivalence-check/cones.md`). `design.rs` makes the claims and unrolls the reset phase, `file.rs` has the formats of the three files with reader and writer, `proof.rs` checks the steps, `cnf.rs` writes the questions for the solver, `poly.rs` adds up words, `closed.rs` reads the claims into the proved classes, `fact.rs` makes the claims for the states in which facts about flops hold, `logic.rs` has the graph and its folds. Trusted are all of them; the certificate is not:
  - A step is checked with the classes by the steps before it only (`Proof::find` with the number of the step). A read of a later class makes the induction over the list wrong.
  - Every clause of a CNF is true for all values of the leaves, given the steps before the first claim in it, or stands behind the guard of a claim. A claim set apart is proved alone from everything before it.
  - The checker takes no list of claims from the certificate. `Design::new` compares the list of literals with the counts of the models.
  - `choice.rs` checks the values that a certificate chooses for undefined bits. A value for any other input, or a second one for a bit, makes a claim about less than it has to say: that is a wrong accept. The claims are asked with free values first, and those that need a choice are counted.
  - A fact about flops (`Certificate::facts`) is a claim: `Design::points` makes its point for every point that reads it, also through an entry (`Design::fact_of`), and `Phase` asks each point that rests on a fact again while the fact does not hold. A new place that reads a flop needs both. The unrolled logic assumes no fact, and a chosen value reads the flop itself.
  - A leaf has a name, and two leaves with one name are one variable. Anything that is not known is a refusal.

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
- `tests/it/cones.rs`: the checker of a proof by cones on designs and proofs written by hand, with a seeded error for each rule and each part of the files. `tests/it/cones_facts.rs`: the same for facts about flops, with a design for each place that assumes one. `tests/it/cones_fuzz.rs`: random steps of every rule against the truth tables (`SC_CONES_RUNS`). Random errors against the exact answer are in `cones_random.rs` of `sc-equiv`.
- `agree.rs` also checks register maps of the engine `cones` as invariants of the miter (`cone-map-{ok,wrong}*.aig`, written by `cone_map_fixtures_are_current` in `sc-equiv`): the right ones are accepted by both checkers, the wrong ones rejected by both.
- Design pages: `design/equivalence-check/index.md`, `design/equivalence-check/certificates.md`, `design/equivalence-check/cones.md`.
