# craft-format

## Purpose

Layer 0, see `xtask/layers.toml`. Owns what every file format reader shares, so that a format crate needs neither the database nor another format: byte spans (`span.rs`: `Span`, `Spanned`), the read result (`ReadResult`), the input length check (`check_len`), the nesting cap (`MAX_DEPTH`), the construct table helpers, inventory parser, coverage report and the folded-diagnostic tally (`coverage.rs`) and the file access codes `IO0001` to `IO0003` (`codes.rs`).

- Depends on `craft-api` and `serde_json`. Codes use the prefix `IO`, in `CODES`.
- `construct_table!` is `craft_api::construct_table`; a format crate imports it from there.
- The `testing` feature adds `span::assert_location_in_bounds`; format crates take it as a dev-dependency.
- Design page: `design/platform/crate-layering.md`.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure.
- A `Tally` lists at most `MAX_DISTINCT` (1024) distinct (context, name) pairs per file, in order of first sight; later new pairs fold into one `IO0003` warning with their count. A hostile file must not grow the tally or the output without bound.
- Spans and `Location::Span` are `u64` offsets. A reader that keeps `u32` offsets or counts of its input calls `check_len` first, and input over `u32::MAX` bytes gives `IO0001`; the DEF reader keeps none and has no limit.

## Recurring mistakes

- Do not add a format type or a dependency on `craft-db` here: this crate must stay below every reader. The folds of the LEF and DEF readers (`Folds`) are in `sc-io`.
- A code raised on both sides of a split exists once, here, and is imported.
