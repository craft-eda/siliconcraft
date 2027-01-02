# craft-rcx-rules

## Purpose

Layer 1, see `xtask/layers.toml`. The reader of OpenRCX extraction rules files (pattern tables, `rcx_patterns.rules`) and the table lookup of the extractor, without the database.

- Depends on `craft-api` and `craft-format`; never on `craft-db` (`craft-db` depends on this crate, a same-layer exception in `xtask/layers.toml`: the library stores a `Rules`). `Rules` is `Serialize`, `Deserialize` and `JsonSchema` through its stored form `RulesData` (header and tables); the lookup index is built again on load.
- Units inside the model: um, fF, kOhm. The conversion from the file is in the doc comment of `Row` and in `read.rs`.
- Codes keep the prefix `RCX` (`codes.rs`): `RCX01xx` for the reader.
- The reader takes the class of each keyword from `CONSTRUCTS` (`constructs.rs`); `data/rcx-inventory.tsv` lists the keywords and forms of the rules reader of OpenRCX with file and function. A new keyword needs a row and an inventory line.
- `Rules::lookup` follows `extDistRCTable::getComputeRC` and `extDistWidthRCTable::getWidthIndex` of OpenRCX; the differences are on the doc comment of `lookup`.
- Test: `./dev cargo nextest run -p craft-rcx-rules`. The sky130hd test reads the file under `SC_ORFS`.
- `Expect` (`expect.rs`) is the expected capacitance per um of a wire from the fill of the tracks: the expectation of the rows of `Rules::lookup` over a geometric law of the spacing to the nearest neighbour on each side and the nearest metal above and below, with the term rules of `sc-extract` (fringe plus coupling of one row per side, coupling folded) and the diagonal fringe of the `DIAGUNDER` tables (target wire only). Its assumptions are on the module comment and the design page `design/timing/extraction`. A value of it is never fitted on a routed design; a change of a rule is judged by `cargo xtask wire-model`. `Context::candidates` and `Rules::far_um` are shared with `sc-extract`.

## Invariants

- The reader never panics on file content and never allocates by a number read from the file (`DIST count`, `WIDTH Table n entries` are hints).
- No silent defaults: a missing `LayerCount` is an error; an empty table is a note with its metal and context.
- The output is deterministic: tables in file order, no hash order.

## Recurring mistakes

- A new failure is a new code, never a wider explanation of an old one.
- Test files are read unmodified; a gap in the reader is fixed in the reader.
