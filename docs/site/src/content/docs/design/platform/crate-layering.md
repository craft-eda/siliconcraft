---
title: Crate layering
description: Which crates read file formats, which crates may depend on them, and why algorithm crates do not.
---

The crates are in layers (`xtask/layers.toml`): a crate depends only on lower layers. On top of that, file formats have a rule of their own, so that an algorithm crate does not rebuild or retest when a reader changes.

## Decision

Crates that read or write a file format are readers (`[readers] crates` in `xtask/layers.toml`). Today that is `sc-io`, `sc-def`, `craft-lef`, `sc-sdc`, `craft-liberty`, `craft-verilog`, `sc-bookshelf`, `sc-routefmt`, `sc-gds`, `sc-spef` and `sc-blif`. A reader may be used as a normal or build dependency only by the crates in `[readers] users`: the application and its front ends, the library builder, the equivalence crates that read Liberty and Verilog, and the repository tooling that needs the stack. Every other crate may name a reader only as a dev-dependency, for its tests. `cargo xtask layers` checks it, and its message names the edge: `sc-timing depends on the reader sc-io; use it as a dev-dependency or add sc-timing to [readers] users`.

Text helpers that a reader and an algorithm crate both need live in a crate that is not a reader. `craft-text` (layer 0, depends only on `craft-core` for the hierarchy separator) holds the step-counted wildcard matcher (`craft_text::glob`) and numbers that keep their source lexeme (`craft_text::num`). `sc-io` uses them through crate-private aliases and does not re-export them.

What every reader shares lives in `craft-format` (layer 0, depends on `craft-api`): byte spans (`Span`, `Spanned`), `ReadResult`, `check_len`, `MAX_DEPTH`, the folded-diagnostic tally (`Folds`), the LEF/DEF version range helpers (`lefdef`), the construct table helpers with the inventory parser, coverage report and `Tally`, and the file access codes `IO0001` to `IO0003`. A crate that needs one of these takes `craft-format` instead of `sc-io`. Because the equivalence crates reach `craft-format`, its external crate (`serde_json`) is on `[isolated.equiv.shared-external]` with those of every other crate they reach.

| Crate | Layer | Role |
|---|---|---|
| `craft-text` | 0 | wildcard matcher, `Num` |
| `craft-format` | 0 | spans, read result, folds, version checks, coverage helpers, `IO` codes |
| `craft-testdata` | 0 | kit paths and fixtures for tests; dev-dependency only; never reached by the equivalence group |
| `craft-liberty` | 1 | the Liberty reader and its parse model; reader |
| `craft-verilog` | 1 | the Verilog reader and its parse model; reader; `craft-format` with `testing` is its only dev-dependency |
| `sc-def` | 1 | the DEF reader, its parse model and construct table; reader; no database |
| `craft-lef` | 1 | the LEF reader, its parse model and construct table; reader; no database |
| `sc-sdc` | 1 | the SDC reader, writer, parse model and construct table; reader; no database |
| `sc-bookshelf` | 1 | the Bookshelf reader, its parse model and the masters of a design; reader |
| `sc-routefmt` | 1 | the route guide, ISPD 2008 and ISPD 2024 global routing readers and the route writers; reader; no database |
| `sc-gds` | 1 | the GDS records, the layer map reader, the cell stream scanner and a reader of elements for tests; reader; external crate `roxmltree` |
| `sc-io` | 2 | database loaders, writers and mappers (DEF, Verilog, SDC, Bookshelf, GDS); reader |
| `sc-timing`, `sc-synth`, `sc-opt` | 3 | algorithms; readers only as dev-dependencies |

The Liberty reader is its own crate, `craft-liberty` (layer 1, depends on `craft-api`, `craft-format`, `craft-text` and `winnow`, never on the database). The equivalence crates read Liberty from it, and `sc-libbuild` maps its parse model into library data. Its tests and the fuzz seeds are in the crate. `craft-liberty` and its external crate `winnow` are on `[isolated.equiv.shared]` and `[isolated.equiv.shared-external]`.

The Verilog reader is `craft-verilog` (layer 1, depends on `craft-api` and `craft-format`). `sc-io` keeps the loader and the writer, which use the database, and reaches the reader through crate-private aliases. The equivalence group uses `craft-liberty` and `craft-verilog` and never `sc-io`: `sc-io` is on `forbidden` and has an empty path rule, `dev-allow` holds only `craft-alloc-probe`. `sc-io` is on neither `[isolated.equiv.shared]` nor `[isolated.equiv.shared-external]`; `craft-db` is on both because `craft-kernel` and `craft-word` reach it. `craft-verilog` is on `[isolated.equiv.shared]` and has no external crate.

The DEF reader is `sc-def` (layer 1, depends on `craft-api`, `craft-format` and `serde_json`), the LEF reader is `craft-lef` (layer 1, depends on `craft-api`, `craft-format`, `craft-text` and `serde_json`), and the SDC reader and writer are `sc-sdc` (layer 1, depends on `craft-api`, `craft-core`, `craft-format`, `craft-text` and `serde_json`). Each owns its own parse model and has no dependency on `craft-db`. `sc-libbuild` maps `craft-lef` into `craft-db` library rules, and `sc-io` keeps the database loaders, writers and mappers (DEF, Verilog, SDC, Bookshelf, GDS).

