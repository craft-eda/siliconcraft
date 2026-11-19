---
title: Crate layering
description: Which crates read file formats, which crates may depend on them, and why algorithm crates do not.
---

The crates are in layers (`xtask/layers.toml`): a crate depends only on lower layers. On top of that, file formats have a rule of their own, so that an algorithm crate does not rebuild or retest when a reader changes.

## Decision

Crates that read or write a file format are readers (`[readers] crates` in `xtask/layers.toml`). Today that is `sc-io`, `sc-liberty`, `sc-verilog`, `sc-bookshelf`, `sc-routefmt` and `sc-gds`. A reader may be used as a normal or build dependency only by the crates in `[readers] users`: the application and its front ends, the library builder, the equivalence crates that read Liberty and Verilog, and the repository tooling that needs the stack. Every other crate may name a reader only as a dev-dependency, for its tests. `cargo xtask layers` checks it, and its message names the edge: `sc-timing depends on the reader sc-io; use it as a dev-dependency or add sc-timing to [readers] users`.

Text helpers that a reader and an algorithm crate both need live in a crate that is not a reader. `sc-text` (layer 0, depends only on `sc-core` for the hierarchy separator) holds the step-counted wildcard matcher (`sc_text::glob`) and numbers that keep their source lexeme (`sc_text::num`). `sc-io` uses them through crate-private aliases and does not re-export them.

What every reader shares lives in `sc-format` (layer 0, depends on `sc-api`): byte spans (`Span`, `Spanned`), `ReadResult`, `check_len`, `MAX_DEPTH`, the construct table helpers with the inventory parser, coverage report and `Tally`, and the file access codes `IO0001` to `IO0003`. A crate that needs one of these takes `sc-format` instead of `sc-io`. A format crate needs no other shared code. The folded-diagnostic tally of the LEF and DEF readers (`Folds`) is in `sc-io`. Because the equivalence crates reach `sc-format`, its external crate (`serde_json`) is on `[isolated.equiv.shared-external]` with those of every other crate they reach.

| Crate | Layer | Role |
|---|---|---|
| `sc-text` | 0 | wildcard matcher, `Num` |
| `sc-format` | 0 | spans, read result, coverage helpers, `IO` codes |
| `sc-testdata` | 0 | kit paths and fixtures for tests; dev-dependency only; never reached by the equivalence group |
| `sc-liberty` | 1 | the Liberty reader and its parse model; reader |
| `sc-verilog` | 1 | the Verilog reader and its parse model; reader; `sc-format` with `testing` is its only dev-dependency |
| `sc-bookshelf` | 1 | the Bookshelf reader, its parse model and the masters of a design; reader |
| `sc-routefmt` | 1 | the route guide and ISPD 2008 global routing readers and the route writer; reader; no database |
| `sc-gds` | 1 | the GDS records, the layer map reader, the cell stream scanner and a reader of elements for tests; reader; external crate `roxmltree` |
| `sc-io` | 2 | readers, loaders and writers of the other file formats; reader |
| `sc-timing`, `sc-synth` | 3 | algorithms; `sc-io` only as a dev-dependency |

The Liberty reader is its own crate, `sc-liberty` (layer 1, depends on `sc-api`, `sc-format`, `sc-text` and `winnow`, never on the database). The equivalence crates read Liberty from it, and `sc-libbuild` maps its parse model into library data. Its tests and the fuzz seeds are in the crate. `sc-liberty` and its external crate `winnow` are on `[isolated.equiv.shared]` and `[isolated.equiv.shared-external]`.

The Verilog reader is `sc-verilog` (layer 1, depends on `sc-api` and `sc-format`). `sc-io` keeps the loader and the writer, which use the database, and reaches the reader through crate-private aliases. The equivalence group uses `sc-liberty` and `sc-verilog` and never `sc-io`: `sc-io` is on `forbidden` and has an empty path rule, `dev-allow` holds only `sc-alloc-probe`. `sc-io` is on neither `[isolated.equiv.shared]` nor `[isolated.equiv.shared-external]`; `sc-db` is on both because `sc-kernel` and `sc-word` reach it. `sc-verilog` is on `[isolated.equiv.shared]` and has no external crate.

The Bookshelf reader is `sc-bookshelf` (layer 1, depends on `sc-api`, `sc-core`, `sc-format` and `sc-text`). `sc-io` keeps the loader and the writer and reaches the scanner, the model and the masters through crate-private aliases. The placer and the Steiner tree crate read Bookshelf files in their tests, so they take `sc-bookshelf` as a dev-dependency only (the placer also takes `sc-io` for the loader); `sc-steiner` does not depend on `sc-io`, so a change in `sc-io` does not select it. The library builder takes `sc-bookshelf` for the masters and for `scale_advice`, which raises no code and uses the unit types of `sc-core`, so `sc-bookshelf` depends on `sc-core`. The loader keeps `site_size`, which raises `BKS0105`.

The route guide reader and the ISPD 2008 problem and route formats are `sc-routefmt` (layer 1, depends on `sc-api` and `sc-format`). `sc-io` does not use them: the application reads guides from this crate, and the benchmark tooling reads ISPD 2008 problems from it.

The GDS parts that need no database are `sc-gds` (layer 1, depends on `sc-api`, `sc-format` and `roxmltree`): the record encoding, the layer map reader, the cell scanner and the reader of elements for tests. `sc-io` keeps the plan and the chunk encoder (`gds/write.rs`), which read the design, and reaches the records, the layer map and the scanner through crate-private aliases. `GDS0001` to `GDS0007` and `GDS0010` are in `sc-gds` and the writer imports `GDS0004`, `GDS0007` and `GDS0010`; a range rule checks the split.

The test data that several crates share is `sc-testdata` (layer 0, no dependencies): the kit paths read from the `SC_*` variables, and the fixtures of `crates/sc-io/testdata/`, which it includes with `include_str!`. The files stay where the help examples and the guide name them. A crate takes it as a dev-dependency only; the equivalence group never reaches it, so it has no `shared` entry.

## Evidence

The timer and the synthesis crate use one thing from the readers' text code: the wildcard matcher (`glob::Pattern`). It lives in `sc-text`, so neither crate has a normal edge to `sc-io`. Their other uses of `sc-io` are in tests: `sdc::read`, `sdc::PortNames` and `verilog::{read, load, write}`, which are dev-dependencies. Their test data comes from `sc-testdata`. A change in `sc-io` no longer reaches the libraries of `sc-timing`, `sc-synth` or `sc-opt` (`sc-opt` reaches `sc-io` only through `sc-synth`). Measured as lines of Rust in `src/` (`find crates/<crate>/src -name '*.rs' | xargs cat | wc -l`): `sc-timing` 79k, `sc-synth` 46k and `sc-opt` 6.5k lines are not rebuilt, and not checked by clippy, for a change in a reader. Their test builds still run, because a reader change can change a test input.

The matcher and the number type are small (two files, whose only dependency is `sc-core`) and change rarely. `coverage.rs`, which changes often, is in `sc-format`, so a change to it does not touch `sc-text`.

## What would change it

A reader that grows a user outside the list needs an entry in `[readers] users` with a reason in the pull request. If tests of an algorithm crate need the readers so widely that the dev edge decides the build cost, the tests can move to a crate above the readers; that is a decision for the owner, taken from a measurement of the rebuild.
