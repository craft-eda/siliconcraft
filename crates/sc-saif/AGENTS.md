# sc-saif

## Purpose

Layer 1, see `xtask/layers.toml`. The SAIF reader (`read.rs`) and model (`model.rs`) for the three kinds of file of Annex I of IEEE Std 1801-2018: backward, library forward and RTL forward. Names (`names.rs`), counts (`stats.rs`), no database, no writer.

- Depends on `sc-api` only; never on `sc-db`. Users convert the model to their own data.
- Codes keep the prefix `SAF` (`codes.rs`), `SAF01xx` for the reader.
- The construct table (`constructs.rs`) and `data/saif-inventory.tsv` come from Annex I: every keyword of Table I.1, every syntax box, the lexical forms; each inventory row has clause, syntax box and printed page. `cargo xtask coverage` checks them against each other, and `tests/it/constructs.rs` has one small file per row. A new keyword or form needs a row, an inventory line and a case.
- There is no ignored class: every construct of the annex goes into the model. A construct the reader would skip needs its own code, a row class and a test.
- Names stay as the file spells them (escapes included); `names.rs` decodes, normalises and finds bus bits. `Saif::walk_entries` gives both forms of every entry without allocating per entry.
- Test: `nix develop -c cargo nextest run -p sc-saif`. The ignored test `measure_large_backward_file` (`tests/it/measure.rs`) times a read of a generated file (`SC_SAIF_NETS`).
- `fuzz::saif` reads and walks a file; keep it equal to the checks of the walk.

## Invariants

- The reader never panics on file content and never allocates by a number read from the file. Instances nest to `MAX_INSTANCE_DEPTH` and expressions to `MAX_EXPR_DEPTH`; the parse is recursive within those bounds, the walks are iterative.
- One serial pass; the model holds the entries and nothing else. No hash order reaches an output.
- Errors that leave the stream readable are collected (at most `MAX_ERRORS`); the others stop the read. Any error makes the result an error.
- Entries stay in file order. A name twice in a list is kept and reported once with the count and first names (`SAF0118`).

## Recurring mistakes

- A new failure is a new code, never a wider explanation of an old one. The last sentence of an explanation is `Severity: <..>.`.
- The annex examples disagree with its grammar in three places (leakage parentheses, `IOPATH` with the attribute outside, the port declaration list); the reader follows the grammar and reads the second and third forms of the examples. Do not widen it further without a file that needs it.