The Bookshelf reader is `sc-bookshelf` (layer 1, depends on `craft-api`, `craft-core`, `craft-format` and `craft-text`). `sc-io` keeps the loader and the writer and reaches the scanner, the model and the masters through crate-private aliases. The placer and the Steiner tree crate read Bookshelf files in their tests, so they take `sc-bookshelf` as a dev-dependency only (the placer also takes `sc-io` for the loader); `sc-steiner` does not depend on `sc-io`, so a change in `sc-io` does not select it. The library builder takes `sc-bookshelf` for the masters and for `scale_advice`, which raises no code and uses the unit types of `craft-core`, so `sc-bookshelf` depends on `craft-core`. The loader keeps `site_size`, which raises `BKS0105`.

The route guide reader, the ISPD 2008 problem and route formats and the ISPD 2024 resource, net and route formats are `sc-routefmt` (layer 1, depends on `craft-api` and `craft-format`). `sc-io` does not use them: the application reads guides from this crate, and the benchmark tooling reads ISPD 2008 problems from it.

The GDS parts that need no database are `sc-gds` (layer 1, depends on `craft-api`, `craft-format` and `roxmltree`): the record encoding, the layer map reader, the cell scanner and the reader of elements for tests. `sc-io` keeps the plan and the chunk encoder (`gds/write.rs`), which read the design, and reaches the records, the layer map and the scanner through crate-private aliases. `GDS0001` to `GDS0007` and `GDS0010` are in `sc-gds` and the writer imports `GDS0004`, `GDS0007` and `GDS0010`; a range rule checks the split.

The test data that several crates share is `craft-testdata` (layer 0, no dependencies): the kit paths read from the `SC_*` variables, and the fixtures of `crates/sc-io/testdata/`, which it includes with `include_str!`. The files stay where the help examples and the guide name them. A crate takes it as a dev-dependency only; the equivalence group never reaches it, so it has no `shared` entry.

## Command layer and the application core

Layer 4 is for command crates (a name that starts with an entry of `command-prefixes` in `[app]`, today `sc-cmd-`): a command body (params, output, metadata, the glue that reads several domain crates) and the `APP` codes only its commands raise. Items shared by several command crates and `sc-app` (`BuildId`, `ServedModel`, `--set` parsing, shared `APP` codes and the one-command test runner) live in `craft-cmd-base` (layer 4). A command crate defines no pass and no analysis. `sc-app` (layer 5) is the session, the registry, the flow runner, prepare and help, and it registers the command crates; `craft-cli`, `sc-server` and `craft-tcl` are layer 6 and the viewer crates layer 7. The equivalence group is the list `members` of `[isolated.equiv]`, not a name pattern. A workspace crate whose name starts with an entry of `prefixes` and is in neither `members` nor `not-members` (look-alikes outside the group, each with a reason) is an error, so a new checker crate with such a name cannot stay out of the group by being forgotten; a crate with another name is not caught, and is forbidden to the group as any crate that no list names. A name in a group table that is no workspace crate, and a workspace crate in `allow`, `closed` or `external` that is not a member, are errors too. Every workspace crate has a layer, or is named with a reason in `[no-layer]` (the tooling crates). The group may reach no crate on layer 4 or above (`forbidden-layer`). A pass, a subject or a check (`craft-pass`) lives in a domain crate on layer 2 or 3; a domain crate reads another domain through a trait of its own and the binding lives in the crate that may depend on both.

`cargo xtask layers` checks it (`[app]` in `xtask/layers.toml`, `xtask/src/layers/roles.rs`):

- The top-level files and folders of `crates/sc-app/src` are named in `modules` (they stay) or in `[app.pending]` (they move to a command crate or a domain crate, each with the slice that moves it). A new file that neither list names fails, and so does a listed name that does not exist, so a move deletes its entry in the same commit.
- A syntax scan of every crate that has a layer, outside `tests/` and `#[cfg(test)]` code, finds the impls of the role traits. `impl Command` or `ErasedCommand` of `craft_api` is allowed in a layer-4 crate, in `craft-api` (the blanket impl) and in the files that `commands` and `pending` name; `impl Pass`, `Subject` or `Check` of `craft_pass` is allowed in layers 2 and 3. The trait is resolved through `use` trees, renames, groups, globs, `extern crate` and full paths. A re-export of the trait under another crate's name is not followed; there is none, and adding one is a change of the table.
- The registry stamps each command with the crate whose entry registered it (`CrateEntry` in `craft-api`; the loop in `sc-app` calls `Registry::enter` before each entry, so a command crate cannot name itself). `sc-app` may register only `db.migrate` and the `pass.*` commands under its own stamp; any other command stamped `sc-app` is `APP0055`. The commands that have not moved yet are stamped `sc-app (pending)`. The stamp is not part of the schema hash or of a step key.

