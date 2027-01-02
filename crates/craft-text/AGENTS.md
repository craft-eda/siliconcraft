# craft-text

## Purpose

Layer 0, see `xtask/layers.toml`. Owns two small text helpers that the format readers and the algorithm crates both use, so that neither needs the other: the step-counted wildcard matcher (`glob.rs`, `*` plus one single-character wildcard: `?` in SDC, `%` in DEF) and numbers that keep their source lexeme (`num.rs`).

- No dependencies and no codes.
- `num::parse_f64` is `#[doc(hidden)]` and public for the format crates.
- Design page: `design/platform/crate-layering.md`.

## Invariants

- Matching takes one step from a budget the caller owns for every pass of its loop, so a crafted pattern against long names ends.
- A `Num` is finite and never negative zero; its text is the source lexeme.

## Recurring mistakes

- Do not add a dependency or a format type here: a crate that reads a file format is a reader (`[readers]` in `xtask/layers.toml`), and this crate must stay below all of them.
