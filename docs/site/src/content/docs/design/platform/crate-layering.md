---
title: Crate layering
description: Which crates read file formats, which crates may depend on them, and why algorithm crates do not.
---

The crates are in layers (`xtask/layers.toml`): a crate depends only on lower layers. On top of that, file formats have a rule of their own, so that an algorithm crate does not rebuild or retest when a reader changes.

## Decision

Crates that read or write a file format are readers (`[readers] crates` in `xtask/layers.toml`). Today that is `sc-io`. A reader may be used as a normal or build dependency only by the crates in `[readers] users`: the application and its front ends, the library builder, the equivalence crates that read Liberty and Verilog, and the repository tooling that needs the stack. Every other crate may name a reader only as a dev-dependency, for its tests. `cargo xtask layers` checks it, and its message names the edge: `sc-timing depends on the reader sc-io; use it as a dev-dependency or add sc-timing to [readers] users`.

Text helpers that a reader and an algorithm crate both need live in a crate that is not a reader. `sc-text` (layer 0, no dependencies) holds the step-counted wildcard matcher (`sc_text::glob`) and numbers that keep their source lexeme (`sc_text::num`). `sc-io` uses them through crate-private aliases and does not re-export them.

| Crate | Layer | Role |
|---|---|---|
| `sc-text` | 0 | wildcard matcher, `Num` |
| `sc-io` | 2 | readers, loaders and writers of the file formats; reader |
| `sc-timing`, `sc-synth` | 3 | algorithms; `sc-io` only as a dev-dependency |

## Evidence

Before the rule, the timer and the synthesis crate depended on `sc-io` for one function family: the wildcard matcher (`glob::Pattern`) in their sources. Their other uses of `sc-io` are in tests: `sdc::read`, `sdc::PortNames`, `verilog::{read, load, write}` and `testdata`. The matcher has no dependency, so moving it down removed the normal edge and left the test edges as dev-dependencies. A change of a reader then no longer rebuilds the timer or the synthesis crate for a product build; their tests still run, because a reader change can change a test input.

The matcher and the number type are small (two files, no dependencies) and change rarely; `coverage.rs`, which changes often, stays in `sc-io`, so a change to it does not touch `sc-text` or the crates below the readers.

## What would change it

A reader that grows a user outside the list needs an entry in `[readers] users` with a reason in the pull request. If tests of an algorithm crate need the readers so widely that the dev edge decides the build cost, the tests can move to a crate above the readers; that is a decision for the owner, taken from a measurement of the rebuild.
