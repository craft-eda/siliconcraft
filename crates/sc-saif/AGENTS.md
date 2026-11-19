# sc-saif

## Purpose

Layer 1, see `xtask/layers.toml`. The SAIF reader (`read.rs`) and model (`model.rs`) for the three kinds of file of Annex I of IEEE Std 1801-2018: backward, library forward and RTL forward. Names (`names.rs`), counts (`stats.rs`), no database, no writer.

- Depends on `sc-api` only; never on `sc-db`. Users convert the model to their own data.
- Codes keep the prefix `SAF` (`codes.rs`), `SAF01xx` for the reader.
- The construct table (`constructs.rs`) and `data/saif-inventory.tsv` come from Annex I: every keyword of Table I.1, every syntax box, the lexical forms; each inventory row has clause, syntax box and printed page. One rule for the citation: every box that holds the keyword (for a keyword in a place the grammar does not allow, the box of that place). `cargo xtask coverage` checks them against each other, and `tests/it/constructs.rs` has one small file per row. A new keyword or form needs a row, an inventory line and a case.
- There is no ignored class: every construct of the annex goes into the model. A construct the reader would skip needs its own code, a row class and a test.
- Names stay as the file spells them (escapes included); `names.rs` decodes, normalises and finds bus bits. `Saif::walk_entries` gives both forms of every entry without allocating per entry.
- Test: `nix develop -c cargo nextest run -p sc-saif`. The ignored tests `measure_large_backward_file` and `measure_flat_backward_file` (`tests/it/measure.rs`) time a read of a generated file (`SC_SAIF_NETS`); run each in its own process in a release build. The numbers on the design page come from them.
- `fuzz::saif` reads and walks a file; keep it equal to the checks of the walk.

## Invariants

- The reader never panics on file content and never allocates by a number read from the file. Instances nest to `MAX_INSTANCE_DEPTH` and the parentheses and `!` of expressions to `MAX_EXPR_DEPTH`; the parse is recursive within those bounds, the walks are iterative. A chain of one operator is one n-ary `Expr` node, so no tree is as deep as a chain is long (a left-deep tree overflows the stack when it is dropped).
- The memory bound is a number per entry (`read.rs`, `model.rs`: `Net` 96 bytes, `Port` 144 bytes, plus names). The lists of an instance, an RTL declaration, a library and a module are shrunk to their length at the end of their construct, so the bound holds after the read (a test checks it); a change to a model record changes the size test and the design page.
- A word of Table I.1 (the keywords and the six time units) in a place the grammar does not allow is SAF0109, a word outside the table SAF0108, a construct of another kind of file SAF0124, a header item after the content SAF0125; SAF0103 is for tokens that are not words and for values, names and `)` that do not follow. A place that needs `)` after a group (after a `COND_DEFAULT`, an `IOPATH` item or its default) takes SAF0108 or SAF0109 for a word, like the same place after a `COND` item. The same fault has the same code on every path.
- A form outside the grammar that the reader accepts, including a form of an annex example, has a counted note with its own code, an `extra` inventory row of its own and a case in `tests/it/constructs.rs`. No form is accepted silently.
- One serial pass; the model holds the entries and nothing else. No hash order reaches an output.
- Errors that leave the stream readable are collected (at most `MAX_ERRORS`); the others stop the read. Any error makes the result an error.
- Entries stay in file order. A name twice in a list is kept and reported once with the count and first names (`SAF0118`).

## Recurring mistakes

- A new failure is a new code, never a wider explanation of an old one. The last sentence of an explanation is `Severity: <..>.`.
- The annex examples disagree with its grammar in three places (leakage parentheses, `IOPATH` with the attribute outside, the port declaration list); the reader follows the grammar and reads the second (SAF0123) and third (SAF0130) forms of the examples with a note. Do not widen it further without a file that needs it.