The scan reads about 1,500 files in parallel and takes about 2 seconds.

## Debts that may only shrink

`xtask/ratchet.toml` records debts that a rule now forbids (`cargo xtask ratchet`, run by `ci`). A new debt fails the check, and so does a paid one until the table is lowered, so the record never grows and never goes stale.

- std `HashMap` and `HashSet` outside test code: the iteration order of these types changes from run to run, so no output may depend on it. New code uses `craft_core::sorted::{SortedMap, SortedSet}` (hash lookup, iteration in key order), `BTreeMap` or an index map. The file list is the files that still name them.
- `unreachable_pub` is `warn` for the workspace. An item that is `pub` in a private module and not re-exported is `pub(crate)`. A crate root that still has such items carries an `allow(unreachable_pub)` and is listed; the test, bench and example roots carry it without a ratchet.
- The attributes that allow or expect `clippy::too_many_lines` and `clippy::too_many_arguments`: a count that may only go down.

Evidence for the rule: a clippy `disallowed-types` entry for the hash collections would also fire in test code and has no switch to skip it, so the scan is on the syntax tree. What would change it: a clippy option to exempt test code.

## Rebuild time of a one-line edit

`cargo xtask build-time` puts `std::hint::black_box(<n>u64);` as the first statement of one function, builds `siliconcraft` (`cargo build -p siliconcraft --bin siliconcraft`, which includes the `sc-server` and `craft-tcl` tail) and the test binaries of the crate that holds the function (`cargo nextest run -p <crate> --no-run`), and restores the file. Dev profile, incremental, no compiler cache, a target folder of its own. The base is recorded in `bench/corpus/identity-cost.json` under `build_time` (`cargo xtask build-time --record bench/corpus/identity-cost.json` sets it), at commit `9f5bcd6801`: one run per point, in seconds, with the load average at the start and the end. The box was shared and the load was between 43 and 168, so the figures show the order of magnitude and are not a base for a comparison; a slice repeats the points on a quiet box, back to back, three runs. The same record holds `app_test_build_s` (104 s, the median test build of the `sc-app` points) and the `sc-app` lines (127,987 in `src/`, 56,946 in `tests/`).

| Point | Edited crate | `sc` build | Test build of the crate | Load |
|---|---|---|---|---|
| `opt.repair_timing` (command body) | `sc-app` | 58 | 72 | 150 to 126 |
| `map` stage (command body) | `sc-app` | 25 | 31 | 81 to 63 |
| `cts.refine` (command body) | `sc-app` | 34 | 52 | 57 to 50 |
| `route.detailed` (command body) | `sc-app` | 96 | 144 | 69 to 66 |
| `place.global` (command body) | `sc-app` | 36 | 104 | 63 to 140 |
| `timing.report` (command body) | `sc-app` | 107 | 277 | 166 to 168 |
| `io.write_verilog` (command body) | `sc-app` | 152 | 321 | 150 to 88 |
| `sc-timing` (domain function) | `sc-timing` | 67 | 69 | 120 to 136 |
| `craft-db` (domain function) | `craft-db` | 37 | 21 | 51 to 44 |
| `sc-synth` (domain function) | `sc-synth` | 103 | 117 | 71 to 83 |

A body edit in a domain crate rebuilds the crates above it incrementally, so the cost is the incremental compile of the edited crate and the link of `siliconcraft`, not a rebuild of the dependents. Every command body of `sc-app` is in one crate, so the five command groups share one compile unit; a command crate is split further only when its `siliconcraft` build after the move is not clearly below the base of the same point.

## Evidence

The timer and the synthesis crate use one thing from the readers' text code: the wildcard matcher (`glob::Pattern`). It lives in `craft-text`, so neither crate has a normal edge to `sc-io`. Their other uses of `sc-io` are in tests: `sdc::read`, `sdc::PortNames` and `verilog::{read, load, write}`, which are dev-dependencies. Their test data comes from `craft-testdata`. A change in `sc-io` no longer reaches the libraries of `sc-timing`, `sc-synth` or `sc-opt` (`sc-opt` reaches `sc-io` only through `sc-synth`). Measured as lines of Rust in `src/` (`find crates/<crate>/src -name '*.rs' | xargs cat | wc -l`): `sc-timing` 79k, `sc-synth` 46k and `sc-opt` 6.5k lines are not rebuilt, and not checked by clippy, for a change in a reader. Their test builds still run, because a reader change can change a test input.

The matcher and the number type are small (two files, whose only dependency is `craft-core`) and change rarely. `coverage.rs`, which changes often, is in `craft-format`, so a change to it does not touch `craft-text`.

## What would change it

A reader that grows a user outside the list needs an entry in `[readers] users` with a reason in the pull request. If tests of an algorithm crate need the readers so widely that the dev edge decides the build cost, the tests can move to a crate above the readers; that is a decision for the owner, taken from a measurement of the rebuild.
